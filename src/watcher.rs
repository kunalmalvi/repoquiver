//! Keeps the index current while the server runs. Every query also rescans on
//! demand, so watching is an optimization: whatever cannot be watched is
//! logged and skipped.
//!
//! Changes are collected until the tree is quiet, but a query does not wait for
//! that: it first has the watcher apply what it holds.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use crossbeam_channel::{at, bounded, never, select, unbounded, Receiver, Sender, TrySendError};
use notify::event::{EventKind, ModifyKind, RenameMode};
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use walkdir::WalkDir;

use crate::indexer::{is_secret_file, Indexer};
use crate::parser::detect_language;
use crate::util::{base, to_slash};
use crate::{log_info, log_warn};

/// How long the tree must be quiet before changes are indexed.
const DEBOUNCE: Duration = Duration::from_millis(300);
/// Pending paths that are indexed without waiting for quiet.
const MAX_PENDING_EVENTS: usize = 4096;
/// Undelivered events held before further ones count as lost, as in the
/// kernel's own queue.
const QUEUE_CAPACITY: usize = 16384;
/// Parsing recurses, so the threads that index need more than the default.
const STACK_SIZE: usize = 16 << 20;
/// The longest a query waits for changes to be applied.
const CATCH_UP_PATIENCE: Duration = Duration::from_secs(60);

/// What last happened to a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Created,
    Written,
    /// Deleted or renamed away.
    Removed,
}

/// How far the event loop has got with what was reported to it.
#[derive(Default)]
struct Progress {
    /// Events queued, each counted before it is sent.
    queued: AtomicU64,
    /// How many of them the index reflects.
    applied: AtomicU64,
}

/// Watches a project tree and feeds changes to its indexer.
pub struct FileWatcher {
    indexer: Arc<Indexer>,
    events: Receiver<notify::Result<Event>>,
    /// Set when an event did not fit the queue.
    lost: Arc<AtomicBool>,
    progress: Arc<Progress>,
    state: Mutex<State>,
}

enum State {
    Ready(RecommendedWatcher),
    Running {
        stop: Sender<()>,
        thread: JoinHandle<()>,
    },
    Closed,
}

impl FileWatcher {
    /// Fails when the system cannot provide a watcher, for example when the
    /// limit on inotify instances is reached.
    pub fn new(indexer: Arc<Indexer>) -> Result<Self> {
        let (sender, events) = bounded(QUEUE_CAPACITY);
        let lost = Arc::new(AtomicBool::new(false));
        let overflowed = lost.clone();
        let progress = Arc::new(Progress::default());
        let counted = progress.clone();
        let watcher = RecommendedWatcher::new(
            move |message: notify::Result<Event>| {
                // The indexer's own reads are reported too; drop them early.
                if matches!(&message, Ok(event) if !is_change(&event.kind)) {
                    return;
                }
                if let Err(error) = sender.try_send(message) {
                    if matches!(error, TrySendError::Full(_)) {
                        overflowed.store(true, Ordering::SeqCst);
                    }
                } else {
                    counted.queued.fetch_add(1, Ordering::SeqCst);
                }
            },
            Config::default(),
        )?;
        Ok(Self {
            indexer,
            events,
            lost,
            progress,
            state: Mutex::new(State::Ready(watcher)),
        })
    }

    /// Watches the tree under `root` on a background thread. Starting twice
    /// does nothing.
    pub fn start(&self, root: impl AsRef<Path>) -> Result<()> {
        let root = crate::config::absolute(root.as_ref())?;
        let mut state = self.lock();
        let mut watcher = match std::mem::replace(&mut *state, State::Closed) {
            State::Ready(watcher) => watcher,
            State::Closed => bail!("file already closed"),
            running => {
                *state = running;
                return Ok(());
            }
        };
        match watch_root(&mut watcher, &root) {
            Ok(true) => {}
            Ok(false) => self.indexer.watch_incomplete(),
            Err(error) => {
                *state = State::Ready(watcher);
                return Err(error);
            }
        }

        let (stop, stopped) = bounded(0);
        let events = self.events.clone();
        let lost = self.lost.clone();
        let event_loop = EventLoop {
            indexer: self.indexer.clone(),
            root: root.clone(),
            resolved: std::fs::canonicalize(&root)
                .ok()
                .filter(|real| *real != root),
            watcher,
            pending: BTreeMap::new(),
            recovering: Arc::default(),
            progress: self.progress.clone(),
        };
        let (requests, requested) = unbounded();
        let thread = thread::Builder::new()
            .name("file-watcher".to_string())
            .stack_size(STACK_SIZE)
            .spawn(move || event_loop.run(&events, &stopped, requested, &lost))?;
        *state = State::Running { stop, thread };
        self.indexer.set_catch_up(Some(self.catch_up(requests)));
        log_info!("file watcher started for {}", root.display());
        Ok(())
    }

    /// What a query calls to see the changes still waiting for quiet: asks the
    /// event loop to apply them, and waits until it has.
    fn catch_up(&self, requests: Sender<Sender<()>>) -> Arc<dyn Fn() + Send + Sync> {
        let (progress, lost) = (self.progress.clone(), self.lost.clone());
        Arc::new(move || {
            let queued = progress.queued.load(Ordering::SeqCst);
            if progress.applied.load(Ordering::SeqCst) >= queued && !lost.load(Ordering::SeqCst) {
                return;
            }
            let (done, wait) = bounded(1);
            if requests.send(done).is_ok() {
                // Disconnects at once when the watcher stops.
                let _ = wait.recv_timeout(CATCH_UP_PATIENCE);
            }
        })
    }

    /// Applies one event immediately, without debouncing or ignore rules.
    pub fn on_change(&self, event: &Event) {
        if let Some((path, change)) = change_of(event) {
            process_batch(
                &self.indexer,
                &BTreeMap::from([(path.to_path_buf(), change)]),
            );
        }
    }

    /// Stops watching and waits for any indexing in progress. Changes still
    /// waiting for quiet are dropped. Later calls do nothing.
    pub fn close(&self) -> Result<()> {
        let previous = std::mem::replace(&mut *self.lock(), State::Closed);
        if let State::Running { stop, thread } = previous {
            self.indexer.set_catch_up(None);
            drop(stop);
            if thread.join().is_err() {
                bail!("file watcher thread panicked");
            }
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for FileWatcher {
    fn drop(&mut self) {
        if let Err(error) = self.close() {
            log_warn!("{error}");
        }
    }
}

struct EventLoop {
    indexer: Arc<Indexer>,
    root: PathBuf,
    /// The root with links resolved, when that differs.
    resolved: Option<PathBuf>,
    watcher: RecommendedWatcher,
    pending: BTreeMap<PathBuf, Change>,
    /// Set while a rescan is waiting to start.
    recovering: Arc<AtomicBool>,
    progress: Arc<Progress>,
}

impl EventLoop {
    /// Runs until the sender of `stopped` is dropped. Each sender received from
    /// `requests` is answered once everything reported so far is applied.
    fn run(
        mut self,
        events: &Receiver<notify::Result<Event>>,
        stopped: &Receiver<()>,
        mut requests: Receiver<Sender<()>>,
        lost: &AtomicBool,
    ) {
        let mut deadline: Option<Instant> = None;
        let mut received = 0;
        loop {
            let timer = deadline.map_or_else(never, at);
            let mut waiting = None;
            select! {
                recv(stopped) -> _ => return,
                recv(events) -> message => {
                    let Ok(message) = message else { return };
                    received += 1;
                    self.take(message, &mut deadline);
                }
                recv(requests) -> request => {
                    match request {
                        Ok(done) => waiting = Some(done),
                        Err(_) => requests = never(),
                    }
                    for message in events.try_iter().take(QUEUE_CAPACITY) {
                        received += 1;
                        self.take(message, &mut deadline);
                    }
                }
                recv(timer) -> _ => {
                    self.flush();
                    deadline = None;
                }
            }
            if lost.swap(false, Ordering::SeqCst) {
                self.recover(&"event queue overflow");
            }
            if waiting.is_some() {
                self.flush();
                deadline = None;
            }
            if self.pending.is_empty() {
                self.progress.applied.store(received, Ordering::SeqCst);
            }
            if let Some(done) = waiting {
                let _ = done.send(());
            }
        }
    }

    /// Accepts one event, and indexes what is pending if there is enough of it.
    fn take(&mut self, message: notify::Result<Event>, deadline: &mut Option<Instant>) {
        if self.accept(message) {
            if self.pending.len() >= MAX_PENDING_EVENTS {
                self.flush();
                *deadline = None;
            } else {
                *deadline = Some(Instant::now() + DEBOUNCE);
            }
        }
    }

    /// Notes the change an event reports; false when there is nothing to index.
    fn accept(&mut self, message: notify::Result<Event>) -> bool {
        let event = match message {
            Ok(event) if !event.need_rescan() => event,
            Ok(_) => {
                self.recover(&"event queue overflow");
                return false;
            }
            Err(error) => {
                self.recover(&error);
                return false;
            }
        };
        let Some((path, change)) = change_of(&event) else {
            return false;
        };
        let path = &under_root(&self.root, self.resolved.as_deref(), path);
        let is_dir = path.symlink_metadata().is_ok_and(|info| info.is_dir());
        // A project reached through a linked root is not followed.
        if should_ignore(&self.root, path, is_dir) {
            // A hidden directory may have taken the name of an indexed file
            // before this is looked at. The file must still leave the index.
            let replaced_file = is_dir
                && change != Change::Written
                && self
                    .indexer
                    .get_file_info(&path.to_string_lossy())
                    .is_some();
            if replaced_file {
                note(&mut self.pending, path.to_path_buf(), change);
            }
            return replaced_file;
        }
        // Which files are listed, or how imports resolve, may change although
        // no indexed file does: the next query has to scan.
        // Only a tsconfig can name another file to read, and that is JSON.
        let extended = path.extension().is_some_and(|ext| ext == "json");
        if decides_the_index(path) || (extended && self.indexer.resolves_through(path)) {
            self.indexer.invalidate();
        }
        // A directory, and what was removed, may be anything: `mv src src.bak`.
        if change != Change::Removed && !is_dir && is_editor_temp_file(path) {
            return false;
        }
        if change == Change::Removed && !WHOLE_TREE {
            // Release inotify watch descriptors for removed/renamed directories.
            let _ = self.watcher.unwatch(path);
        }
        if change == Change::Created && is_dir {
            if !WHOLE_TREE {
                match add_tree(&mut self.watcher, &self.root, path) {
                    Ok(true) => {}
                    Ok(false) => self.indexer.watch_incomplete(),
                    // One that is gone again is not missed.
                    Err(error) if path.is_dir() => {
                        log_warn!("failed to watch new directory {}: {error}", path.display());
                        self.indexer.watch_incomplete();
                    }
                    Err(_) => {}
                }
            }
            // Files may have appeared before their directory was watched.
            let root = &self.root;
            let mut ignores = crate::indexer::IgnoreTree::new(root);
            for entry in WalkDir::new(path)
                .follow_root_links(false)
                .into_iter()
                .filter_entry(|e| {
                    if !e.file_type().is_dir() {
                        return true;
                    }
                    if should_ignore(root, e.path(), true) {
                        return false;
                    }
                    !e.path()
                        .strip_prefix(root)
                        .ok()
                        .map(to_slash)
                        .is_some_and(|rel| !rel.is_empty() && ignores.excludes(&rel, true))
                })
                .flatten()
            {
                if entry.file_type().is_file()
                    && is_indexable(entry.path())
                    && !should_ignore(root, entry.path(), false)
                {
                    note(&mut self.pending, entry.into_path(), Change::Created);
                }
            }
        }
        note(&mut self.pending, path.to_path_buf(), change);
        true
    }

    fn flush(&mut self) {
        if !self.pending.is_empty() {
            process_batch(&self.indexer, &std::mem::take(&mut self.pending));
        }
    }

    /// Rescans in the background after events were lost. Losses reported
    /// while a recovery scan is running share a single follow-up pass.
    fn recover(&self, reason: &dyn Display) {
        log_warn!("file watcher error (scheduling recovery reconciliation): {reason}");
        self.indexer.invalidate();
        if self.recovering.swap(true, Ordering::SeqCst) {
            return;
        }
        let indexer = self.indexer.clone();
        let recovering = self.recovering.clone();
        let rescan = move || {
            let outcome = indexer.ensure_fresh(Some(Duration::ZERO));
            recovering.store(false, Ordering::SeqCst);
            if let Err(error) = outcome {
                log_warn!("watcher recovery scan failed: {error}");
            }
        };
        let spawned = thread::Builder::new()
            .name("watch-recovery".to_string())
            .stack_size(STACK_SIZE)
            .spawn(rescan);
        if let Err(error) = spawned {
            self.recovering.store(false, Ordering::SeqCst);
            log_warn!("watcher recovery scan failed: {error}");
        }
    }
}

/// Opening, closing, and permission changes leave the content alone.
fn is_change(kind: &EventKind) -> bool {
    !matches!(
        kind,
        EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(_))
    )
}

fn change_of(event: &Event) -> Option<(&Path, Change)> {
    let path = event.paths.first()?.as_path();
    let change = match event.kind {
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
            Change::Created
        }
        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
            Change::Removed
        }
        // Both halves of this rename have been reported already.
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => return None,
        // Some platforms do not say which way a rename went.
        EventKind::Modify(ModifyKind::Name(_)) => match path.symlink_metadata() {
            Ok(_) => Change::Created,
            Err(_) => Change::Removed,
        },
        ref kind if !is_change(kind) => return None,
        _ => Change::Written,
    };
    Some((path, change))
}

/// Adds a change to those waiting. A later write does not hide that something
/// was created or removed under this name.
fn note(pending: &mut BTreeMap<PathBuf, Change>, path: PathBuf, change: Change) {
    let kept = pending.entry(path).or_insert(change);
    if change != Change::Written {
        *kept = change;
    }
}

fn process_batch(indexer: &Indexer, batch: &BTreeMap<PathBuf, Change>) {
    let mut changed = Vec::new();
    let mut removed = Vec::new();
    let mut replaced = Vec::new();
    // What is on disk decides: macOS reports a creation and a removal of the
    // same path in either order.
    for (path, change) in batch {
        match path.symlink_metadata() {
            Err(error) => {
                if error.kind() == ErrorKind::NotFound {
                    removed.push(path);
                }
            }
            // Like the scanner, never follow links. A file that a link replaced
            // must also leave the index.
            Ok(info) if info.file_type().is_symlink() => removed.push(path),
            Ok(info) => {
                if info.is_file() && is_indexable(path) {
                    changed.push(path);
                }
                // Something else may have had this name before: what was
                // indexed below it has to be looked for.
                if *change != Change::Written {
                    replaced.push(path);
                }
            }
        }
    }
    if let Err(error) = indexer.apply_changes(&replaced, &removed, &changed) {
        log_warn!("failed to update index: {error}");
    }
}

/// Windows and macOS watch a whole tree with one handle. Watching each directory
/// there would be slow to set up on macOS, and on Windows would stop users from
/// renaming the directories above a watched one. Elsewhere each directory is
/// watched, so that dependency directories cost nothing.
const WHOLE_TREE: bool = cfg!(any(windows, target_os = "macos"));

/// As [`add_tree`], for the whole project.
fn watch_root(watcher: &mut impl Watcher, root: &Path) -> Result<bool> {
    if WHOLE_TREE {
        watcher.watch(root, RecursiveMode::Recursive)?;
        return Ok(true);
    }
    add_tree(watcher, root, root)
}

/// Events may name the root with its links resolved, as macOS does for paths
/// under /var. Returns the path below the root as the caller named it.
fn under_root(root: &Path, resolved: Option<&Path>, path: &Path) -> PathBuf {
    match resolved.and_then(|resolved| path.strip_prefix(resolved).ok()) {
        Some(rest) => root.join(rest),
        None => path.to_path_buf(),
    }
}

/// Watches `dir` and its subdirectories, skipping hidden, dependency, and
/// gitignored directories so build outputs do not exhaust OS watch limits.
/// Failing to watch a subdirectory is logged and skipped; queries still rescan
/// the project, so the index stays correct. False when one was skipped.
fn add_tree(watcher: &mut impl Watcher, root: &Path, dir: &Path) -> Result<bool> {
    let mut warned = false;
    let mut ignores = crate::indexer::IgnoreTree::new(root);
    let mut walk = WalkDir::new(dir).follow_root_links(false).into_iter();
    while let Some(entry) = walk.next() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if error.path() == Some(dir) => return Err(error.into()),
            Err(_) => continue,
        };
        if !entry.file_type().is_dir() {
            continue;
        }
        if should_ignore(root, entry.path(), true) {
            walk.skip_current_dir();
            continue;
        }
        if let Ok(relative) = entry.path().strip_prefix(root) {
            let rel = to_slash(relative);
            if !rel.is_empty() && ignores.excludes(&rel, true) {
                walk.skip_current_dir();
                continue;
            }
        }
        if let Err(error) = watcher.watch(entry.path(), RecursiveMode::NonRecursive) {
            if entry.path() == root {
                return Err(error.into());
            }
            // Removed or renamed since it was listed, which is reported too.
            if !entry.path().is_dir() {
                walk.skip_current_dir();
                continue;
            }
            if !warned {
                log_warn!("not watching some directories ({error}); changes there are picked up on the next query");
                warned = true;
            }
            walk.skip_current_dir();
        }
    }
    Ok(!warned)
}

/// Whether a path is outside the project, in a hidden or dependency directory,
/// or a secret. Only the part below `root` counts. A hidden file is indexed
/// like any other, as `.eslintrc.js` is.
fn should_ignore(root: &Path, path: &Path, is_dir: bool) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let name = part.as_os_str().to_string_lossy();
        if name == ".." {
            return true;
        }
        // Hidden directories include .git and the server's own data directory.
        if (is_dir || parts.peek().is_some())
            && (name.starts_with('.')
                || matches!(&*name, "node_modules" | "vendor" | "__pycache__"))
        {
            return true;
        }
    }
    is_secret_file(&to_slash(relative))
}

/// Whether a change to this file can change which files are indexed or how
/// their imports resolve.
fn decides_the_index(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    matches!(
        name,
        ".gitignore" | "go.mod" | "Cargo.toml" | "package.json" | "pnpm-workspace.yaml"
    ) || name.ends_with(".csproj")
        || name.ends_with(".props")
        || (name.ends_with(".json")
            && (name.starts_with("tsconfig") || name.starts_with("jsconfig")))
}

fn is_editor_temp_file(path: &Path) -> bool {
    let slashed = to_slash(path);
    let name = base(&slashed);
    let lower = name.to_lowercase();
    ["~", ".swp", ".swo", ".swn", ".tmp", ".bak"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
        || name.starts_with(".#")
        || name.starts_with('#') && name.ends_with('#')
}

fn is_indexable(path: &Path) -> bool {
    !detect_language(&to_slash(path)).is_empty()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use notify::event::{CreateKind, DataChange, Flag, MetadataKind, RemoveKind};
    use tempfile::TempDir;

    use super::*;
    use crate::storage::MemoryStorage;

    fn project(files: &[(&str, &str)]) -> (TempDir, Arc<Indexer>) {
        let root = tempfile::tempdir().expect("temp dir");
        for (name, content) in files {
            write(root.path(), name, content);
        }
        let indexer = Arc::new(Indexer::new(
            root.path(),
            2,
            Box::new(MemoryStorage::default()),
        ));
        indexer.index("").expect("index");
        (root, indexer)
    }

    fn write(root: &Path, name: &str, content: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, content).expect("write");
    }

    fn indexed(indexer: &Indexer, name: &str) -> bool {
        indexer.get_file_info(name).is_some()
    }

    fn wait_for(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn started(root: &Path, indexer: &Arc<Indexer>) -> FileWatcher {
        let watcher = FileWatcher::new(indexer.clone()).expect("watcher");
        watcher.start(root).expect("start");
        watcher
    }

    #[test]
    fn keeps_the_index_current() {
        let (root, indexer) = project(&[("main.go", "package main\n")]);
        let _watcher = started(root.path(), &indexer);

        write(
            root.path(),
            "pkg/new.go",
            "package pkg\n\nfunc Fresh() {}\n",
        );
        wait_for("a file in a new directory", || {
            indexed(&indexer, "pkg/new.go")
        });

        write(
            root.path(),
            "main.go",
            "package main\n\nfunc Changed() {}\n",
        );
        wait_for("a modification", || {
            indexer
                .get_file_info("main.go")
                .is_some_and(|f| f.content.contains("Changed"))
        });

        fs::remove_file(root.path().join("pkg/new.go")).expect("remove");
        wait_for("a deletion", || !indexed(&indexer, "pkg/new.go"));
    }

    /// Events keep coming, so the tree is never quiet: only the query's call
    /// can apply what is pending.
    #[test]
    fn a_query_need_not_wait_for_the_tree_to_be_quiet() {
        let (root, indexer) = project(&[("main.go", "package main\n")]);
        let _watcher = started(root.path(), &indexer);
        let stop = Arc::new(AtomicBool::new(false));
        let busy = {
            let (stop, root) = (stop.clone(), root.path().to_path_buf());
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    write(&root, "busy.log", "line\n");
                    thread::sleep(DEBOUNCE / 10);
                }
            })
        };
        write(root.path(), "new.go", "package main\n");
        wait_for("the edit", || {
            indexer.catch_up();
            indexed(&indexer, "new.go")
        });
        stop.store(true, Ordering::SeqCst);
        busy.join().expect("busy");
    }

    #[test]
    fn follows_hidden_files_and_directories_with_temporary_names() {
        let (root, indexer) = project(&[("src/a.js", "let a\n")]);
        let _watcher = started(root.path(), &indexer);
        write(root.path(), ".eslintrc.js", "module.exports = {};\n");
        wait_for("a hidden file", || indexed(&indexer, ".eslintrc.js"));
        fs::rename(root.path().join("src"), root.path().join("src.bak")).expect("rename");
        wait_for("a directory named like a backup", || {
            indexed(&indexer, "src.bak/a.js") && !indexed(&indexer, "src/a.js")
        });
        write(root.path(), "src.bak/b.js", "let b\n");
        wait_for("a file in it", || indexed(&indexer, "src.bak/b.js"));
    }

    #[test]
    fn a_change_to_what_imports_resolve_through_is_seen_without_refreshing() {
        let (root, indexer) = project(&[
            ("go.mod", "module example.com/other\n"),
            ("lib/lib.go", "package lib\n"),
            (
                "main.go",
                "package main\n\nimport \"example.com/app/lib\"\n",
            ),
        ]);
        let _watcher = started(root.path(), &indexer);
        indexer.ensure_fresh(None).expect("scan");
        write(root.path(), "go.mod", "module example.com/app\n");
        wait_for("the import to resolve", || {
            indexer.catch_up();
            indexer.ensure_fresh(None).expect("scan");
            !indexer.get_related("main.go", 1, "dependencies").is_empty()
        });
    }

    #[test]
    fn follows_renamed_new_and_removed_directories() {
        let (root, indexer) = project(&[("pkg/sub/a.go", "package sub\n")]);
        let outside = tempfile::tempdir().expect("temp dir");
        write(outside.path(), "in/deep/moved.go", "package deep\n");
        let _watcher = started(root.path(), &indexer);

        fs::rename(root.path().join("pkg"), root.path().join("lib")).expect("rename");
        wait_for("a renamed directory", || {
            indexed(&indexer, "lib/sub/a.go") && !indexed(&indexer, "pkg/sub/a.go")
        });
        write(root.path(), "lib/sub/b.go", "package sub\n");
        wait_for("a file in the renamed directory", || {
            indexed(&indexer, "lib/sub/b.go")
        });

        fs::rename(outside.path().join("in"), root.path().join("in")).expect("move in");
        wait_for("a tree moved in", || indexed(&indexer, "in/deep/moved.go"));

        write(root.path(), "x/y/z/c.go", "package z\n");
        wait_for("nested new directories", || indexed(&indexer, "x/y/z/c.go"));

        fs::rename(root.path().join("in"), outside.path().join("out")).expect("move out");
        wait_for("a tree moved out", || {
            !indexed(&indexer, "in/deep/moved.go")
        });
        fs::remove_dir_all(root.path().join("lib")).expect("remove");
        wait_for("a removed directory", || {
            !indexed(&indexer, "lib/sub/a.go") && !indexed(&indexer, "lib/sub/b.go")
        });
    }

    #[test]
    fn a_directory_name_that_is_reused_keeps_nothing_of_the_old_one() {
        let (root, indexer) = project(&[("pkg/a.py", "def moved():\n    pass\n")]);
        let _watcher = started(root.path(), &indexer);
        let at = |name: &str| root.path().join(name);

        // `mv pkg pkg_old; mkdir pkg`
        fs::rename(at("pkg"), at("pkg_old")).expect("rename");
        fs::create_dir(at("pkg")).expect("mkdir");
        wait_for("the old directory to be emptied", || {
            indexed(&indexer, "pkg_old/a.py") && !indexed(&indexer, "pkg/a.py")
        });
        write(root.path(), "pkg/b.py", "def new():\n    pass\n");
        wait_for("a file in the new directory", || {
            indexed(&indexer, "pkg/b.py")
        });

        // A file takes the directory's name.
        fs::rename(at("pkg"), at("pkg_new")).expect("rename");
        fs::write(at("pkg"), "not a directory\n").expect("write");
        wait_for("the directory that became a file", || {
            indexed(&indexer, "pkg_new/b.py") && !indexed(&indexer, "pkg/b.py")
        });
    }

    /// FSEvents may report only that the name exists again.
    #[test]
    fn a_created_event_alone_drops_what_was_below_the_name() {
        let (root, indexer) = project(&[
            ("pkg/a.py", "x = 1\n"),
            ("pkg/sub/b.py", "x = 2\n"),
            ("pkg/kept.py", "x = 3\n"),
            ("pkg.py", "x = 4\n"),
        ]);
        let watcher = FileWatcher::new(indexer.clone()).expect("watcher");
        fs::remove_file(root.path().join("pkg/a.py")).expect("remove");
        fs::remove_dir_all(root.path().join("pkg/sub")).expect("remove");
        watcher.on_change(
            &Event::new(EventKind::Create(CreateKind::Folder)).add_path(root.path().join("pkg")),
        );
        assert!(!indexed(&indexer, "pkg/a.py"));
        assert!(!indexed(&indexer, "pkg/sub/b.py"));
        assert!(indexed(&indexer, "pkg/kept.py"));
        assert!(indexed(&indexer, "pkg.py"));
    }

    #[test]
    fn a_later_write_keeps_that_a_name_was_created_or_removed() {
        let mut pending = BTreeMap::new();
        let path = PathBuf::from("pkg");
        note(&mut pending, path.clone(), Change::Removed);
        note(&mut pending, path.clone(), Change::Written);
        assert_eq!(pending[&path], Change::Removed);
        note(&mut pending, path.clone(), Change::Created);
        note(&mut pending, path.clone(), Change::Written);
        assert_eq!(pending[&path], Change::Created);
    }

    #[test]
    fn indexes_more_files_than_one_batch_holds() {
        let (root, indexer) = project(&[]);
        let _watcher = started(root.path(), &indexer);
        let count = MAX_PENDING_EVENTS + 200;
        for i in 0..count {
            write(root.path(), &format!("many/f{i}.go"), "package many\n");
        }
        wait_for("all files", || indexer.node_count() == count);
    }

    #[test]
    fn ignore_rules_are_relative_to_root() {
        let root = Path::new("/home/build/app");
        assert!(!should_ignore(
            root,
            Path::new("/home/build/app/src/main.go"),
            false
        ));
        assert!(!should_ignore(root, root, true));
        let root = Path::new("/repo");
        // The scanner indexes hidden files, so the watcher follows them.
        for followed in [".eslintrc.js", "src/.hidden.go"] {
            assert!(
                !should_ignore(root, &root.join(followed), false),
                "{followed}"
            );
        }
        assert!(should_ignore(root, &root.join(".github"), true));
        for ignored in [
            ".git/HEAD",
            ".repoquiver/index/x",
            ".ai-codebase-brain/index/x",
            ".ai-coder-context/index/x",
            "node_modules/a/b.js",
            "a/vendor/b.go",
            "__pycache__/x.py",
            "config/secrets.json",
        ] {
            assert!(should_ignore(root, &root.join(ignored), false), "{ignored}");
        }
        assert!(should_ignore(root, Path::new("/elsewhere/file.go"), false));
        assert!(should_ignore(
            root,
            Path::new("/repo/../elsewhere.go"),
            false
        ));
    }

    #[test]
    fn recognizes_editor_temp_and_indexable_files() {
        for name in ["a.go~", "a.SWP", "a.tmp", "a.bak", ".#a.go", "#a.go#"] {
            assert!(is_editor_temp_file(Path::new(name)), "{name}");
        }
        assert!(!is_editor_temp_file(Path::new("#a.go")));
        assert!(is_indexable(Path::new("x/A.GO")));
        assert!(is_indexable(Path::new("q.graphql")));
        assert!(!is_indexable(Path::new("x/readme.md")));
        assert!(!is_indexable(Path::new("x.go/file")));
    }

    #[test]
    fn maps_events_to_changes() {
        let change = |kind| {
            change_of(&Event::new(kind).add_path(PathBuf::from("/nowhere/a.go"))).map(|(_, c)| c)
        };
        assert_eq!(
            change(EventKind::Create(CreateKind::File)),
            Some(Change::Created)
        );
        assert_eq!(
            change(EventKind::Modify(ModifyKind::Data(DataChange::Any))),
            Some(Change::Written)
        );
        assert_eq!(
            change(EventKind::Remove(RemoveKind::Folder)),
            Some(Change::Removed)
        );
        for (mode, want) in [
            (RenameMode::From, Some(Change::Removed)),
            (RenameMode::To, Some(Change::Created)),
            (RenameMode::Both, None),
            (RenameMode::Any, Some(Change::Removed)),
        ] {
            assert_eq!(change(EventKind::Modify(ModifyKind::Name(mode))), want);
        }
        assert_eq!(
            change(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any))),
            None
        );
        assert_eq!(
            change(EventKind::Access(notify::event::AccessKind::Any)),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn does_not_index_symlinks() {
        use std::os::unix::fs::symlink;

        let outside = tempfile::tempdir().expect("temp dir");
        write(outside.path(), "outside.go", "package outside\n");
        let outside = outside.path().join("outside.go");
        let (root, indexer) = project(&[
            ("swap.go", "package main\n"),
            (".env", "TOKEN=x\n"),
            ("normal.go", "package main\n"),
        ]);
        let watcher = FileWatcher::new(indexer.clone()).expect("watcher");
        let created = |path: &Path| {
            watcher.on_change(
                &Event::new(EventKind::Create(CreateKind::File)).add_path(path.to_path_buf()),
            );
        };

        for (name, target) in [
            ("env.go", root.path().join(".env")),
            ("out.go", outside.clone()),
        ] {
            let link = root.path().join(name);
            symlink(target, &link).expect("symlink");
            created(&link);
            assert!(!indexed(&indexer, name), "{name} must not be indexed");
        }

        // An indexed file replaced by a link leaves the index.
        let swapped = root.path().join("swap.go");
        assert!(indexed(&indexer, "swap.go"));
        fs::remove_file(&swapped).expect("remove");
        symlink(&outside, &swapped).expect("symlink");
        created(&swapped);
        assert!(!indexed(&indexer, "swap.go"));
        assert!(indexed(&indexer, "normal.go"));
    }

    #[cfg(unix)]
    #[test]
    fn does_not_watch_through_directory_links() {
        let outside = tempfile::tempdir().expect("temp dir");
        let (root, indexer) = project(&[]);
        std::os::unix::fs::symlink(outside.path(), root.path().join("link")).expect("symlink");
        let _watcher = started(root.path(), &indexer);
        write(outside.path(), "secret.go", "package secret\n");
        write(root.path(), "sentinel.go", "package main\n");
        wait_for("the sentinel", || indexed(&indexer, "sentinel.go"));
        assert_eq!(indexer.node_count(), 1);
    }

    #[test]
    fn skips_ignored_and_temporary_files() {
        let (root, indexer) = project(&[]);
        let _watcher = started(root.path(), &indexer);
        write(root.path(), "node_modules/a.js", "let a\n");
        write(root.path(), ".hidden/b.go", "package b\n");
        write(root.path(), "c.go~", "package c\n");
        write(root.path(), "sentinel.go", "package main\n");
        wait_for("the sentinel", || indexed(&indexer, "sentinel.go"));
        assert_eq!(indexer.node_count(), 1);
    }

    #[test]
    fn rescans_after_lost_events() {
        let (root, indexer) = project(&[]);
        write(root.path(), "missed.go", "package main\n");
        let mut event_loop = EventLoop {
            indexer: indexer.clone(),
            root: root.path().to_path_buf(),
            resolved: None,
            watcher: RecommendedWatcher::new(|_| {}, Config::default()).expect("watcher"),
            pending: BTreeMap::new(),
            recovering: Arc::default(),
            progress: Arc::default(),
        };
        let overflow = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert!(!event_loop.accept(Ok(overflow)));
        wait_for("the rescan", || indexed(&indexer, "missed.go"));

        write(root.path(), "failed.go", "package main\n");
        assert!(!event_loop.accept(Err(notify::Error::generic("read failed"))));
        wait_for("the second rescan", || indexed(&indexer, "failed.go"));
    }

    /// The event for a removed file can be looked at after a directory has
    /// taken its name, which for a hidden name is a directory to ignore.
    #[test]
    fn a_hidden_file_replaced_by_a_directory_leaves_the_index() {
        let (root, indexer) = project(&[(".eslintrc.js", "module.exports = {};\n")]);
        let path = root.path().join(".eslintrc.js");
        fs::remove_file(&path).expect("remove");
        fs::create_dir(&path).expect("mkdir");
        let mut event_loop = EventLoop {
            indexer: indexer.clone(),
            root: root.path().to_path_buf(),
            resolved: None,
            watcher: RecommendedWatcher::new(|_| {}, Config::default()).expect("watcher"),
            pending: BTreeMap::new(),
            recovering: Arc::default(),
            progress: Arc::default(),
        };
        let removed = Event::new(EventKind::Remove(RemoveKind::File)).add_path(path.clone());
        assert!(event_loop.accept(Ok(removed)));
        event_loop.flush();
        assert!(!indexed(&indexer, ".eslintrc.js"));

        // Other hidden directories stay ignored.
        let other = root.path().join(".cache");
        fs::create_dir(&other).expect("mkdir");
        let created = Event::new(EventKind::Create(CreateKind::Folder)).add_path(other);
        assert!(!event_loop.accept(Ok(created)));
    }

    #[test]
    fn starts_once_and_closes_for_good() {
        let (root, indexer) = project(&[]);
        let watcher = started(root.path(), &indexer);
        watcher.start(root.path()).expect("second start");
        watcher.close().expect("close");
        watcher.close().expect("second close");
        let error = watcher.start(root.path()).expect_err("closed");
        assert_eq!(error.to_string(), "file already closed");

        // Changes after closing are left to the next query.
        write(root.path(), "late.go", "package main\n");
        thread::sleep(DEBOUNCE * 2);
        assert!(!indexed(&indexer, "late.go"));
    }

    #[test]
    fn a_missing_root_is_an_error_and_can_be_retried() {
        let (root, indexer) = project(&[]);
        let watcher = FileWatcher::new(indexer).expect("watcher");
        assert!(watcher.start(root.path().join("missing")).is_err());
        watcher.start(root.path()).expect("start");
    }

    /// A watcher that runs out of watches, like inotify at its limit.
    struct Limited {
        remaining: usize,
    }

    impl Watcher for Limited {
        fn new<F: notify::EventHandler>(_: F, _: Config) -> notify::Result<Self> {
            Ok(Self { remaining: 0 })
        }

        fn watch(&mut self, _: &Path, _: RecursiveMode) -> notify::Result<()> {
            self.remaining = self
                .remaining
                .checked_sub(1)
                .ok_or_else(|| notify::Error::new(notify::ErrorKind::MaxFilesWatch))?;
            Ok(())
        }

        fn unwatch(&mut self, _: &Path) -> notify::Result<()> {
            Ok(())
        }

        fn kind() -> notify::WatcherKind {
            notify::WatcherKind::NullWatcher
        }
    }

    #[test]
    fn a_watch_limit_skips_directories_but_fails_only_for_the_root() {
        let (root, _) = project(&[("a/x.go", "package a\n"), ("b/y.go", "package b\n")]);
        let mut limited = Limited { remaining: 2 };
        assert!(!add_tree(&mut limited, root.path(), root.path()).expect("partly watched"));
        let mut enough = Limited { remaining: 3 };
        assert!(add_tree(&mut enough, root.path(), root.path()).expect("watched"));
        let mut exhausted = Limited { remaining: 0 };
        assert!(add_tree(&mut exhausted, root.path(), root.path()).is_err());
    }
}
