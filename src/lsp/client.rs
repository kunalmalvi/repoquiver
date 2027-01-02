//! JSON-RPC with one language server process. Nothing here may block for longer
//! than its deadline or time limit, whatever the server does.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use serde_json::{json, Value};

/// Bounds one message from a language server.
const MAX_MESSAGE_BYTES: usize = 64 << 20;

/// What the previous implementation reported for an expired deadline.
const DEADLINE: &str = "context deadline exceeded";

/// Time limits that tests shorten.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    /// How long a server may refuse to read.
    pub write: Duration,
    /// How long to wait for the announcement of the file list before going
    /// ahead without it.
    pub scan: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            write: Duration::from_secs(10),
            scan: Duration::from_secs(30),
        }
    }
}

/// Answers `workspace/configuration` for one section.
pub(super) type Configure = Box<dyn Fn(&str) -> Value + Send + Sync>;

/// What a server must report, besides being quiet, before it can answer for
/// the whole project.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Readiness {
    Quiet,
    /// `experimental/serverStatus` says quiescent.
    Status,
    /// The file list has been announced.
    Scanned,
    /// jdtls has said `ServiceReady`.
    Service,
    /// clangd has finished its background index.
    Indexed,
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Progress {
    /// Active work-done progress tokens.
    busy: HashSet<String>,
    quiet_since: Instant,
    /// The last `experimental/serverStatus`.
    quiescent: bool,
    status_seen: bool,
    /// The server said it has listed the project's files.
    scanned: bool,
    service_ready: bool,
    indexed: bool,
    born: Instant,
    /// The server's output has ended.
    done: bool,
}

/// What a server has said about its own state.
pub(super) struct Status {
    progress: Mutex<Progress>,
    changed: Condvar,
}

impl Default for Status {
    fn default() -> Self {
        let now = Instant::now();
        Status {
            progress: Mutex::new(Progress {
                busy: HashSet::new(),
                quiet_since: now,
                quiescent: false,
                status_seen: false,
                scanned: false,
                service_ready: false,
                indexed: false,
                born: now,
                done: false,
            }),
            changed: Condvar::new(),
        }
    }
}

impl Status {
    pub fn notified(&self, method: &str, params: &Value) {
        let mut progress = lock(&self.progress);
        let mut changed = false;
        match method {
            "window/logMessage" => {
                // Pyright: "Found 3 source files" or "No source files found."
                let text = params["message"].as_str().unwrap_or_default();
                if text.contains("source file")
                    && (text.starts_with("Found ") || text.starts_with("No "))
                {
                    progress.scanned = true;
                    progress.quiet_since = Instant::now();
                    changed = true;
                }
            }
            "$/progress" => {
                let token = params["token"].to_string();
                match params["value"]["kind"].as_str() {
                    Some("begin") => {
                        progress.busy.insert(token);
                    }
                    Some("end") => {
                        progress.busy.remove(&token);
                        progress.indexed |= params["token"] == "backgroundIndexProgress";
                    }
                    _ => {}
                }
                progress.quiet_since = Instant::now();
                changed = true;
            }
            "language/status" => {
                progress.service_ready |= params["type"] == "ServiceReady";
                progress.quiet_since = Instant::now();
                changed = true;
            }
            "experimental/serverStatus" => {
                progress.status_seen = true;
                progress.quiescent = params["quiescent"].as_bool().unwrap_or(false);
                progress.quiet_since = Instant::now();
                changed = true;
            }
            _ => {}
        }
        drop(progress);
        if changed {
            self.changed.notify_all();
        }
    }

    /// Restarts the quiet period, after telling the server about changes.
    pub fn disturbed(&self) {
        lock(&self.progress).quiet_since = Instant::now();
    }

    fn finished(&self) {
        lock(&self.progress).done = true;
        self.changed.notify_all();
    }

    fn done(&self) -> bool {
        lock(&self.progress).done
    }

    /// Waits until the server has reported no work for `quiet` and whatever
    /// else `need` asks for.
    pub fn settle(
        &self,
        quiet: Duration,
        need: Readiness,
        scan_wait: Duration,
        deadline: Instant,
    ) -> Result<(), String> {
        let mut progress = lock(&self.progress);
        loop {
            let mut idle = progress.busy.is_empty() && progress.quiet_since.elapsed() >= quiet;
            idle &= match need {
                Readiness::Quiet => true,
                Readiness::Status => progress.status_seen && progress.quiescent,
                Readiness::Scanned => progress.scanned || progress.born.elapsed() >= scan_wait,
                Readiness::Service => progress.service_ready,
                Readiness::Indexed => progress.indexed || progress.born.elapsed() >= scan_wait,
            };
            if idle {
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "the server is still loading the project: {DEADLINE}"
                ));
            }
            if progress.done {
                return Err("the server exited".to_string());
            }
            let wait = quiet
                .saturating_sub(progress.quiet_since.elapsed())
                .max(Duration::from_millis(5))
                .min(Duration::from_millis(50))
                .min(deadline.saturating_duration_since(now));
            progress = self
                .changed
                .wait_timeout(progress, wait)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// The ids of the servers not yet waited for, so that a forced exit can kill
/// them all. Each leaves the list before it is waited for.
static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// Set by [`kill_all`]; no server starts afterwards.
static SHUT_DOWN: AtomicBool = AtomicBool::new(false);

/// Kills every server of this process without waiting for its client.
pub(super) fn kill_all() {
    let running = lock(&RUNNING);
    SHUT_DOWN.store(true, Ordering::SeqCst);
    running.iter().for_each(|&id| kill_group(id));
}

/// The server process, killed together with everything it started.
struct Process {
    child: Mutex<Option<Child>>,
}

/// Kills the server with this id and its children. It must not have been waited
/// for, so that the id still refers to it.
fn kill_group(id: u32) {
    #[cfg(unix)]
    if let Ok(group) = libc::pid_t::try_from(id) {
        // SAFETY: kill takes no pointers. The server leads its own process
        // group.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        // npm servers run behind a cmd.exe shim.
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let _ = Command::new(std::path::Path::new(&system).join(r"System32\taskkill.exe"))
            .args(["/T", "/F", "/PID", &id.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn kill_tree(child: &mut Child) {
    kill_group(child.id());
    #[cfg(windows)]
    let _ = child.kill();
}

/// Kills what is left of a server and collects it.
fn finish(mut child: Child) {
    kill_tree(&mut child);
    let id = child.id();
    lock(&RUNNING).retain(|&running| running != id);
    let _ = child.wait();
}

impl Process {
    fn kill(&self) {
        if let Some(child) = lock(&self.child).as_mut() {
            kill_tree(child);
        }
    }

    fn reap(&self) {
        if let Some(child) = lock(&self.child).take() {
            finish(child);
        }
    }
}

enum Outgoing {
    /// A framed message, and where to report that it was written.
    Message(Vec<u8>, Option<Sender<io::Result<()>>>),
    Close,
}

/// What the client shares with its reader thread.
struct Shared {
    process: Process,
    outgoing: Sender<Outgoing>,
    status: Status,
    pending: Mutex<HashMap<u64, Sender<Value>>>,
    limits: Limits,
    root_uri: String,
    configure: Configure,
}

/// Why a request got no result.
#[derive(Debug)]
pub(super) enum CallError {
    /// The server answered with an error.
    Response {
        code: i64,
        message: String,
    },
    Failed(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Response { code, message } => write!(f, "{message} ({code})"),
            CallError::Failed(why) => f.write_str(why),
        }
    }
}

/// Kills a server without waiting for whoever is using its client.
pub(super) struct Killer(Weak<Shared>);

impl Killer {
    pub fn kill(&self) {
        if let Some(shared) = self.0.upgrade() {
            shared.process.kill();
        }
    }

    /// Whether the client still exists.
    pub fn running(&self) -> bool {
        self.0.strong_count() > 0
    }
}

pub(super) struct Client {
    shared: Arc<Shared>,
    next_id: AtomicU64,
    closed: bool,
    /// Project-relative path to content hash, as the server last heard it.
    pub known_content: Option<HashMap<String, String>>,
}

fn frame(message: &Value) -> Vec<u8> {
    let body = message.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

fn write_loop(mut stdin: ChildStdin, incoming: Receiver<Outgoing>) {
    for outgoing in incoming {
        let Outgoing::Message(bytes, written) = outgoing else {
            return; // dropping stdin closes the pipe
        };
        let result = stdin.write_all(&bytes).and_then(|()| stdin.flush());
        if let Some(written) = written {
            let _ = written.send(result);
        }
    }
}

impl Shared {
    /// Writes a message, killing a server that stops reading so that no caller,
    /// and no shutdown, can block on it.
    fn send(&self, message: &Value) -> Result<(), String> {
        let deadline = Instant::now() + self.limits.write;
        let (written, result) = bounded(1);
        let stuck = || {
            self.process.kill(); // unblocks the writer
            "the server stopped reading".to_string()
        };
        match self
            .outgoing
            .send_deadline(Outgoing::Message(frame(message), Some(written)), deadline)
        {
            Ok(()) => {}
            Err(e) if e.is_timeout() => return Err(stuck()),
            Err(_) => return Err("the server exited".to_string()),
        }
        match result.recv_deadline(deadline) {
            Ok(written) => written.map_err(|e| crate::harness::files::reason(&e)),
            Err(RecvTimeoutError::Timeout) => Err(stuck()),
            Err(RecvTimeoutError::Disconnected) => Err("the server exited".to_string()),
        }
    }

    /// Replies to the requests servers make of their client. Does not wait for
    /// the write, so that a full pipe cannot deadlock the read loop.
    fn answer(&self, id: &Value, method: &str, params: &Value) {
        let result = match method {
            "workspace/configuration" => params["items"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|item| (self.configure)(item["section"].as_str().unwrap_or_default()))
                        .collect()
                })
                .unwrap_or_else(|| json!([])),
            "workspace/workspaceFolders" => json!([{"uri": self.root_uri, "name": "project"}]),
            // Never let a server edit files.
            "workspace/applyEdit" => json!({"applied": false}),
            _ => Value::Null,
        };
        let reply = frame(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
        if let Err(e) = self
            .outgoing
            .send_timeout(Outgoing::Message(reply, None), self.limits.write)
        {
            if e.is_timeout() {
                self.process.kill();
            }
        }
    }

    fn dispatch(&self, mut message: Value) {
        let id = message
            .get_mut("id")
            .map(Value::take)
            .filter(|id| !id.is_null());
        let method = message["method"].as_str().unwrap_or_default().to_string();
        match (method.is_empty(), id) {
            (false, Some(id)) => self.answer(&id, &method, &message["params"]),
            (false, None) => self.status.notified(&method, &message["params"]),
            (true, Some(id)) => {
                let reply = id.as_u64().and_then(|id| lock(&self.pending).remove(&id));
                if let Some(reply) = reply {
                    let _ = reply.send(message);
                }
            }
            (true, None) => {}
        }
    }
}

/// Reads one `Content-Length` framed message.
fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = Vec::new();
        // A header line is short; a server that never ends one is broken.
        reader
            .by_ref()
            .take(8192)
            .read_until(b'\n', &mut line)
            .ok()?;
        if line.pop() != Some(b'\n') {
            return None;
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("Content-Length") {
                length = Some(value.trim().parse::<usize>().ok()?);
            }
        }
    }
    let length = length.filter(|&n| n <= MAX_MESSAGE_BYTES)?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body)
        .or_else(|_| serde_json::from_slice(&without_lone_surrogates(&body)))
        .ok()
}

/// Servers written in JavaScript can cut a string between the two halves of a
/// surrogate pair. Replaces such escapes so that the message can be read.
fn without_lone_surrogates(body: &[u8]) -> Vec<u8> {
    let unit = |at: usize| -> Option<u16> {
        let text = body.get(at..at + 6)?.strip_prefix(b"\\u")?;
        u16::from_str_radix(std::str::from_utf8(text).ok()?, 16).ok()
    };
    let mut out = body.to_vec();
    let mut at = 0;
    while at < body.len() {
        if body[at] != b'\\' {
            at += 1;
            continue;
        }
        match unit(at) {
            Some(0xd800..=0xdbff) if matches!(unit(at + 6), Some(0xdc00..=0xdfff)) => at += 12,
            Some(0xd800..=0xdfff) => {
                out[at..at + 6].copy_from_slice(b"\\ufffd");
                at += 6;
            }
            _ => at += 2,
        }
    }
    out
}

fn read_loop(stdout: ChildStdout, shared: &Shared) {
    let mut reader = BufReader::new(stdout);
    while let Some(message) = read_message(&mut reader) {
        shared.dispatch(message);
    }
    shared.status.finished();
    lock(&shared.pending).clear(); // wakes the callers
}

impl Client {
    /// Starts a server. It gets its own process group so that its children die
    /// with it.
    pub fn start(
        mut command: Command,
        root_uri: String,
        configure: Configure,
        limits: Limits,
    ) -> io::Result<Client> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = {
            // Held over the spawn, so that `kill_all` cannot miss the server.
            let mut running = lock(&RUNNING);
            if SHUT_DOWN.load(Ordering::SeqCst) {
                return Err(io::Error::other("shutting down"));
            }
            let child = command.spawn()?;
            running.push(child.id());
            child
        };
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            finish(child);
            return Err(io::Error::other("no pipes to the server"));
        };
        let (outgoing, incoming) = bounded(64);
        let shared = Arc::new(Shared {
            process: Process {
                child: Mutex::new(Some(child)),
            },
            outgoing,
            status: Status::default(),
            pending: Mutex::new(HashMap::new()),
            limits,
            root_uri,
            configure,
        });
        // From here on, dropping the client cleans up.
        let client = Client {
            shared,
            next_id: AtomicU64::new(1),
            closed: false,
            known_content: None,
        };
        thread::Builder::new()
            .name("lsp-write".to_string())
            .spawn(move || write_loop(stdin, incoming))?;
        let reader = Arc::clone(&client.shared);
        thread::Builder::new()
            .name("lsp-read".to_string())
            .spawn(move || read_loop(stdout, &reader))?;
        Ok(client)
    }

    pub fn killer(&self) -> Killer {
        Killer(Arc::downgrade(&self.shared))
    }

    pub fn alive(&self) -> bool {
        !self.shared.status.done()
    }

    pub fn status(&self) -> &Status {
        &self.shared.status
    }

    pub fn settle(
        &self,
        quiet: Duration,
        need: Readiness,
        deadline: Instant,
    ) -> Result<(), String> {
        self.shared
            .status
            .settle(quiet, need, self.shared.limits.scan, deadline)
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        self.shared
            .send(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    /// Sends a request and waits for its result.
    pub fn call(&self, method: &str, params: Value, deadline: Instant) -> Result<Value, CallError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, response) = bounded(1);
        lock(&self.shared.pending).insert(id, reply);
        let failed = |why: &str| CallError::Failed(format!("{method}: {why}"));
        let result = (|| {
            self.shared
                .send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
                .map_err(|e| failed(&e))?;
            // The reader may have ended before the request was registered.
            if self.shared.status.done() && response.is_empty() {
                return Err(failed("the server exited"));
            }
            match response.recv_deadline(deadline) {
                Ok(mut message) => match message.get("error").filter(|e| !e.is_null()) {
                    Some(error) => Err(CallError::Response {
                        code: error["code"].as_i64().unwrap_or(0),
                        message: error["message"].as_str().unwrap_or_default().to_string(),
                    }),
                    None => Ok(message
                        .get_mut("result")
                        .map(Value::take)
                        .unwrap_or_default()),
                },
                Err(RecvTimeoutError::Timeout) => Err(failed(DEADLINE)),
                Err(RecvTimeoutError::Disconnected) => Err(failed("the server exited")),
            }
        })();
        lock(&self.shared.pending).remove(&id);
        result
    }

    /// Asks the server to exit and kills its process group if it does not.
    pub fn close(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        if self.alive() {
            let deadline = Instant::now() + Duration::from_secs(2);
            if self.call("shutdown", Value::Null, deadline).is_ok() {
                let _ = self.notify("exit", Value::Null);
            }
        }
        let _ = self
            .shared
            .outgoing
            .send_timeout(Outgoing::Close, Duration::from_secs(1));
        let give_up = Instant::now() + Duration::from_secs(2);
        while self.alive() && Instant::now() < give_up {
            thread::sleep(Duration::from_millis(10));
        }
        self.shared.process.reap();
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A server that stops reading must not block a request or shutdown.
    #[cfg(unix)]
    #[test]
    fn server_that_stops_reading_cannot_hang() {
        let mut command = Command::new("sleep");
        command.arg("60");
        let limits = Limits {
            write: Duration::from_secs(1),
            ..Limits::default()
        };
        let mut client = Client::start(
            command,
            "file:///".into(),
            Box::new(|_| Value::Null),
            limits,
        )
        .unwrap();
        let start = Instant::now();
        let big = Value::String("x".repeat(4 << 20));
        assert_eq!(
            client.notify("textDocument/didOpen", big).unwrap_err(),
            "the server stopped reading"
        );
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(client
            .call("textDocument/references", Value::Null, deadline)
            .is_err());
        client.close();
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "took {:?}",
            start.elapsed()
        );
    }

    // Pyright is quiet while it lists files, so quiet alone is not readiness.
    #[test]
    fn settle_waits_for_the_file_list() {
        let status = Status::default();
        thread::scope(|scope| {
            let announced = scope.spawn(|| {
                thread::sleep(Duration::from_millis(400));
                let announced = Instant::now();
                status.notified(
                    "window/logMessage",
                    &json!({"message": "Found 3 source files"}),
                );
                announced
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            status
                .settle(
                    Duration::from_millis(50),
                    Readiness::Scanned,
                    Duration::from_secs(30),
                    deadline,
                )
                .unwrap();
            let settled = Instant::now();
            assert!(
                settled > announced.join().unwrap(),
                "settled before the files were listed"
            );
        });
    }

    #[test]
    fn settle_gives_up_at_the_deadline() {
        let status = Status::default();
        status.notified(
            "$/progress",
            &json!({"token": 1, "value": {"kind": "begin"}}),
        );
        let deadline = Instant::now() + Duration::from_millis(100);
        let error = status.settle(Duration::ZERO, Readiness::Quiet, Duration::ZERO, deadline);
        assert_eq!(
            error.unwrap_err(),
            "the server is still loading the project: context deadline exceeded"
        );
    }

    #[test]
    fn messages_are_framed_and_bounded() {
        let mut ok: &[u8] = b"Content-Type: x\r\ncontent-length: 8\r\n\r\n{\"id\":1}rest";
        assert_eq!(read_message(&mut ok), Some(json!({"id": 1})));
        for bad in [
            &b"Content-Length: -1\r\n\r\n"[..],
            b"Content-Length: 999999999999\r\n\r\n",
            b"\r\n{}",
            b"Content-Length: 5\r\n\r\n{}",
        ] {
            assert_eq!(read_message(&mut &bad[..]), None, "{bad:?}");
        }
        let lone = br#"{"a":"\ud800x\udc00 \ud83d\ude00 \\ud800"}"#;
        let framed = [
            format!("Content-Length: {}\r\n\r\n", lone.len()).as_bytes(),
            lone,
        ]
        .concat();
        assert_eq!(
            read_message(&mut &framed[..]),
            Some(json!({"a": "\u{fffd}x\u{fffd} 😀 \\ud800"}))
        );
    }
}
