//! Starts language servers on demand, keeps them running, and asks them for
//! references. Each server has its own lock, so queries for different servers
//! run concurrently.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use url::Url;

use super::client::{lock, CallError, Client, Killer, Limits, Readiness};
use super::mirror::{Change, Mirror, Scratch};
use super::project::{relative_within, Project};
use super::servers::{language_id, server_for, Refresh, ServerSpec, Workspace, SERVERS};
use super::{Position, ReferenceProvider};
use crate::harness::files::{eval_symlinks, lexical_clean, reason};
use crate::log_debug;

/// The most files held open for a server. Beyond this it is restarted, which
/// reads them all from disk.
const MAX_HELD_FILES: usize = 200;

/// Servers that have not been asked anything for this long are stopped; they
/// can hold gigabytes.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// A server that had this long to answer a request and did not is taken to be
/// hung. One cut off sooner, by a caller's short deadline, is kept.
const HUNG_AFTER: Duration = Duration::from_secs(10);

/// A running server. Fields are dropped in order: the server is stopped before
/// the directories it works in are removed.
struct Session {
    client: Client,
    /// The copy of the sources a server is shown instead of the project.
    mirror: Option<Mirror>,
    /// The private directory of a mirrored server.
    _scratch: Option<Scratch>,
    need: Readiness,
    /// Project paths of the documents held open between queries.
    held: BTreeSet<String>,
}

impl Session {
    /// Where the server sees a project file.
    fn path(&self, project: &Path, rel: &str) -> Option<PathBuf> {
        match &self.mirror {
            Some(mirror) => mirror.path(rel),
            None => Some(lexical_clean(&project.join(rel))),
        }
    }
}

/// How long to wait before retrying a server whose startup or staging failed
/// transiently (e.g. a timeout or race), unlike permanent unavailability.
const RETRY_BACKOFF: Duration = Duration::from_secs(30);

struct Failure {
    message: String,
    /// `None` for permanent failures (restricted mode, missing binary);
    /// `Some(when)` when a later query may retry.
    retry_after: Option<Instant>,
}

/// One server's state. Its lock is held for the length of a query.
struct Slot {
    session: Option<Session>,
    /// A private directory that outlives restarts, so that indexes kept in it
    /// are reused.
    staging: Option<Scratch>,
    /// Why the server could not start.
    failed: Option<Failure>,
    last_used: Instant,
}

struct State {
    project: Project,
    /// In the order of `SERVERS`.
    slots: Vec<Mutex<Slot>>,
    closed: AtomicBool,
    /// Whether servers are started in restricted mode.
    restricted: AtomicBool,
    /// Every server process started, so that shutdown can reach one whose slot
    /// is held by a query.
    processes: Mutex<Vec<Killer>>,
}

impl State {
    fn stop_idle(&self, idle: Duration) {
        for slot in &self.slots {
            let mut slot = match slot.try_lock() {
                Ok(slot) => slot,
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => continue, // in use
            };
            if slot.last_used.elapsed() >= idle {
                slot.session = None;
            }
        }
    }
}

/// Starts language servers on demand and keeps them running. Language servers
/// can execute code from the project they analyze, so only create a manager for
/// projects the user trusts.
/// How often, and after what pause, an empty answer is asked for again.
const EMPTY_RETRIES: u32 = 3;
const EMPTY_PAUSE: Duration = Duration::from_secs(1);

pub struct Manager {
    state: Arc<State>,
    /// Stops the idle reaper when dropped.
    reaper: Mutex<Option<mpsc::Sender<()>>>,
    idle_timeout: Duration,
    /// [`HUNG_AFTER`], which tests shorten.
    pub(super) patience: Duration,
}

/// The command for a server, before its arguments.
fn server_command(project: &Project, program: &OsStr, restricted: bool) -> Result<Command, String> {
    let mut command = if restricted {
        let mut command = super::restricted::command(project, program)
            .map_err(|e| format!("restricted mode: {e}"))?;
        super::restricted::restrict_environment(&mut command);
        command
    } else {
        let mut command = Command::new(program);
        withhold_secrets(&mut command);
        command
    };
    command.envs(project.environment());
    Ok(command)
}

impl Manager {
    /// Serves the project at `root`.
    pub fn new(root: impl AsRef<Path>) -> Manager {
        Manager::for_project(Project::new(canonical_root(root.as_ref())), IDLE_TIMEOUT)
    }

    pub(super) fn for_project(project: Project, idle_timeout: Duration) -> Manager {
        let slots = SERVERS
            .iter()
            .map(|_| {
                Mutex::new(Slot {
                    session: None,
                    staging: None,
                    failed: None,
                    last_used: Instant::now(),
                })
            })
            .collect();
        Manager {
            state: Arc::new(State {
                project,
                slots,
                closed: AtomicBool::new(false),
                restricted: AtomicBool::new(false),
                processes: Mutex::default(),
            }),
            reaper: Mutex::new(None),
            idle_timeout,
            patience: HUNG_AFTER,
        }
    }

    /// Starts servers from now on without network access, sight of credential
    /// files, or environment variables beyond those toolchains use. A server
    /// that cannot be started that way is not started.
    pub fn restrict(&self) {
        self.state.restricted.store(true, Ordering::SeqCst);
    }

    /// The servers that can run, and why the others cannot.
    pub fn available(&self) -> (Vec<String>, Vec<String>) {
        let (mut ready, mut missing) = (Vec::new(), Vec::new());
        let project = &self.state.project;
        let restricted = self.state.restricted.load(Ordering::SeqCst);
        // Restricted, none can run where isolation is not to be had.
        let refused = restricted
            .then(|| server_command(project, OsStr::new("true"), true).err())
            .flatten();
        for spec in SERVERS {
            if let Some(why) = &refused {
                missing.push(format!("{}: {why}", spec.name));
                continue;
            }
            if let Some(why) = restricted
                .then(|| super::restricted::cannot(spec.name))
                .flatten()
            {
                missing.push(format!("{}: restricted mode: {why}", spec.name));
                continue;
            }
            match (spec.prepare)(&self.state.project) {
                Ok(_) => ready.push(spec.name.to_string()),
                Err(e) => missing.push(format!("{}: {e}", spec.name)),
            }
        }
        (ready, missing)
    }

    /// Makes queries in progress fail now and refuses new ones. Does not wait;
    /// follow with [`Manager::close`].
    pub fn interrupt(&self) {
        self.state.closed.store(true, Ordering::SeqCst);
        for process in lock(&self.state.processes).iter() {
            process.kill();
        }
    }

    /// Stops every server. Waits for queries in progress.
    pub fn close(&self) {
        self.state.closed.store(true, Ordering::SeqCst);
        lock(&self.reaper).take();
        // Close slots in parallel so multiple servers shut down within the stop deadline.
        thread::scope(|scope| {
            for slot in &self.state.slots {
                scope.spawn(move || {
                    let mut slot = lock(slot);
                    slot.session = None; // dropping a session stops its server
                    slot.staging = None;
                });
            }
        });
    }

    fn start_reaper(&self) {
        let mut reaper = lock(&self.reaper);
        if reaper.is_some() {
            return;
        }
        let (stop, stopped) = mpsc::channel();
        let state = Arc::downgrade(&self.state);
        let idle = self.idle_timeout;
        let poll = (idle / 4).min(Duration::from_secs(30));
        let spawned = thread::Builder::new()
            .name("lsp-idle".to_string())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(poll) {
                    let Some(state) = state.upgrade() else {
                        return;
                    };
                    state.stop_idle(idle);
                }
            });
        if spawned.is_ok() {
            *reaper = Some(stop);
        }
    }

    /// Returns the running server for `spec`, starting it if needed. `known`
    /// are the files it is to be told about.
    fn session<'a>(
        &self,
        slot: &'a mut Slot,
        spec: &ServerSpec,
        known: &HashMap<String, String>,
        deadline: Instant,
    ) -> Result<&'a mut Session> {
        if slot
            .session
            .as_ref()
            .is_some_and(|s| !s.client.alive() || outdated(spec.refresh, s, known))
        {
            slot.session = None;
        }
        if slot.session.is_none() {
            if let Some(failure) = &slot.failed {
                if failure
                    .retry_after
                    .is_none_or(|until| Instant::now() < until)
                {
                    bail!("{}", failure.message);
                }
                slot.failed = None;
            }
            slot.session = Some(self.start(slot, spec, known, deadline)?);
            self.start_reaper();
        }
        slot.session
            .as_mut()
            .ok_or_else(|| anyhow!("{} is not running", spec.name))
    }

    fn start(
        &self,
        slot: &mut Slot,
        spec: &ServerSpec,
        known: &HashMap<String, String>,
        deadline: Instant,
    ) -> Result<Session> {
        let project = &self.state.project;
        let restricted = self.state.restricted.load(Ordering::SeqCst);
        if let Some(why) = restricted
            .then(|| super::restricted::cannot(spec.name))
            .flatten()
        {
            let failure = format!("{}: restricted mode: {why}", spec.name);
            slot.failed = Some(Failure {
                message: failure.clone(),
                retry_after: None,
            });
            bail!(failure);
        }
        let mut run = (spec.prepare)(project).map_err(|e| anyhow!(e))?;
        let mut mirror = None;
        let mut scratch = None;
        let mut workspace = project.root.clone();
        let mut directory = project.root.clone();
        match spec.workspace {
            Workspace::Project => {}
            Workspace::Staged(stage) => {
                if slot.staging.is_none() {
                    slot.staging = Some(Scratch::new(&project.root).map_err(|e| anyhow!(e))?);
                }
                if let Some(staging) = &slot.staging {
                    run.deadline = Some(deadline);
                    stage(&mut run, &staging.path, &project.root, known).map_err(|e| anyhow!(e))?;
                }
            }
            Workspace::Mirror(layout, stage) => {
                let private = Scratch::new(&project.root).map_err(|e| anyhow!(e))?;
                let mut copy = Mirror::new(private.path.join("mirror"), layout)?;
                copy.update(&project.root, known)?;
                run.deadline = Some(deadline);
                let state = Arc::clone(&self.state);
                run.cancelled = Box::new(move || state.closed.load(Ordering::SeqCst));
                if let Err(e) = stage(&mut run, &private.path, &project.root, known) {
                    let failure = format!("{}: {e}", spec.name);
                    // Transient timeouts/races can succeed later; permanent errors still back off.
                    slot.failed = Some(Failure {
                        message: failure.clone(),
                        retry_after: Some(Instant::now() + RETRY_BACKOFF),
                    });
                    bail!(failure);
                }
                workspace = copy.root.clone();
                // Outside the project, so that version manager files do not apply.
                directory = private.path.clone();
                mirror = Some(copy);
                scratch = Some(private);
            }
        }

        let mut command = match server_command(project, run.path.as_os_str(), restricted) {
            Ok(command) => command,
            Err(e) => {
                let failure = format!("{}: {e}", spec.name);
                slot.failed = Some(Failure {
                    message: failure.clone(),
                    retry_after: None,
                });
                bail!(failure);
            }
        };
        command.args(&run.args).current_dir(directory).envs(run.env);
        let root_uri = file_uri(&workspace);
        let mut client =
            match Client::start(command, root_uri.clone(), run.configure, Limits::default()) {
                Ok(client) => client,
                Err(e) => {
                    let permanent = matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                    );
                    let failure = format!("{} did not start: {}", spec.name, reason(&e));
                    slot.failed = Some(Failure {
                        message: failure.clone(),
                        retry_after: (!permanent).then(|| Instant::now() + RETRY_BACKOFF),
                    });
                    bail!(failure);
                }
            };
        {
            let mut processes = lock(&self.state.processes);
            processes.retain(Killer::running);
            processes.push(client.killer());
        }
        if self.state.closed.load(Ordering::SeqCst) {
            bail!("language servers are shut down"); // dropping the client stops it
        }
        let params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "workspaceFolders": [{"uri": root_uri, "name": "project"}],
            "initializationOptions": run.options,
            "capabilities": {
                "window": {"workDoneProgress": true},
                "experimental": {"serverStatusNotification": true},
                "workspace": {
                    "configuration": true,
                    "workspaceFolders": true,
                    "didChangeWatchedFiles": {"dynamicRegistration": true},
                },
                "textDocument": {"references": {}},
            },
        });
        if let Err(e) = client.call("initialize", params, deadline) {
            let failure = format!("{} did not initialize: {e}", spec.name);
            if Instant::now() < deadline {
                slot.failed = Some(Failure {
                    message: failure.clone(),
                    retry_after: Some(Instant::now() + RETRY_BACKOFF),
                });
            }
            bail!(failure);
        }
        client
            .notify("initialized", json!({}))
            .map_err(|e| anyhow!(e))?;
        if let Some((method, params)) = run.after_initialize {
            // A server that does not know the request is still usable.
            if let Err(e) = client.call(method, params, deadline) {
                log_debug!("{}: {method}: {e}", spec.name);
            }
        }
        // Start the settle quiet window after `initialized`, not process spawn.
        client.status().disturbed();
        client.known_content = Some(known.clone());
        Ok(Session {
            client,
            mirror,
            _scratch: scratch,
            need: run.need.unwrap_or(spec.need),
            held: BTreeSet::new(),
        })
    }

    /// Converts a file URI to a project path.
    fn relative(&self, mirror: Option<&Mirror>, uri: &str) -> Option<String> {
        let parsed = Url::parse(uri).ok().filter(|u| u.scheme() == "file")?;
        let full = uri_path(&parsed)?;
        if let Some(mirror) = mirror {
            let inside = relative_within(&mirror.root, &full)?;
            return mirror.origin(&inside).map(str::to_string);
        }
        let root = &self.state.project.root;
        // Servers may answer with the resolved form of a linked root.
        let real = eval_symlinks(root).ok();
        std::iter::once(root)
            .chain(real.as_ref())
            .filter_map(|root| relative_within(root, &full))
            .find(|rest| !rest.as_os_str().is_empty())
            .map(|rest| crate::util::to_slash(&rest))
    }

    fn read_lines(&self, path: &str) -> Result<Vec<Vec<u8>>> {
        let full = lexical_clean(&self.state.project.root.join(path));
        // The file may have become a link since it was indexed.
        let data = crate::util::read_within(
            &self.state.project.root,
            &full,
            crate::util::MAX_NAMED_FILE_BYTES,
        )
        .map_err(|e| anyhow!("open {}: {}", full.display(), reason(&e)))?;
        Ok(split_lines(&data))
    }

    /// Reports files created, changed, or deleted since the last request.
    fn sync(
        &self,
        session: &mut Session,
        refresh: Refresh,
        files: &HashMap<String, String>,
    ) -> Result<()> {
        let Some(known) = &session.client.known_content else {
            return Ok(());
        };
        if known == files {
            return Ok(());
        }
        let root = &self.state.project.root;
        let events: Vec<(PathBuf, Change)> = match &mut session.mirror {
            Some(mirror) => mirror.update(root, files)?,
            None => {
                let mut events: Vec<(&String, Change)> = files
                    .iter()
                    .filter_map(|(path, hash)| match known.get(path) {
                        None => Some((path, Change::Created)),
                        Some(old) if old != hash => Some((path, Change::Changed)),
                        Some(_) => None,
                    })
                    .chain(
                        known
                            .keys()
                            .filter(|p| !files.contains_key(*p))
                            .map(|p| (p, Change::Deleted)),
                    )
                    .collect();
                events.sort();
                events
                    .into_iter()
                    .map(|(p, kind)| (lexical_clean(&root.join(p)), kind))
                    .collect()
            }
        };
        if !events.is_empty() {
            let changes: Vec<Value> = events
                .iter()
                .map(|(path, kind)| json!({"uri": file_uri(path), "type": *kind as u8}))
                .collect();
            // A failure shows in the request that follows.
            let _ = session.client.notify(
                "workspace/didChangeWatchedFiles",
                json!({"changes": changes}),
            );
            if refresh == Refresh::HoldOpen {
                for (path, kind) in &events {
                    if let Some(rel) = relative_within(root, path) {
                        self.hold_open(session, &crate::util::to_slash(&rel), *kind)?;
                    }
                }
            }
            session.client.status().disturbed();
        }
        session.client.known_content = Some(files.clone());
        Ok(())
    }

    /// Replaces what the server holds open for a file that changed.
    fn hold_open(&self, session: &mut Session, rel: &str, change: Change) -> Result<()> {
        let uri = file_uri(&lexical_clean(&self.state.project.root.join(rel)));
        if session.held.remove(rel) {
            did_close(&session.client, &uri);
        }
        if change != Change::Deleted {
            // A file gone since it was indexed has nothing to hold.
            if let Ok(lines) = self.read_lines(rel) {
                did_open(&session.client, &uri, rel, &lines)?;
                session.held.insert(rel.to_string());
            }
        }
        Ok(())
    }

    /// Runs one references request against a started server.
    fn query(
        &self,
        client: &Client,
        uri: &str,
        at: &Position,
        source: &[Vec<u8>],
        patient: bool,
        deadline: Instant,
    ) -> Result<Vec<Value>> {
        let line = &source[at.line - 1];
        let params = json!({
            "textDocument": {"uri": uri},
            "position": {"line": at.line - 1, "character": utf16_length(&line[..at.column])},
            "context": {"includeDeclaration": false},
        });
        let (mut attempt, mut empty) = (0, 0);
        loop {
            match client.call("textDocument/references", params.clone(), deadline) {
                Ok(Value::Array(found))
                    if found.is_empty()
                        && patient
                        && empty < EMPTY_RETRIES
                        && Instant::now() + EMPTY_PAUSE < deadline =>
                {
                    empty += 1;
                    thread::sleep(EMPTY_PAUSE);
                }
                Ok(Value::Array(found)) => return Ok(found),
                Ok(Value::Null) => return Ok(Vec::new()),
                Ok(_) => bail!("textDocument/references: unexpected result"),
                // The server asks for a retry when it was still changing.
                Err(CallError::Response {
                    code: -32802 | -32801,
                    ..
                }) if attempt < 3 => {
                    attempt += 1;
                    thread::sleep(Duration::from_millis(500));
                }
                Err(e) => bail!("{e}"),
            }
        }
    }

    /// The server's answer as project positions, limited to indexed files.
    fn positions(
        &self,
        mirror: Option<&Mirror>,
        found: &[Value],
        known: &HashMap<String, String>,
        at: &Position,
        source: Vec<Vec<u8>>,
    ) -> Vec<Position> {
        let mut lines = HashMap::from([(at.path.clone(), source)]);
        let mut seen = HashSet::new();
        for location in found {
            let uri = location["uri"].as_str();
            let Some(path) = uri.and_then(|uri| self.relative(mirror, uri)) else {
                continue;
            };
            if !known.contains_key(&path) {
                continue;
            }
            if !lines.contains_key(&path) {
                let Ok(read) = self.read_lines(&path) else {
                    continue;
                };
                lines.insert(path.clone(), read);
            }
            let start = &location["range"]["start"];
            let number = start["line"].as_u64().and_then(|n| usize::try_from(n).ok());
            let Some((number, text)) = number.and_then(|n| Some((n, lines[&path].get(n)?))) else {
                continue;
            };
            let column = byte_offset(text, start["character"].as_i64().unwrap_or(0));
            seen.insert(Position {
                path,
                line: number + 1,
                column,
                name: String::new(),
            });
        }
        let mut out: Vec<Position> = seen.into_iter().collect();
        out.sort();
        out
    }
}

impl ReferenceProvider for Manager {
    fn server(&self, language: &str) -> Result<Option<String>, String> {
        let Some(index) = server_for(language) else {
            return Ok(None);
        };
        let spec = &SERVERS[index];
        match (spec.prepare)(&self.state.project) {
            Ok(_) => Ok(Some(spec.name.to_string())),
            Err(e) => Err(format!("{} is unavailable: {e}", spec.name)),
        }
    }

    fn references(
        &self,
        language: &str,
        at: &Position,
        files: &HashMap<String, String>,
        deadline: Instant,
    ) -> Result<Vec<Position>> {
        let Some(index) = server_for(language) else {
            bail!(
                "no language server is supported for {}",
                crate::util::quote(language)
            );
        };
        let spec = &SERVERS[index];
        let Some(mut slot) = lock_until(&self.state.slots[index], deadline) else {
            bail!(
                "{} is busy with another query: context deadline exceeded",
                spec.name
            );
        };
        if self.state.closed.load(Ordering::SeqCst) {
            bail!("language servers are shut down");
        }
        let known: HashMap<String, String> = files
            .iter()
            .filter(|(path, _)| spec.language_ids.contains(&language_id(path)))
            .map(|(path, hash)| (path.clone(), hash.clone()))
            .collect();

        let result = (|| {
            let session = self.session(&mut slot, spec, &known, deadline)?;
            self.sync(session, spec.refresh, &known)?;

            let source = self.read_lines(&at.path)?;
            let line = at.line.checked_sub(1).and_then(|n| source.get(n));
            let Some(line) = line.filter(|line| at.column <= line.len()) else {
                bail!("position {}:{} is outside the file", at.path, at.line);
            };
            if !line[at.column..].starts_with(at.name.as_bytes()) {
                bail!("{} changed since it was indexed", at.path);
            }
            let Some(uri) = session
                .path(&self.state.project.root, &at.path)
                .map(|p| file_uri(&p))
            else {
                return Ok(Vec::new()); // a file the server is not shown
            };
            // Open the file as it is now, even if an older copy is being held.
            let held = session.held.contains(&at.path);
            if held {
                did_close(&session.client, &uri);
            }
            did_open(&session.client, &uri, &at.path, &source)?;
            // A server still loading is kept for the next query; one that does
            // not answer a request is replaced.
            let mut hung = false;
            let found = session
                .client
                .settle(spec.quiet, session.need, deadline)
                .map_err(|e| anyhow!(e))
                .and_then(|()| {
                    let asked = Instant::now();
                    // clangd can be quiet before its background index covers
                    // the project, and then finds nothing.
                    let patient = session.need == Readiness::Indexed;
                    let found = self.query(&session.client, &uri, at, &source, patient, deadline);
                    hung = found.is_err()
                        && Instant::now() >= deadline
                        && asked.elapsed() >= self.patience;
                    found
                });
            if !held {
                did_close(&session.client, &uri);
            }
            match found {
                Ok(found) => {
                    Ok(self.positions(session.mirror.as_ref(), &found, &known, at, source))
                }
                Err(e) => {
                    if hung {
                        slot.session = None;
                    }
                    Err(e)
                }
            }
        })();
        slot.last_used = Instant::now();
        result
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.close();
    }
}

/// Locks `mutex`, giving up at `deadline`.
fn lock_until<T>(mutex: &Mutex<T>, deadline: Instant) -> Option<MutexGuard<'_, T>> {
    loop {
        match mutex.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => {
                let left = deadline.checked_duration_since(Instant::now())?;
                thread::sleep(left.min(Duration::from_millis(10)));
            }
        }
    }
}

/// Servers match files against canonical paths. On Windows this also expands
/// short names such as RUNNER~1, which gopls does not match to the module.
fn canonical_root(root: &Path) -> PathBuf {
    let absolute = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    eval_symlinks(&absolute).unwrap_or_else(|_| lexical_clean(&absolute))
}

fn did_open(client: &Client, uri: &str, path: &str, lines: &[Vec<u8>]) -> Result<()> {
    let text: Vec<String> = lines.iter().map(|line| lossy(line)).collect();
    let document = json!({
        "uri": uri, "languageId": language_id(path), "version": 1, "text": text.join("\n"),
    });
    client
        .notify("textDocument/didOpen", json!({"textDocument": document}))
        .map_err(|e| anyhow!(e))
}

fn did_close(client: &Client, uri: &str) {
    // A failure shows in the request that follows.
    let _ = client.notify(
        "textDocument/didClose",
        json!({"textDocument": {"uri": uri}}),
    );
}

/// Whether a running server has to be restarted to see the files as they are.
fn outdated(refresh: Refresh, session: &Session, files: &HashMap<String, String>) -> bool {
    let Some(known) = &session.client.known_content else {
        return false;
    };
    match refresh {
        Refresh::Notify => false,
        Refresh::HoldOpen => {
            let changed = files
                .iter()
                .filter(|(path, hash)| known.get(*path) != Some(*hash));
            session.held.len() + changed.count() > MAX_HELD_FILES
        }
        Refresh::RestartOnNewFiles => {
            known.len() != files.len() || files.keys().any(|path| !known.contains_key(path))
        }
        Refresh::Restart => known != files,
    }
}

fn file_uri(path: &Path) -> String {
    Url::from_file_path(path)
        .map(String::from)
        .unwrap_or_default()
}

fn uri_path(uri: &Url) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let bytes = percent_decode_str(uri.path()).collect();
        Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
    }
    #[cfg(not(unix))]
    {
        // Servers may encode the drive colon, which `to_file_path` rejects.
        let path = percent_decode_str(uri.path()).decode_utf8().ok()?;
        match uri.host_str() {
            Some(host) => Some(PathBuf::from(format!("//{host}{path}"))),
            None => Some(PathBuf::from(path.trim_start_matches('/'))),
        }
    }
}

fn split_lines(data: &[u8]) -> Vec<Vec<u8>> {
    let mut lines: Vec<Vec<u8>> = data.split(|&c| c == b'\n').map(<[u8]>::to_vec).collect();
    let last = lines.len() - 1;
    for line in &mut lines[..last] {
        if line.last() == Some(&b'\r') {
            line.pop();
        }
    }
    lines
}

/// A line as text, with each byte that is not UTF-8 replaced by U+FFFD so that
/// offsets count it as one unit.
fn lossy(line: &[u8]) -> String {
    let mut out = String::with_capacity(line.len());
    for chunk in line.utf8_chunks() {
        out.push_str(chunk.valid());
        out.extend(chunk.invalid().iter().map(|_| char::REPLACEMENT_CHARACTER));
    }
    out
}

fn utf16_length(line: &[u8]) -> usize {
    lossy(line).encode_utf16().count()
}

/// Converts a UTF-16 offset in a line to a byte offset.
fn byte_offset(line: &[u8], mut units: i64) -> usize {
    let mut offset = 0;
    for chunk in line.utf8_chunks() {
        for c in chunk.valid().chars() {
            if units <= 0 {
                return offset;
            }
            units -= c.len_utf16() as i64;
            offset += c.len_utf8();
        }
        for _ in chunk.invalid() {
            if units <= 0 {
                return offset;
            }
            units -= 1;
            offset += 1;
        }
    }
    offset
}

/// Keeps the credentials in this process's environment out of a child's.
pub(super) fn withhold_secrets(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        if names_a_secret(&name) {
            command.env_remove(name);
        }
    }
}

/// Whether an environment variable is, by its name, a credential. A language
/// server can run project code and needs none: module downloads are off.
fn names_a_secret(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    name == "SSH_AUTH_SOCK"
        || [
            "TOKEN",
            "SECRET",
            "PASSWORD",
            "PASSWD",
            "CREDENTIAL",
            "API_KEY",
            "APIKEY",
            "ACCESS_KEY",
            "PRIVATE_KEY",
        ]
        .iter()
        .any(|part| name.contains(part))
}

#[cfg(test)]
mod secret_tests {
    #[test]
    fn credentials_are_recognized_by_name() {
        let secret = |name: &str| super::names_a_secret(std::ffi::OsStr::new(name));
        for name in [
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_ACCESS_KEY_ID",
            "OPENAI_API_KEY",
            "npm_config__authToken",
            "PGPASSWORD",
            "SSH_AUTH_SOCK",
        ] {
            assert!(secret(name), "{name}");
        }
        for name in [
            "PATH",
            "HOME",
            "GOPATH",
            "GOFLAGS",
            "JAVA_HOME",
            "CARGO_HOME",
            "KEYBOARD",
        ] {
            assert!(!secret(name), "{name}");
        }
    }
}
