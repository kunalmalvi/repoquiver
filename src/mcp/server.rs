//! The stdio transport: one JSON-RPC message per line in each direction.
//!
//! Tool calls start in the order they arrive. Those that only read run side by
//! side, so that a slow one does not hold up the rest; one that changes shared
//! state waits for the calls before it and runs alone. With language servers
//! enabled, the calls that may wait on one have a worker of their own, and so
//! do resource reads, which may wait for a scan. Everything else is answered as
//! soon as it is read. A cancelled request gets no reply.
//!
//! Replies are written by a thread of their own, so that a client that stops
//! reading cannot keep the server from noticing that it should stop.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{
    after, bounded, never, select, select_biased, unbounded, Receiver, RecvTimeoutError, Sender,
    TrySendError,
};

use super::args::Args;
use super::json::Json;
use super::protocol::{self, Action, Request};
use super::tools::{self, Access};
use super::{panic_message, resources, Runtime};
use crate::{cancel, log_error, log_warn};

/// Tools that may wait on a language server.
const SERVER_TOOLS: [&str; 3] = ["find_references", "analyze_impact", "review_changes"];
/// Tool code recurses over syntax trees.
const WORKER_STACK: usize = 16 << 20;
/// Tool calls whose replies are wanted that may run together.
const CALLS_AT_ONCE: usize = 4;
/// Threads for tool calls, counting those still busy with cancelled calls:
/// only searches, references and reviews stop early.
const TOOL_THREADS: usize = 16;
/// How long calls in progress get to finish once asked to stop, before and
/// after the language servers are killed.
const STOP_PATIENCE: Duration = Duration::from_millis(500);
const STOP_GRACE: Duration = Duration::from_secs(2);
/// Once the input has ended, a client that takes nothing for this long while a
/// reply waits for it is taken to have gone.
const STALL_PATIENCE: Duration = Duration::from_secs(5);
/// How often a waiting client is looked at.
const TICK: Duration = Duration::from_millis(50);

/// The longest request line. A longer one is refused and discarded.
const MAX_LINE_BYTES: usize = 16 << 20;
/// Lines read ahead of the one being handled.
const LINES_AHEAD: usize = 4;
/// Bytes of further lines held while replies wait for room.
const MAX_UNHANDLED_BYTES: usize = 16 << 20;
/// How many calls and reads may wait for each worker, and how many bytes of
/// requests for all of them; further ones are refused.
const MAX_WAITING_JOBS: usize = 1024;
const MAX_WAITING_BYTES: usize = 64 << 20;
/// Replies that may wait to be written; whoever has another waits for room.
const REPLIES_AHEAD: usize = 16;
/// A reply is written in pieces of this size, to see whether the client is
/// still taking them.
const WRITE_BYTES: usize = 4096;

enum Work {
    Tool { name: &'static str, arguments: Args },
    Resource { uri: &'static str },
}

struct Job {
    request: Request,
    work: Work,
    /// The bytes of the request, counted while it waits.
    size: usize,
    /// Set when the client cancels the request.
    cancelled: Arc<AtomicBool>,
}

impl Job {
    fn access(&self) -> Access {
        match self.work {
            Work::Tool { name, .. } => tools::access(name),
            Work::Resource { .. } => Access::Read,
        }
    }
}

/// The requests waiting for a reply from a worker, by id, and whether each has
/// been cancelled.
#[derive(Clone, Default)]
struct InFlight(Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>);

impl InFlight {
    fn requests(&self) -> MutexGuard<'_, HashMap<String, Arc<AtomicBool>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forgets a request, unless another has taken its id since.
    fn finish(&self, id: &str, cancelled: &Arc<AtomicBool>) {
        let mut requests = self.requests();
        if requests.get(id).is_some_and(|c| Arc::ptr_eq(c, cancelled)) {
            requests.remove(id);
        }
    }

    /// Marks every currently tracked request as cancelled (used during shutdown).
    fn cancel_all(&self) {
        for cancelled in self.requests().values() {
            cancelled.store(true, Ordering::SeqCst);
        }
    }
}

/// A line of input.
#[derive(Debug, PartialEq)]
enum Line {
    Message(Vec<u8>),
    /// Longer than `MAX_LINE_BYTES`, and discarded.
    TooLong,
}

fn encode(reply: &Json) -> String {
    let mut line = reply.encode();
    line.push('\n');
    line
}

/// The thread that writes the replies, each whole.
struct Writer {
    lines: Sender<String>,
    /// Dropped to have the writer write what is queued and return.
    finish: Option<Sender<()>>,
    /// Disconnects when the writer has returned.
    done: Receiver<()>,
    /// Bytes the client has taken, to tell a slow one from one that stopped.
    taken: Arc<AtomicUsize>,
    /// Set while a reply is being written.
    writing: Arc<AtomicBool>,
}

/// `broken` is told when the client can no longer be written to.
fn spawn_writer(mut output: impl Write + Send + 'static, broken: Sender<()>) -> io::Result<Writer> {
    let (lines, queued) = bounded::<String>(REPLIES_AHEAD);
    let (finish, finished) = bounded::<()>(0);
    let (done_sender, done) = bounded::<()>(0);
    let taken = Arc::new(AtomicUsize::new(0));
    let writing = Arc::new(AtomicBool::new(false));
    let (progress, busy) = (taken.clone(), writing.clone());
    thread::Builder::new()
        .name("stdout".to_string())
        .spawn(move || {
            let _done = done_sender;
            let mut write = |line: String| {
                busy.store(true, Ordering::SeqCst);
                let written = line
                    .as_bytes()
                    .chunks(WRITE_BYTES)
                    .try_for_each(|piece| {
                        output.write_all(piece)?;
                        progress.fetch_add(piece.len(), Ordering::SeqCst);
                        Ok(())
                    })
                    .and_then(|()| output.flush());
                busy.store(false, Ordering::SeqCst);
                written
                    .inspect_err(|error: &io::Error| {
                        log_warn!("cannot write to the client: {error}");
                        let _ = broken.try_send(());
                    })
                    .is_ok()
            };
            loop {
                select! {
                    recv(queued) -> line => if !line.is_ok_and(&mut write) {
                        return;
                    },
                    recv(finished) -> _ => break,
                }
            }
            let _ = queued.try_iter().all(write);
        })?;
    Ok(Writer {
        lines,
        finish: Some(finish),
        done,
        taken,
        writing,
    })
}

/// What the client had taken when last looked, and since when.
struct Seen {
    taken: usize,
    since: Instant,
}

impl Writer {
    /// Writes what is queued, unless the client has stopped taking it; the
    /// thread is then left behind.
    fn close(mut self, patience: Duration) {
        self.finish = None;
        self.wait(&self.done, patience, &never(), &never());
    }

    fn watch(&self) -> Seen {
        Seen {
            taken: self.taken.load(Ordering::SeqCst),
            since: Instant::now(),
        }
    }

    /// Whether the client has taken nothing for `patience` while a reply was
    /// being written, as far as `seen` has followed it.
    fn stalled(&self, seen: &mut Seen, patience: Duration) -> bool {
        let taken = self.taken.load(Ordering::SeqCst);
        if taken != seen.taken || !self.writing.load(Ordering::SeqCst) {
            *seen = self.watch();
        }
        seen.since.elapsed() >= patience
    }

    /// Waits until `done` disconnects. Gives up, returning false, on a stop
    /// request or a broken output, or when the client stalls for `patience`.
    fn wait(
        &self,
        done: &Receiver<()>,
        patience: Duration,
        stop: &Receiver<()>,
        broken: &Receiver<()>,
    ) -> bool {
        let mut seen = self.watch();
        loop {
            select! {
                recv(done) -> _ => return true,
                recv(stop) -> _ => return false,
                recv(broken) -> _ => return false,
                default(TICK) => {
                    if self.stalled(&mut seen, patience) {
                        return false;
                    }
                }
            }
        }
    }
}

/// Where the workers put their replies.
#[derive(Clone)]
struct Replies {
    lines: Sender<String>,
    /// Disconnects when no one is to wait for room any longer.
    abandon: Receiver<()>,
}

impl Replies {
    fn send(&self, reply: &Json) {
        let line = encode(reply);
        // Sending fails once the writer is gone, and the reply with it.
        select_biased! {
            send(self.lines, line) -> _ => {}
            recv(self.abandon) -> _ => {}
        }
    }
}

struct Workers {
    tools: Sender<Job>,
    server_tools: Option<Sender<Job>>,
    resources: Sender<Job>,
    /// Request bytes of the jobs waiting in all the queues.
    waiting: Arc<AtomicUsize>,
    /// Disconnects when every worker has returned.
    done: Receiver<()>,
    /// Makes workers drop the jobs still queued.
    cancel: Arc<AtomicBool>,
    /// The requests a cancellation may name.
    in_flight: InFlight,
    /// Tells the dispatcher that a call was cancelled.
    wake: Sender<()>,
    /// List only the core tools.
    core_only: bool,
}

/// What every thread that runs jobs needs.
#[derive(Clone)]
struct Context {
    runtime: Arc<Runtime>,
    replies: Replies,
    in_flight: InFlight,
    /// Set to have the jobs not yet started dropped.
    stopping: Arc<AtomicBool>,
}

impl Context {
    /// Runs a job and sends its reply, unless it is cancelled before or while
    /// running.
    fn deliver(&self, job: Job) {
        let id = job.request.id.encode();
        if !job.cancelled.load(Ordering::SeqCst) {
            // A call that changes something is left to finish.
            let changes = job.access() == Access::Write;
            let work = || run(&self.runtime, job.request, job.work);
            let reply = if changes {
                work()
            } else {
                cancel::serving(job.cancelled.clone(), work)
            };
            if !job.cancelled.load(Ordering::SeqCst) {
                self.replies.send(&reply);
            }
        }
        self.in_flight.finish(&id, &job.cancelled);
    }
}

/// A tool call that has been started.
struct Running {
    access: Access,
    cancelled: Arc<AtomicBool>,
}

impl Running {
    fn wanted(&self) -> bool {
        !self.cancelled.load(Ordering::SeqCst)
    }
}

/// Which waiting call may start now. Reads run side by side. A change waits for
/// the calls before it and runs alone, so that later calls see its effect. Calls
/// that depend on no state of the server go ahead regardless.
fn next_call(pending: &VecDeque<Job>, running: &[Running]) -> Option<usize> {
    let wanted = || running.iter().filter(|call| call.wanted());
    if wanted().count() >= CALLS_AT_ONCE || running.len() >= TOOL_THREADS {
        return None;
    }
    let writing = running.iter().any(|call| call.access == Access::Write);
    // Nobody sees what a cancelled read returns, so a change need not wait.
    let reading = wanted().any(|call| call.access == Access::Read);
    let mut behind_change = false;
    for (at, job) in pending.iter().enumerate() {
        match job.access() {
            Access::Free => return Some(at),
            Access::Read if !writing && !behind_change => return Some(at),
            Access::Write if at == 0 && !writing && !reading => return Some(at),
            Access::Write => behind_change = true,
            Access::Read => {}
        }
    }
    None
}

/// Starts a thread that runs the calls handed to it.
fn spawn_tool_thread(
    context: &Context,
    calls: &Receiver<Job>,
    finished: &Sender<Arc<AtomicBool>>,
) -> io::Result<()> {
    let (context, calls, finished) = (context.clone(), calls.clone(), finished.clone());
    thread::Builder::new()
        .name("tools".to_string())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            for job in calls {
                let cancelled = job.cancelled.clone();
                if !context.stopping.load(Ordering::SeqCst) {
                    context.deliver(job);
                }
                let _ = finished.send(cancelled);
            }
        })?;
    Ok(())
}

/// Hands tool calls to threads as `next_call` allows. Returns once `jobs` has
/// disconnected and the calls that are still wanted are done.
fn spawn_dispatcher(
    context: Context,
    jobs: Receiver<Job>,
    mut wake: Receiver<()>,
    waiting: Arc<AtomicUsize>,
    done: Sender<()>,
) -> io::Result<()> {
    let (ready, calls) = unbounded::<Job>();
    let (finished_sender, finished) = unbounded::<Arc<AtomicBool>>();
    // Started here so that a failure to do so is reported.
    spawn_tool_thread(&context, &calls, &finished_sender)?;
    thread::Builder::new()
        .name("dispatch".to_string())
        .spawn(move || {
            let _done = done;
            let mut threads = 1;
            let mut pending: VecDeque<Job> = VecDeque::new();
            let mut running: Vec<Running> = Vec::new();
            let mut open = true;
            let closed = never();
            loop {
                let stopping = context.stopping.load(Ordering::SeqCst);
                pending.retain(|job| {
                    let keep = !stopping && !job.cancelled.load(Ordering::SeqCst);
                    if !keep {
                        waiting.fetch_sub(job.size, Ordering::SeqCst);
                        let id = job.request.id.encode();
                        context.in_flight.finish(&id, &job.cancelled);
                    }
                    keep
                });
                while let Some(at) = next_call(&pending, &running) {
                    if running.len() == threads {
                        match spawn_tool_thread(&context, &calls, &finished_sender) {
                            Ok(()) => threads += 1,
                            Err(error) => {
                                log_warn!("cannot start a thread for a tool call: {error}");
                                break;
                            }
                        }
                    }
                    let Some(job) = pending.remove(at) else { break };
                    waiting.fetch_sub(job.size, Ordering::SeqCst);
                    running.push(Running {
                        access: job.access(),
                        cancelled: job.cancelled.clone(),
                    });
                    let _ = ready.send(job);
                }
                // A cancelled call is only waited for if it changes something.
                let settled = running
                    .iter()
                    .all(|call| !call.wanted() && call.access != Access::Write);
                if !open && pending.is_empty() && settled {
                    return;
                }
                let incoming = if open && pending.len() < MAX_WAITING_JOBS {
                    &jobs
                } else {
                    &closed
                };
                select! {
                    recv(incoming) -> job => match job {
                        Ok(job) => pending.push_back(job),
                        Err(_) => open = false,
                    },
                    recv(finished) -> call => if let Ok(cancelled) = call {
                        running.retain(|call| !Arc::ptr_eq(&call.cancelled, &cancelled));
                    },
                    recv(wake) -> woken => if woken.is_err() {
                        wake = never();
                    },
                }
            }
        })?;
    Ok(())
}

fn spawn_workers(runtime: &Arc<Runtime>, replies: &Replies) -> io::Result<Workers> {
    let cancel = Arc::new(AtomicBool::new(false));
    let waiting = Arc::new(AtomicUsize::new(0));
    let in_flight = InFlight::default();
    let context = Context {
        runtime: runtime.clone(),
        replies: replies.clone(),
        in_flight: in_flight.clone(),
        stopping: cancel.clone(),
    };
    let (done_sender, done) = bounded::<()>(0);
    let spawn = |name: &str| -> io::Result<Sender<Job>> {
        let (sender, jobs) = bounded::<Job>(MAX_WAITING_JOBS);
        let (context, waiting, done) = (context.clone(), waiting.clone(), done_sender.clone());
        thread::Builder::new()
            .name(name.to_string())
            .stack_size(WORKER_STACK)
            .spawn(move || {
                let _done = done;
                for job in jobs {
                    waiting.fetch_sub(job.size, Ordering::SeqCst);
                    if context.stopping.load(Ordering::SeqCst) {
                        break;
                    }
                    context.deliver(job);
                }
            })?;
        Ok(sender)
    };
    let server_tools = match runtime.servers {
        Some(_) => Some(spawn("tools-lsp")?),
        None => None,
    };
    let resources = spawn("resources")?;
    let (tools, jobs) = bounded::<Job>(MAX_WAITING_JOBS);
    let (wake, woken) = bounded::<()>(1);
    spawn_dispatcher(
        context.clone(),
        jobs,
        woken,
        waiting.clone(),
        done_sender.clone(),
    )?;
    Ok(Workers {
        tools,
        server_tools,
        resources,
        waiting,
        done,
        cancel,
        in_flight,
        wake,
        core_only: runtime.config().core_tools,
    })
}

fn run(runtime: &Runtime, request: Request, work: Work) -> Json {
    match work {
        Work::Tool { name, arguments } => {
            protocol::tool_reply(request, runtime.call_tool(name, &arguments))
        }
        Work::Resource { uri } => read_resource(runtime, request, uri),
    }
}

fn read_resource(runtime: &Runtime, request: Request, uri: &str) -> Json {
    let outcome =
        catch_unwind(AssertUnwindSafe(|| resources::read(runtime, uri))).unwrap_or_else(|panic| {
            let why = panic_message(panic.as_ref());
            log_error!("panic reading {uri}: {why}");
            Err(format!("internal error in {uri}: {why}"))
        });
    protocol::resource_reply(request, uri, outcome)
}

impl Workers {
    /// Gives a job to its worker. Returns the request when too much is waiting
    /// already to accept it.
    fn queue(&self, job: Job) -> Result<(), Request> {
        let queue = match (&job.work, &self.server_tools) {
            (Work::Resource { .. }, _) => &self.resources,
            (Work::Tool { name, .. }, Some(queue)) if SERVER_TOOLS.contains(name) => queue,
            (Work::Tool { .. }, _) => &self.tools,
        };
        let size = job.size;
        let id = job.request.id.encode();
        // Before it is queued, as it may be done at once.
        self.in_flight
            .requests()
            .insert(id.clone(), job.cancelled.clone());
        let ahead = self.waiting.fetch_add(size, Ordering::SeqCst);
        // With nothing ahead of it, a request of any size is accepted.
        let refused = if ahead > 0 && ahead + size > MAX_WAITING_BYTES {
            job
        } else {
            match queue.try_send(job) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(job)) => job,
                Err(TrySendError::Disconnected(_)) => {
                    log_error!("the worker is gone; a request was not run");
                    return Ok(());
                }
            }
        };
        self.waiting.fetch_sub(size, Ordering::SeqCst);
        self.in_flight.finish(&id, &refused.cancelled);
        Err(refused.request)
    }

    /// Withholds the reply to a request, and does not run it if it has not
    /// started. Does nothing for one that is answered already or unknown.
    fn cancel_request(&self, id: &Json) {
        let found = self.in_flight.requests().remove(&id.encode());
        if let Some(cancelled) = found {
            cancelled.store(true, Ordering::SeqCst);
            // Full means that the dispatcher is to look anyway.
            let _ = self.wake.try_send(());
        }
    }
}

/// Acts on one message, returning the replies that need no worker.
fn handle(workers: &Workers, line: &[u8]) -> Vec<Json> {
    let (request, work) = match protocol::receive(line, workers.core_only) {
        Action::Nothing => return Vec::new(),
        Action::Send(replies) => return replies,
        Action::Cancel(id) => {
            workers.cancel_request(&id);
            return Vec::new();
        }
        Action::ReadResource { request, uri } => (request, Work::Resource { uri }),
        Action::CallTool {
            request,
            name,
            arguments,
        } => (request, Work::Tool { name, arguments }),
    };
    let size = line.len();
    match workers.queue(Job {
        request,
        work,
        size,
        cancelled: Arc::default(),
    }) {
        Ok(()) => Vec::new(),
        Err(request) => vec![protocol::busy_reply(request)],
    }
}

/// The next line, without its line break; `None` at the end of the input.
fn next_line(input: &mut impl BufRead) -> io::Result<Option<Line>> {
    let mut line = Vec::new();
    let most = MAX_LINE_BYTES as u64 + 1;
    if Read::take(&mut *input, most).read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    } else if line.len() > MAX_LINE_BYTES {
        input.skip_until(b'\n')?;
        return Ok(Some(Line::TooLong));
    }
    Ok(Some(Line::Message(line)))
}

fn read_lines(mut input: impl BufRead, lines: Sender<Line>) {
    loop {
        match next_line(&mut input) {
            Ok(Some(line)) => {
                if lines.send(line).is_err() {
                    return;
                }
            }
            Ok(None) => return,
            Err(error) => {
                log_error!("Error reading input: {error}");
                return;
            }
        }
    }
}

/// The replies to one line of input that need no worker.
fn answer(workers: &Workers, line: Line) -> Vec<Json> {
    let message = match line {
        Line::Message(message) => message,
        Line::TooLong => return vec![protocol::oversized_reply(MAX_LINE_BYTES)],
    };
    catch_unwind(AssertUnwindSafe(|| handle(workers, &message))).unwrap_or_else(|panic| {
        log_error!(
            "panic handling a message: {}",
            panic_message(panic.as_ref())
        );
        Vec::new()
    })
}

/// The bytes a waiting line is counted as, its bookkeeping included.
fn weight(line: &Line) -> usize {
    64 + match line {
        Line::Message(message) => message.len(),
        Line::TooLong => 0,
    }
}

/// The main loop: handles the input until it ends, returning false, or until
/// the server should stop, returning true.
fn converse(
    workers: &Workers,
    writer: &Writer,
    lines: &Receiver<Line>,
    stop: &Receiver<()>,
    broken: &Receiver<()>,
) -> bool {
    // Replies made here that wait for room, and the lines read meanwhile.
    // Reading goes on, within bounds, so that the end of the input is seen
    // even while the client takes nothing.
    let mut pending: VecDeque<String> = VecDeque::new();
    let mut unhandled: VecDeque<Line> = VecDeque::new();
    let mut held = 0;
    let mut ended = false;
    // Never has room, so that sending to it is never chosen.
    let (nowhere, _unread) = bounded::<String>(0);
    let no_lines = never();
    let mut seen = writer.watch();
    loop {
        if pending.is_empty() {
            if let Some(line) = unhandled.pop_front() {
                held -= weight(&line);
                pending.extend(answer(workers, line).iter().map(encode));
                continue;
            }
            if ended {
                return false;
            }
        }
        if ended && writer.stalled(&mut seen, STALL_PATIENCE) {
            return true;
        }
        let input = if ended || held >= MAX_UNHANDLED_BYTES {
            &no_lines
        } else {
            lines
        };
        let output = if pending.is_empty() {
            &nowhere
        } else {
            &writer.lines
        };
        let tick = if ended { after(TICK) } else { never() };
        select! {
            recv(stop) -> _ => return true,
            recv(broken) -> _ => return true,
            recv(input) -> line => match line {
                Ok(line) => {
                    held += weight(&line);
                    unhandled.push_back(line);
                }
                Err(_) => {
                    // The client's patience is counted from here.
                    ended = true;
                    seen = writer.watch();
                }
            },
            send(output, pending.pop_front().unwrap_or_default()) -> _ => {}
            recv(tick) -> _ => {}
        }
    }
}

/// Serves requests from `input` until it ends or `stop` delivers. At the end of
/// input the accepted calls still finish, as long as the client takes their
/// replies; a stop abandons the queued ones and interrupts language servers.
/// The caller closes the runtime afterwards.
pub fn serve(
    runtime: &Arc<Runtime>,
    input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    stop: &Receiver<()>,
) -> io::Result<()> {
    let (broken_sender, broken) = bounded(1);
    let writer = spawn_writer(output, broken_sender)?;
    let (abandon_sender, abandon) = bounded::<()>(0);
    let replies = Replies {
        lines: writer.lines.clone(),
        abandon,
    };
    let workers = spawn_workers(runtime, &replies)?;
    let (line_sender, lines) = bounded(LINES_AHEAD);
    thread::Builder::new()
        .name("stdin".to_string())
        .spawn(move || read_lines(input, line_sender))?;

    let stopped = converse(&workers, &writer, &lines, stop, &broken);

    let Workers {
        tools,
        server_tools,
        resources,
        done,
        cancel,
        in_flight,
        wake,
        ..
    } = workers;
    drop((tools, server_tools, resources));
    // Nothing is ever sent on `done`, so receiving means every worker returned.
    let finished = !stopped && writer.wait(&done, STALL_PATIENCE, stop, &broken);
    if !finished {
        cancel.store(true, Ordering::SeqCst);
        in_flight.cancel_all();
        // So that the calls not yet started are dropped at once.
        let _ = wake.try_send(());
        let still_running = |wait| done.recv_timeout(wait) == Err(RecvTimeoutError::Timeout);
        // Idle language servers are left to be shut down politely. A call
        // still running is probably waiting on one, so they are killed.
        if still_running(STOP_PATIENCE) {
            if let Some(servers) = &runtime.servers {
                servers.interrupt();
            }
            // Workers waiting for room in the reply queue give up.
            drop(abandon_sender);
            if still_running(STOP_GRACE) {
                log_warn!("a tool call is still running; shutting down anyway");
            }
        }
    }
    writer.close(if finished {
        STALL_PATIENCE
    } else {
        STOP_PATIENCE
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Cursor};

    use crossbeam_channel::unbounded;

    use super::*;
    use crate::config::Config;

    fn project() -> (Arc<Runtime>, tempfile::TempDir, tempfile::TempDir) {
        let (root, history) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(root.path().join("a.py"), "def f():\n    pass\n").unwrap();
        let runtime = Runtime::new(&Config {
            project_path: root.path().to_path_buf(),
            history_dir: Some(history.path().to_path_buf()),
            watch: false,
            ..Config::default()
        });
        (Arc::new(runtime.unwrap()), root, history)
    }

    fn request(id: usize, method: &str) -> String {
        format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\"}}\n")
    }

    /// Far more replies than a pipe and the reply queue hold.
    fn many_requests() -> String {
        (0..2_000).map(|id| request(id, "tools/list")).collect()
    }

    #[test]
    fn a_client_that_stops_reading_cannot_hold_up_a_stop() {
        let (runtime, _root, _history) = project();
        let (_never_read, output) = io::pipe().unwrap();
        let (server_input, mut client) = io::pipe().unwrap();
        let (stop_sender, stop) = unbounded();
        let (returned, has_returned) = bounded(1);
        thread::spawn(move || {
            serve(&runtime, BufReader::new(server_input), output, &stop).unwrap();
            let _ = returned.send(());
        });
        // Blocks once the server stops reading; fails when it is gone.
        thread::spawn(move || client.write_all(many_requests().as_bytes()));
        thread::sleep(Duration::from_millis(500));
        assert!(has_returned.try_recv().is_err());
        stop_sender.send(()).unwrap();
        has_returned
            .recv_timeout(Duration::from_secs(5))
            .expect("serve did not return after the stop");
    }

    #[test]
    fn a_client_that_stops_reading_cannot_hold_up_the_end_of_input() {
        let (runtime, _root, _history) = project();
        let (_never_read, output) = io::pipe().unwrap();
        let (_stop_sender, stop) = unbounded::<()>();
        let (returned, has_returned) = bounded(1);
        // More than the pipe takes, from the main loop and from a worker.
        let calls: String = (0..100)
            .map(|id| {
                format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\
                     \"params\":{{\"name\":\"index_project\"}}}}\n"
                ) + &request(1_000 + id, "tools/list")
            })
            .collect();
        thread::spawn(move || {
            serve(&runtime, Cursor::new(calls), output, &stop).unwrap();
            let _ = returned.send(());
        });
        has_returned
            .recv_timeout(STALL_PATIENCE * 3)
            .expect("serve did not return at the end of the input");
    }

    /// A slow reader is not a stopped one: every reply still arrives.
    #[test]
    fn replies_reach_a_slow_reader_after_the_input_ends() {
        let (runtime, _root, _history) = project();
        let (mut client, output) = io::pipe().unwrap();
        let (_stop_sender, stop) = unbounded::<()>();
        let reader = thread::spawn(move || {
            let mut all = Vec::new();
            let mut piece = [0; 64 << 10];
            while let Ok(read @ 1..) = client.read(&mut piece) {
                all.extend_from_slice(&piece[..read]);
                thread::sleep(Duration::from_millis(2));
            }
            all.iter().filter(|&&b| b == b'\n').count()
        });
        let requests: String = (0..200).map(|id| request(id, "tools/list")).collect();
        serve(&runtime, Cursor::new(requests), output, &stop).unwrap();
        assert_eq!(reader.join().unwrap(), 200);
    }

    #[test]
    fn an_overlong_line_is_refused_and_the_next_one_answered() {
        let (runtime, _root, _history) = project();
        let (mut client, output) = io::pipe().unwrap();
        let (_stop_sender, stop) = unbounded::<()>();
        let reader = thread::spawn(move || {
            let mut all = String::new();
            client.read_to_string(&mut all).map(|_| all)
        });
        let input = "x".repeat(MAX_LINE_BYTES + 100) + "\n" + &request(7, "ping");
        serve(&runtime, Cursor::new(input), output, &stop).unwrap();
        let replies = reader.join().unwrap().unwrap();
        assert_eq!(
            replies.lines().collect::<Vec<_>>(),
            [
                "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\
                 \"message\":\"Parse error: message is longer than 16777216 bytes\"}}",
                "{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}",
            ]
        );
    }

    #[test]
    fn lines_are_bounded_at_their_limit() {
        let longest = "x".repeat(MAX_LINE_BYTES);
        let input = format!("{longest}\n{longest}y\nz\r\nlast");
        let mut input = Cursor::new(input);
        let mut next = || next_line(&mut input).unwrap();
        assert_eq!(next(), Some(Line::Message(longest.into_bytes())));
        assert_eq!(next(), Some(Line::TooLong));
        assert_eq!(next(), Some(Line::Message(b"z\r".to_vec())));
        assert_eq!(next(), Some(Line::Message(b"last".to_vec())));
        assert_eq!(next(), None);
    }

    /// Nothing takes jobs from these queues, as if every worker were busy.
    #[test]
    fn reads_wait_apart_from_the_main_loop_and_full_queues_refuse() {
        let (tools, tool_jobs) = bounded(2);
        let (resources, resource_jobs) = bounded(2);
        let (_done_sender, done) = bounded::<()>(0);
        let workers = Workers {
            tools,
            server_tools: None,
            resources,
            waiting: Arc::default(),
            done,
            cancel: Arc::default(),
            in_flight: InFlight::default(),
            wake: bounded(1).0,
            core_only: false,
        };
        let answer = |line: String| -> Vec<String> {
            handle(&workers, line.trim_end().as_bytes())
                .iter()
                .map(Json::encode)
                .collect()
        };
        let call = |id: usize, filler: usize| {
            format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\
                 \"params\":{{\"name\":\"index_project\",\"arguments\":{{\"x\":\"{}\"}}}}}}",
                "x".repeat(filler)
            )
        };
        let read = |id: usize| {
            format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"resources/read\",\
                 \"params\":{{\"uri\":\"repoquiver://brief\"}}}}"
            )
        };
        let busy = |id: usize| {
            vec![format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":-32603,\"message\":\
                 \"Server busy: too many requests are waiting; try again once some have \
                 been answered\"}}}}"
            )]
        };

        assert!(answer(read(1)).is_empty(), "a read is not run here");
        assert_eq!(resource_jobs.len(), 1);
        assert_eq!(answer(request(2, "ping")).len(), 1);
        // By number of jobs.
        assert!(answer(call(3, 0)).is_empty() && answer(call(4, 0)).is_empty());
        assert_eq!(answer(call(5, 0)), busy(5));
        assert_eq!(answer(request(6, "ping")).len(), 1);
        assert!(answer(read(7)).is_empty());
        assert_eq!(answer(read(8)), busy(8));

        // By bytes: one request of any size is taken, then no more than fits.
        for job in tool_jobs.try_iter().chain(resource_jobs.try_iter()) {
            workers.waiting.fetch_sub(job.size, Ordering::SeqCst);
        }
        assert_eq!(workers.waiting.load(Ordering::SeqCst), 0);
        let half = MAX_WAITING_BYTES / 2;
        assert!(answer(call(9, half)).is_empty());
        assert_eq!(answer(call(10, half)), busy(10));
        assert!(answer(call(11, 0)).is_empty());
    }

    fn call(id: usize, name: &str, arguments: &str) -> String {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\
             \"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}\n"
        )
    }

    fn cancellation(id: usize) -> String {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\
             \"params\":{{\"requestId\":{id}}}}}\n"
        )
    }

    /// Writes wait for the session lock, which the test holds: a slow call.
    #[test]
    fn quick_calls_pass_a_slow_one_and_cancelled_calls_get_no_reply() {
        let (runtime, _root, _history) = project();
        let session = runtime.sessions.create_session("p").unwrap().id;
        let directory =
            crate::datadir::ensure(&runtime.config().project_path, &["sessions"]).unwrap();
        let held = crate::datadir::lock(&directory.join(".lock")).unwrap();

        let (server_input, mut client) = io::pipe().unwrap();
        let (from_server, output) = io::pipe().unwrap();
        let (_stop_sender, stop) = unbounded::<()>();
        let served = runtime.clone();
        let server = thread::spawn(move || {
            serve(&served, BufReader::new(server_input), output, &stop).unwrap();
        });
        let (line_sender, replies) = unbounded();
        thread::spawn(move || {
            for line in BufReader::new(from_server).lines() {
                let _ = line_sender.send(line.unwrap());
            }
        });
        let mut send = |line: String| client.write_all(line.as_bytes()).unwrap();
        let id_of = |line: &str| {
            let reply: serde_json::Value = serde_json::from_str(line).unwrap();
            reply["id"].as_u64().unwrap()
        };
        let next = || id_of(&replies.recv_timeout(Duration::from_secs(20)).unwrap());

        let message =
            format!("{{\"session_id\":\"{session}\",\"role\":\"user\",\"content\":\"x\"}}");
        send(call(1, "add_message", &message));
        send(call(2, "create_session", "{}"));
        send(call(3, "detect_monorepo", "{}"));
        assert_eq!(next(), 3);
        send(call(4, "find_symbol", "{\"query\":\"f\"}"));
        send(request(5, "ping"));
        assert_eq!(next(), 5);
        assert!(
            replies.recv_timeout(Duration::from_millis(200)).is_err(),
            "a read overtook the change before it"
        );
        send(cancellation(2));
        send(cancellation(1));
        send(cancellation(99)); // unknown: ignored
        send(request(6, "ping"));
        assert_eq!(next(), 6);
        drop(held);
        assert_eq!(next(), 4);
        send(cancellation(4)); // answered already: ignored
        drop(client);
        server.join().unwrap();
        assert_eq!(
            replies.iter().count(),
            0,
            "a cancelled request was answered"
        );
        // The call that had started ran to its end; the queued one never ran.
        assert_eq!(runtime.sessions.get_messages(&session).len(), 1);
        assert_eq!(runtime.sessions.list_sessions().len(), 1);
    }

    #[test]
    fn reads_share_and_changes_run_alone_in_order() {
        let job = |name: &'static str| Job {
            request: Request {
                id: Json::Null,
                stateless: false,
            },
            work: Work::Tool {
                name,
                arguments: Args::new(),
            },
            size: 0,
            cancelled: Arc::default(),
        };
        let started = |access, cancelled| Running {
            access,
            cancelled: Arc::new(AtomicBool::new(cancelled)),
        };
        let next = |names: &[&'static str], running: &[Running]| {
            next_call(&names.iter().map(|n| job(n)).collect(), running)
        };
        let read = || started(Access::Read, false);
        let dropped_read = || started(Access::Read, true);

        assert_eq!(next(&["find_symbol"], &[read()]), Some(0));
        assert_eq!(next(&["index_project"], &[read()]), None);
        assert_eq!(next(&["index_project"], &[dropped_read()]), Some(0));
        let change = started(Access::Write, false);
        assert_eq!(next(&["find_symbol"], &[change]), None);
        // A cancelled change is still under way.
        let change = started(Access::Write, true);
        assert_eq!(next(&["find_symbol", "add_message"], &[change]), None);
        // Nothing overtakes a waiting change, except what sees no state.
        assert_eq!(next(&["index_project", "find_symbol"], &[read()]), None);
        assert_eq!(
            next(
                &["index_project", "find_symbol", "detect_monorepo"],
                &[read()]
            ),
            Some(2)
        );
        let mut full: Vec<Running> = (0..CALLS_AT_ONCE).map(|_| read()).collect();
        assert_eq!(next(&["find_symbol"], &full), None);
        full[0] = dropped_read();
        assert_eq!(next(&["find_symbol"], &full), Some(0));
        let stuck: Vec<Running> = (0..TOOL_THREADS).map(|_| dropped_read()).collect();
        assert_eq!(next(&["detect_monorepo"], &stuck), None);
    }
}
