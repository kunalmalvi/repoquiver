//! Maintains the in-memory code graph for one project and keeps it in sync with
//! the files on disk.
//!
//! Scans are incremental: a file whose size and modification time match the
//! previous scan is reused without being read, and a file whose content hash is
//! unchanged is not re-parsed. That makes a rescan of an unchanged project cost
//! little more than a directory listing, so queries can refresh the index on
//! demand instead of trusting a stale snapshot.

mod audit;
mod budget;
mod changes;
mod discover;
mod gitignore;
mod precise;
mod repomap;
mod resolver;
mod scan;
mod search;
mod symbols;
#[cfg(test)]
mod tests;

pub use budget::Budgets;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local};
use crossbeam_channel::{bounded, RecvTimeoutError, Sender};
use rayon::prelude::*;

use crate::config::Config;
use crate::graph::Graph;
use crate::lsp::ReferenceProvider;
use crate::model::FileSnapshot;
use crate::storage::{self, Storage};
use crate::util;
use crate::{log_info, log_warn};

pub(crate) use changes::family as language_family;
pub use changes::{parse_version, BrokenImport, RemovedSymbol};
pub use discover::is_secret_file;
pub(crate) use discover::never_read;
pub(crate) use gitignore::IgnoreTree;
pub use repomap::{RepoMapEntry, RepoMapOptions, RepoMapResult};
pub use resolver::{dependency_note, dependents_unknown, language_resolved};
pub(crate) use scan::is_binary;

/// Fast stat-only check for whether `root` sits inside a git repository.
pub(crate) fn has_git_dir(root: &Path) -> bool {
    search::history::git_dir(root).is_some()
}
pub use search::{
    limit_query, LineMatch, SearchOptions, SearchResult, WeightedTerm, MAX_DISTINCT_QUERY_WORDS,
    MAX_QUERY_WORDS,
};
pub use symbols::{
    enclosing_symbol, extract_symbol_body, innermost_names, symbols_touching_lines, CallSite,
    CalleeSite, ImpactDirection, ImpactOptions, ImpactReport, ReferenceHit, ReferenceOptions,
    ReferenceResult, SymbolMatch, SymbolSearchOptions, MAX_SYMBOL_QUERY_BYTES,
};

/// Bounds the names listed for a file that passes on other modules' exports.
const MAX_PASSED_ON_EXPORTS: usize = 500;
/// Bounds how often background changes are written to disk.
const PERSIST_INTERVAL: Duration = Duration::from_secs(10);
/// Parsing may recurse over deeply nested syntax.
const SCAN_STACK_SIZE: usize = 16 << 20;

/// What a scan changed.
#[derive(Clone, Debug, Default)]
pub struct IndexResult {
    pub files: usize,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Files that a budget left out.
    pub left_out: usize,
    pub duration: Duration,
}

impl IndexResult {
    /// Whether the scan added, updated, or removed any file.
    pub fn changed(&self) -> bool {
        self.added + self.updated + self.removed > 0
    }
}

/// The current state of the index.
#[derive(Clone, Debug)]
pub struct Status {
    pub root: PathBuf,
    pub files: usize,
    pub scanned: bool,
    /// When the last full scan started; `None` before the first one.
    pub last_scan: Option<DateTime<Local>>,
    pub persistent: bool,
    /// Why persistence is unavailable or the last save failed, or empty.
    pub persist_reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelatedResult {
    pub file_path: String,
    /// "dependency" (imported by the file) or "dependent" (imports the file).
    pub kind: &'static str,
    pub distance: usize,
}

#[derive(Clone, Debug, Default)]
pub struct IndexStats {
    pub files: usize,
    pub total_symbols: usize,
    pub total_bytes: u64,
    pub total_tokens: usize,
    /// File counts by display name.
    pub languages: BTreeMap<String, usize>,
    /// Estimated tokens by the same names.
    pub language_tokens: BTreeMap<String, usize>,
    pub largest: Vec<FileTokens>,
}

/// Serialized with the field names the audit resource has always used.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct FileTokens {
    #[serde(rename = "Path")]
    pub path: String,
    #[serde(rename = "Tokens")]
    pub tokens: usize,
}

/// One immutable view of the indexed files, in path order.
pub(crate) struct Snapshot {
    /// Changes whenever the files do, for invalidating derived caches.
    pub generation: u64,
    pub files: Vec<Arc<FileSnapshot>>,
}

/// A value computed from a [`Snapshot`] and reused until the index changes.
pub(crate) struct Derived<T>(Mutex<Option<(u64, Arc<T>)>>);

impl<T> Default for Derived<T> {
    fn default() -> Self {
        Derived(Mutex::new(None))
    }
}

impl<T> Derived<T> {
    /// The cached value for `generation`, building it first when needed.
    pub(crate) fn get_or_build(&self, generation: u64, build: impl FnOnce() -> T) -> Arc<T> {
        self.get_or_update(generation, |_| build())
    }

    /// As [`Derived::get_or_build`], handing `build` the value of an earlier
    /// generation so that it can keep what has not changed. Runs `build` outside
    /// the mutex so parallel work inside it cannot deadlock or block readers.
    pub(crate) fn get_or_update(
        &self,
        generation: u64,
        build: impl FnOnce(Option<&T>) -> T,
    ) -> Arc<T> {
        let previous = {
            let cached = lock(&self.0);
            match cached.as_ref() {
                Some((built_for, value)) if *built_for == generation => return value.clone(),
                Some((_, value)) => Some(value.clone()),
                None => None,
            }
        };
        let value = Arc::new(build(previous.as_deref()));
        let mut cached = lock(&self.0);
        match cached.as_ref() {
            Some((built_for, existing)) if *built_for == generation => existing.clone(),
            _ => {
                *cached = Some((generation, value.clone()));
                value
            }
        }
    }
}

/// Locks a mutex, ignoring poisoning: the guarded data stays consistent.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Current {
    graph: Graph,
    snapshot: Arc<Snapshot>,
}

/// The graph and its persistence, shared with the background flush thread.
struct Store {
    /// Serializes scans and incremental graph updates.
    index_lock: Mutex<()>,
    /// Serializes on-disk saves without blocking concurrent scans or watcher updates.
    persist_lock: Mutex<()>,
    current: RwLock<Current>,
    /// `None` once closed.
    storage: Mutex<Option<Box<dyn Storage>>>,
    persistent: bool,
    /// Latest snapshot generation with unsaved changes (0 when none).
    dirty_gen: AtomicU64,
    /// Latest snapshot generation saved to disk.
    saved_gen: AtomicU64,
    closed: AtomicBool,
    /// Why the last save failed, until one succeeds.
    save_error: Mutex<Option<String>>,
}

impl Store {
    fn current(&self) -> RwLockReadGuard<'_, Current> {
        self.current.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        self.current().snapshot.clone()
    }

    /// Swaps in a new graph. The caller holds `index_lock`.
    fn replace(&self, graph: Graph) {
        let generation = self.replace_unsaved(graph);
        self.dirty_gen.store(generation, Ordering::SeqCst);
    }

    /// As [`Store::replace`], for a graph that says nothing the saved one does
    /// not: it is written with the next change. Returns the new generation.
    fn replace_unsaved(&self, graph: Graph) -> u64 {
        let files = graph.files();
        let mut current = self.current.write().unwrap_or_else(PoisonError::into_inner);
        let generation = current.snapshot.generation + 1;
        current.graph = graph;
        current.snapshot = Arc::new(Snapshot { generation, files });
        generation
    }

    /// Writes pending changes without holding `index_lock`.
    fn persist(&self) -> Result<()> {
        let _guard = lock(&self.persist_lock);
        let dirty = self.dirty_gen.load(Ordering::SeqCst);
        if dirty == 0 || dirty <= self.saved_gen.load(Ordering::SeqCst) {
            return Ok(());
        }
        let snapshot = self.snapshot();
        if self.persistent {
            if let Some(storage) = lock(&self.storage).as_ref() {
                if let Err(error) = storage.save(&snapshot.files) {
                    *lock(&self.save_error) = Some(format!("{error:#}"));
                    return Err(error);
                }
                *lock(&self.save_error) = None;
                release_free_memory();
            }
        }
        self.saved_gen.store(snapshot.generation, Ordering::SeqCst);
        Ok(())
    }
}

fn dependents(files: &[Arc<FileSnapshot>]) -> HashMap<String, Vec<usize>> {
    let mut found: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, file) in files.iter().enumerate() {
        for dependency in &file.resolved_imports {
            found.entry(dependency.clone()).or_default().push(at);
        }
    }
    found
}

/// Hands the memory that indexing, saving or loading has freed back to the
/// system. The allocator does that when it is next used, which an idle server
/// may not be for hours.
fn release_free_memory() {
    // SAFETY: may be called from any thread at any time.
    unsafe { libmimalloc_sys::mi_collect(true) }
}

#[derive(Default)]
struct ScanState {
    scanned: bool,
    /// The start of the last full scan, for freshness and for display.
    last: Option<(Instant, DateTime<Local>)>,
    /// The invalidations the last full scan started after.
    invalidations: u64,
    /// Git's own files that decide what it lists, stamped before the last full
    /// scan, and a hash of what that scan listed.
    git: util::Reads,
    listing: u64,
}

/// Files outside the index that imports were resolved through, as they were.
#[derive(Default)]
struct LinkInputs {
    /// Those resolution asked for. `None` until it has run in this process.
    reads: Option<util::Reads>,
    /// The settings files the last full scan listed.
    listed: Vec<(String, Option<util::Stamp>)>,
}

/// Brings the index up to date with changes that have been reported but not yet
/// applied.
type CatchUp = Arc<dyn Fn() + Send + Sync>;

type Flusher = (Sender<()>, JoinHandle<()>);

/// The index of one project. All methods may be called from any thread.
pub struct Indexer {
    root: PathBuf,
    pool: Option<rayon::ThreadPool>,
    store: Arc<Store>,
    scan_state: Mutex<ScanState>,
    persist_reason: String,
    /// Another process holds the on-disk index and keeps it current.
    held_elsewhere: bool,
    budgets: Budgets,
    /// What the last scan of the whole project left out.
    gaps: Mutex<budget::Gaps>,
    /// Files whose degraded parse was already repeated.
    retried: Mutex<HashSet<String>>,
    facts: Mutex<resolver::FactsCache>,
    /// A watcher was wanted and does not see all of the project.
    partly_watched: AtomicBool,
    inputs: Mutex<LinkInputs>,
    /// How often the index was said to have missed changes.
    invalidations: AtomicU64,
    /// Set while a file watcher feeds this index.
    catch_up: Mutex<Option<CatchUp>>,
    rank_cache: Derived<Vec<repomap::Ranked>>,
    /// For each imported path, the positions of the files that import it.
    dependents_cache: Derived<HashMap<String, Vec<usize>>>,
    search_cache: Derived<search::SearchCache>,
    history_cache: Derived<search::history::History>,
    cycle_cache: Mutex<Option<audit::CycleCache>>,
    type_index: Derived<symbols::types::TypeIndex>,
    type_cache: Derived<symbols::types::TypeCache>,
    pub(crate) precise: RwLock<Option<Arc<dyn ReferenceProvider>>>,
    flusher: Mutex<Option<Flusher>>,
}

impl Indexer {
    /// An indexer for `config.project_path` backed by the on-disk index. If
    /// that cannot be opened (for example because another server process holds
    /// its lock, or no signing key can be stored), it keeps the index in memory
    /// and [`Status`] says why.
    pub fn new_indexer(config: &Config) -> Result<Indexer> {
        let root = crate::config::absolute(&config.project_path)
            .context("failed to resolve project path")?;
        let (storage, reason) = storage::open(&root, config.history_dir.as_deref());
        if let Some(reason) = &reason {
            log_warn!("persistent index unavailable, using memory for this session: {reason}");
        }
        let mut indexer = Indexer::new(&root, config.workers, storage);
        indexer.persist_reason = reason.unwrap_or_default();
        indexer.budgets = config.budgets;
        Ok(indexer)
    }

    /// As [`Indexer::new_indexer`], for a short-lived command. When another
    /// process (normally the server) holds the on-disk index, what it last
    /// saved is loaded and [`Indexer::held_elsewhere`] says so: the command
    /// need not scan a project that the holder already watches.
    pub fn new_beside_server(config: &Config) -> Result<Indexer> {
        let root = crate::config::absolute(&config.project_path)
            .context("failed to resolve project path")?;
        let (storage, reason, held) = storage::open_beside(&root, config.history_dir.as_deref());
        if let Some(reason) = reason.as_ref().filter(|_| !held) {
            log_warn!("persistent index unavailable, using memory for this session: {reason}");
        }
        let mut indexer = Indexer::new(&root, config.workers, storage);
        indexer.persist_reason = reason.unwrap_or_default();
        indexer.held_elsewhere = held;
        indexer.budgets = config.budgets;
        Ok(indexer)
    }

    /// Limits what later scans index.
    pub fn set_budgets(&mut self, budgets: Budgets) {
        self.budgets = budgets;
    }

    /// Whether another process holds the on-disk index of this project.
    pub fn held_elsewhere(&self) -> bool {
        self.held_elsewhere
    }

    /// Runs `work` inside the bounded index thread pool when available so
    /// queries do not spin up a separate global Rayon pool and duplicate
    /// allocator heaps. When already on a Rayon worker thread, runs inline to
    /// avoid cross-pool work-stealing recursion.
    pub(crate) fn in_pool<R: Send>(&self, work: impl FnOnce() -> R + Send) -> R {
        if rayon::current_thread_index().is_some() {
            return work();
        }
        match &self.pool {
            Some(pool) => pool.install(work),
            None => work(),
        }
    }

    /// Returns freed allocator memory to the OS from both the calling thread
    /// and every thread in the bounded worker pool.
    pub(super) fn release_pool_memory(&self) {
        release_free_memory();
        if rayon::current_thread_index().is_none() {
            if let Some(pool) = &self.pool {
                pool.broadcast(|_| release_free_memory());
            }
        }
    }

    /// An indexer for `root` with explicit storage.
    pub fn new(root: &Path, workers: usize, storage: Box<dyn Storage>) -> Indexer {
        // Components drop "." and trailing separators.
        let root: PathBuf = crate::config::absolute(root).unwrap_or_else(|_| {
            root.components()
                .filter(|c| *c != Component::CurDir)
                .collect()
        });
        let workers = if workers == 0 {
            crate::config::default_workers()
        } else {
            workers
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .stack_size(SCAN_STACK_SIZE)
            .thread_name(|n| format!("index-{n}"))
            .build()
            .ok();

        let mut graph = Graph::new();
        match storage.load() {
            Err(error) => log_warn!("ignoring unreadable persisted index: {error}"),
            Ok(files) if !files.is_empty() => {
                graph = Graph::from_files(files);
                log_info!("loaded {} files from the persisted index", graph.len());
                release_free_memory();
            }
            Ok(_) => {}
        }

        let persistent = storage.persistent();
        let files = graph.files();
        storage.loaded(&files);
        let store = Arc::new(Store {
            index_lock: Mutex::new(()),
            persist_lock: Mutex::new(()),
            current: RwLock::new(Current {
                graph,
                snapshot: Arc::new(Snapshot {
                    generation: 0,
                    files,
                }),
            }),
            storage: Mutex::new(Some(storage)),
            persistent,
            dirty_gen: AtomicU64::new(0),
            saved_gen: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            save_error: Mutex::default(),
        });
        let flusher = persistent.then(|| spawn_flusher(store.clone())).flatten();
        Indexer {
            root,
            pool,
            store,
            scan_state: Mutex::default(),
            persist_reason: String::new(),
            held_elsewhere: false,
            budgets: Budgets::default(),
            gaps: Mutex::default(),
            retried: Mutex::default(),
            facts: Mutex::default(),
            partly_watched: AtomicBool::new(false),
            inputs: Mutex::default(),
            invalidations: AtomicU64::new(0),
            catch_up: Mutex::default(),
            rank_cache: Derived::default(),
            dependents_cache: Derived::default(),
            search_cache: Derived::default(),
            history_cache: Derived::default(),
            cycle_cache: Mutex::default(),
            type_index: Derived::default(),
            type_cache: Derived::default(),
            precise: RwLock::new(None),
            flusher: Mutex::new(flusher),
        }
    }

    /// Makes reference search type-aware where the provider can answer. Call it
    /// before serving queries.
    pub fn set_reference_provider(&self, provider: Arc<dyn ReferenceProvider>) {
        *self.precise.write().unwrap_or_else(PoisonError::into_inner) = Some(provider);
    }

    /// Has the next query scan the project, whatever the refresh interval:
    /// changes may have been missed.
    pub(crate) fn invalidate(&self) {
        self.invalidations.fetch_add(1, Ordering::SeqCst);
    }

    /// Records that a watcher does not see all of the project, so that queries
    /// go on rescanning even with the refresh interval off.
    pub(crate) fn watch_incomplete(&self) {
        self.partly_watched.store(true, Ordering::SeqCst);
    }

    /// Sets how [`Indexer::catch_up`] applies the changes a watcher holds.
    pub(crate) fn set_catch_up(&self, catch_up: Option<Arc<dyn Fn() + Send + Sync>>) {
        *lock(&self.catch_up) = catch_up;
    }

    /// Applies the changes a file watcher has seen but is still collecting, so
    /// that a query made right after an edit sees it. Does nothing without one.
    /// Must not be called while holding the index lock.
    pub(crate) fn catch_up(&self) {
        let catch_up = lock(&self.catch_up).clone();
        if let Some(catch_up) = catch_up {
            catch_up();
        }
    }

    /// Whether resolving imports last asked for the file at `path`.
    pub(crate) fn resolves_through(&self, path: &Path) -> bool {
        let inputs = lock(&self.inputs);
        inputs.reads.iter().flatten().any(|(read, _)| read == path)
    }

    /// Saves pending changes and releases the on-disk index. Later calls do
    /// nothing.
    pub fn close(&self) -> Result<()> {
        if let Some((stop, thread)) = lock(&self.flusher).take() {
            drop(stop);
            let _ = thread.join();
        }
        let _guard = lock(&self.store.index_lock);
        if self.store.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let saved = self.store.persist();
        self.store.closed.store(true, Ordering::SeqCst);
        lock(&self.store.storage).take();
        saved
    }

    fn ensure_open(&self) -> Result<()> {
        if self.store.closed.load(Ordering::SeqCst) {
            bail!("indexer is closed");
        }
        Ok(())
    }

    /// The absolute project root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Index size, freshness, and persistence.
    pub fn status(&self) -> Status {
        let (scanned, last_scan) = {
            let state = lock(&self.scan_state);
            (state.scanned, state.last.map(|(_, at)| at))
        };
        let save_error = lock(&self.store.save_error).clone();
        Status {
            root: self.root.clone(),
            files: self.node_count(),
            scanned,
            last_scan,
            persistent: self.store.persistent && save_error.is_none(),
            persist_reason: save_error.unwrap_or_else(|| self.persist_reason.clone()),
        }
    }

    /// The files whose parser ran out of time, in path order: they can be
    /// searched, but symbols and imports may be missing.
    pub fn partly_parsed(&self) -> Vec<String> {
        let snapshot = self.snapshot();
        let partly = snapshot.files.iter().filter(|f| f.degraded);
        partly.map(|f| f.path.clone()).collect()
    }

    /// Writes pending changes to disk now rather than at the next flush. Once
    /// closed there is nothing left to write.
    pub fn save(&self) -> Result<()> {
        if self.store.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.store.persist()
    }

    /// What the last scan did not index, in words, or `None` when it indexed
    /// everything.
    pub fn left_out(&self) -> Option<String> {
        lock(&self.gaps).summary()
    }

    /// A note for replies that are answered from the index, when it does not
    /// hold everything: what is missing cannot show up in them.
    pub(crate) fn incomplete_note(&self) -> Option<String> {
        let left_out = self.left_out();
        let partly = self.partly_parsed();
        if left_out.is_none() && partly.is_empty() {
            return None;
        }
        let mut gaps = Vec::new();
        gaps.extend(left_out);
        if !partly.is_empty() {
            let shown = partly[..partly.len().min(5)].join(", ");
            let (count, files) = (partly.len(), budget::plural(partly.len()));
            gaps.push(format!(
                "{count} {files} only partly parsed (such as {shown})"
            ));
        }
        Some(format!(
            "Note: the index is incomplete: {}. Symbols and usages there may be missing above, \
             so this does not show that something is unused. Read those files before relying on that.",
            gaps.join("; ")
        ))
    }

    /// The number of indexed files.
    pub fn node_count(&self) -> usize {
        self.store.current().graph.len()
    }

    /// The indexed files as of now. Holding it never blocks updates.
    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.store.snapshot()
    }

    /// Converts an absolute or project-relative path to the slash-separated
    /// project-relative form used by the index ("." is the root).
    pub fn resolve_path(&self, file_path: &str) -> Result<String> {
        let file_path = file_path.trim();
        if file_path.is_empty() {
            bail!("file path is required");
        }
        let candidate = crate::config::absolute(&self.root.join(file_path))?;
        match candidate.strip_prefix(&self.root) {
            Ok(rel) if rel.as_os_str().is_empty() => Ok(".".to_string()),
            Ok(rel) => Ok(crate::util::to_slash(rel)),
            Err(_) => bail!("path is outside the project: {file_path}"),
        }
    }

    /// The directory prefix a query scope selects: "" for the whole project,
    /// `None` when the scope lies outside it.
    pub(crate) fn resolve_scope(&self, scope: &str) -> Option<String> {
        if scope.trim().is_empty() {
            return Some(String::new());
        }
        let rel = self.resolve_path(scope).ok()?;
        Some(if rel == "." { String::new() } else { rel })
    }

    /// The indexed data for a file.
    pub fn get_file_info(&self, file_path: &str) -> Option<Arc<FileSnapshot>> {
        let rel = self.resolve_path(file_path).ok()?;
        self.store.current().graph.get(&rel)
    }

    /// Up to `limit` indexed files in path order; 0 means all of them.
    pub fn files(&self, limit: usize) -> Vec<Arc<FileSnapshot>> {
        let snapshot = self.snapshot();
        let count = match limit {
            0 => snapshot.files.len(),
            limit => limit.min(snapshot.files.len()),
        };
        snapshot.files[..count].to_vec()
    }

    /// Walks resolved imports breadth-first. `direction` is "dependencies"
    /// (files this file imports), "dependents" (files that import this file),
    /// or anything else for both.
    pub fn get_related(
        &self,
        file_path: &str,
        depth: usize,
        direction: &str,
    ) -> Vec<RelatedResult> {
        let mut results = Vec::new();
        let Ok(rel) = self.resolve_path(file_path) else {
            return results;
        };
        let snapshot = self.snapshot();
        // The files are in path order.
        let find = |path: &str| {
            let found = snapshot
                .files
                .binary_search_by(|f| f.path.as_str().cmp(path));
            found.ok().map(|at| &snapshot.files[at])
        };
        let Some(start) = find(&rel).map(|f| f.path.as_str()) else {
            return results;
        };
        // Dependencies on files that are no longer indexed are not followed.

        if direction != "dependents" {
            walk("dependency", start, depth, &mut results, |current| {
                find(current).map_or_else(Vec::new, |f| {
                    let resolved = f.resolved_imports.iter().map(String::as_str);
                    resolved.filter(|d| find(d).is_some()).collect()
                })
            });
        }
        if direction != "dependencies" {
            // Built once for all the files asked about until the index changes.
            let dependents = self.dependents_map(&snapshot);
            walk("dependent", start, depth, &mut results, |current| {
                dependents.get(current).map_or_else(Vec::new, |importers| {
                    importers
                        .iter()
                        .map(|&at| snapshot.files[at].path.as_str())
                        .collect()
                })
            });
        }
        results
    }

    pub(crate) fn dependents_map(&self, snapshot: &Snapshot) -> Arc<HashMap<String, Vec<usize>>> {
        self.dependents_cache
            .get_or_build(snapshot.generation, || dependents(&snapshot.files))
    }

    pub(super) fn type_cache_for(&self, snapshot: &Snapshot) -> Arc<symbols::types::TypeCache> {
        self.type_cache.get_or_build(snapshot.generation, || {
            symbols::types::TypeCache::new(snapshot.files.len())
        })
    }

    /// Renders imports, exports, dependencies, dependents, and symbols for one
    /// file.
    pub fn get_file_context(&self, file_path: &str, context_type: &str) -> String {
        let Some(file) = self.get_file_info(file_path) else {
            return format!("File not found in index: {file_path}");
        };
        let mut out = format!(
            "File: {}\nLanguage: {}\nLines: {} | Size: {} bytes | ~{} tokens\n",
            file.path,
            language_name(&file.language),
            line_count(&file.content),
            file.size,
            estimate_tokens(&file.content)
        );
        if file.degraded {
            out.push_str("Only partly parsed: the parser ran out of time, so symbols and imports may be missing.\n");
        }
        let mut section = |title: &str, items: &[String]| {
            if items.is_empty() {
                return;
            }
            out.push_str(&format!("\n{title}:\n"));
            for item in items {
                out.push_str(&format!("  - {item}\n"));
            }
        };
        let wants = |kind: &str| context_type == "all" || context_type == kind;
        if wants("imports") {
            section("Imports", &file.imports);
        }
        if wants("exports") {
            section("Exports", &self.exports_of(&file));
        }
        if wants("dependencies") {
            let depends = util::group_paths(file.resolved_imports.iter().map(String::as_str));
            section("Depends on (local files)", &depends);
            let dependents = self.get_related(&file.path, 1, "dependents");
            let used_by = util::group_paths(dependents.iter().map(|r| r.file_path.as_str()));
            section("Used by", &used_by);
        }
        if context_type == "all" && !file.symbols.is_empty() {
            out.push_str("\nSymbols:\n");
            let mut previous_doc = "";
            for symbol in &file.symbols {
                let location = &symbol.location;
                let lines = if location.end_line > location.line {
                    format!("L{}-{}", location.line, location.end_line)
                } else {
                    format!("L{}", location.line)
                };
                if symbol.signature.is_empty() {
                    let label = symbol.qualified_name();
                    out.push_str(&format!("  - {} {label} ({lines})\n", symbol.kind));
                } else if states_kind(&symbol.signature, &symbol.kind) {
                    out.push_str(&format!("  - {} ({lines})\n", symbol.signature));
                } else {
                    let signature = &symbol.signature;
                    out.push_str(&format!("  - [{}] {signature} ({lines})\n", symbol.kind));
                }
                // One comment often heads a group of definitions.
                if !symbol.doc.is_empty() && symbol.doc != previous_doc {
                    out.push_str(&format!("      {}\n", symbol.doc));
                }
                previous_doc = &symbol.doc;
            }
        }
        out
    }

    /// The names a file exports, with those it passes on wholesale, as by
    /// `export * from './x'`. A module that was not found is listed as such.
    fn exports_of(&self, file: &Arc<FileSnapshot>) -> Vec<String> {
        if file.star_exports.is_empty() {
            return file.exports.clone();
        }
        let current = self.store.current();
        let mut names = Vec::new();
        let mut listed = HashSet::new();
        let mut visited = HashSet::from([file.path.clone()]);
        let mut pending = VecDeque::from([file.clone()]);
        while let Some(module) = pending.pop_front() {
            // `export *` leaves a default export behind.
            let own = module.path == file.path;
            let exports = module.exports.iter().filter(|n| own || *n != "default");
            let mut found: Vec<String> = exports.cloned().collect();
            for (spec, source) in module.star_exports.iter().zip(&module.star_sources) {
                if source.is_empty() {
                    found.push(format!("* from {spec}"));
                } else if visited.insert(source.clone()) {
                    pending.extend(current.graph.get(source));
                }
            }
            names.extend(found.into_iter().filter(|n| listed.insert(n.clone())));
        }
        let extra = names.len().saturating_sub(MAX_PASSED_ON_EXPORTS);
        if extra > 0 {
            names.truncate(MAX_PASSED_ON_EXPORTS);
            names.push(format!("... and {extra} more"));
        }
        names
    }

    /// Summarizes the indexed content.
    pub fn stats(&self) -> IndexStats {
        let snapshot = self.snapshot();
        let mut stats = IndexStats {
            files: snapshot.files.len(),
            ..IndexStats::default()
        };
        let counts: Vec<usize> = self.in_pool(|| {
            snapshot
                .files
                .par_iter()
                .map(|file| estimate_tokens(&file.content))
                .collect()
        });
        let mut all = Vec::with_capacity(snapshot.files.len());
        for (file, tokens) in snapshot.files.iter().zip(counts) {
            stats.total_symbols += file.symbols.len();
            stats.total_bytes += u64::try_from(file.size).unwrap_or_default();
            stats.total_tokens += tokens;
            let language = language_name(&file.language).to_string();
            *stats.language_tokens.entry(language.clone()).or_default() += tokens;
            *stats.languages.entry(language).or_default() += 1;
            all.push(FileTokens {
                path: file.path.clone(),
                tokens,
            });
        }
        all.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.path.cmp(&b.path)));
        all.truncate(5);
        stats.largest = all;
        stats
    }
}

/// Whether a signature has the keyword that says what kind of symbol it is, as
/// "def", "class" or "const" do.
fn states_kind(signature: &str, kind: &str) -> bool {
    let keywords: &[&str] = match kind {
        "function" | "method" => &["def", "fn", "func", "function"],
        "constant" => &["const"],
        "class" => &["class"],
        "struct" => &["struct"],
        "interface" => &["interface"],
        "enum" => &["enum"],
        "trait" => &["trait"],
        "type" => &["type"],
        _ => &[],
    };
    signature
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .take(6)
        .any(|word| keywords.contains(&word))
}

/// Appends the files reached from `start`, one distance at a time and in path
/// order. `next` returns only paths of indexed files or nothing.
fn walk<'a>(
    kind: &'static str,
    start: &'a str,
    depth: usize,
    results: &mut Vec<RelatedResult>,
    next: impl Fn(&str) -> Vec<&'a str>,
) {
    let mut visited = HashSet::from([start]);
    let mut level = vec![start];
    let mut distance = 1;
    while distance <= depth && !level.is_empty() {
        let mut found: Vec<&str> = level
            .iter()
            .flat_map(|current| next(current))
            .filter(|c| !visited.contains(c))
            .collect();
        found.sort_unstable();
        found.dedup();
        visited.extend(found.iter().copied());
        for candidate in &found {
            results.push(RelatedResult {
                file_path: (*candidate).to_string(),
                kind,
                distance,
            });
        }
        level = found;
        distance += 1;
    }
}

impl Drop for Indexer {
    fn drop(&mut self) {
        if let Err(error) = self.close() {
            log_warn!("failed to save index: {error}");
        }
    }
}

fn spawn_flusher(store: Arc<Store>) -> Option<Flusher> {
    let (stop, stopped) = bounded::<()>(0);
    let thread = std::thread::Builder::new()
        .name("index-flush".to_string())
        .spawn(move || {
            while stopped.recv_timeout(PERSIST_INTERVAL) == Err(RecvTimeoutError::Timeout) {
                if !store.closed.load(Ordering::SeqCst) {
                    if let Err(error) = store.persist() {
                        log_warn!("failed to save index: {error}");
                    }
                }
            }
        })
        .ok()?;
    Some((stop, thread))
}

pub use crate::estimate::estimate_tokens;

/// A file's text with its comments and literals blanked, where the parser found
/// them, so that only code is left to count.
pub fn code_only(file: &FileSnapshot) -> String {
    symbols::CodeText::new(file).code().to_string()
}

/// The display name of an index language key.
pub fn language_name(key: &str) -> &str {
    match key {
        "go" => "Go",
        "js" => "JavaScript",
        "ts" => "TypeScript",
        "py" => "Python",
        "rs" => "Rust",
        "java" => "Java",
        "c" => "C",
        "cpp" => "C++",
        "cs" => "C#",
        "rb" => "Ruby",
        "php" => "PHP",
        "kt" => "Kotlin",
        "swift" => "Swift",
        "proto" => "Protobuf",
        "graphql" => "GraphQL",
        "sql" => "SQL",
        "" => "Unknown",
        other => other,
    }
}

/// Converts user input like "typescript", "golang", or "rs" into the index
/// language key.
pub fn normalize_language_filter(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    let key = match lower.as_str() {
        "go" | "golang" => "go",
        "js" | "javascript" | "jsx" | "mjs" | "cjs" => "js",
        "ts" | "typescript" | "tsx" | "mts" | "cts" => "ts",
        "py" | "python" => "py",
        "rs" | "rust" => "rs",
        "cpp" | "c++" | "cc" | "cxx" | "hpp" => "cpp",
        "cs" | "csharp" | "c#" => "cs",
        "rb" | "ruby" => "rb",
        "kt" | "kotlin" => "kt",
        "proto" | "protobuf" => "proto",
        "graphql" | "gql" => "graphql",
        _ => return lower,
    };
    key.to_string()
}

/// Whether a project-relative path is `prefix` or below it ("" is everything).
pub(crate) fn in_scope(rel: &str, prefix: &str) -> bool {
    prefix.is_empty()
        || rel
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether a file carries a standard generated-code marker near its top
/// ("Code generated ... DO NOT EDIT", "@generated").
pub fn is_generated(content: &str) -> bool {
    let head = &content.as_bytes()[..content.len().min(2048)];
    [
        "DO NOT EDIT",
        "@generated",
        "Code generated by",
        "Autogenerated by",
    ]
    .iter()
    .any(|marker| head.windows(marker.len()).any(|w| w == marker.as_bytes()))
}

/// The number of lines, counting a final unterminated one.
pub(crate) fn line_count(content: &str) -> usize {
    if content.is_empty() {
        return 0;
    }
    content.bytes().filter(|&b| b == b'\n').count() + 1
}

/// Applies `work` to every item across CPUs and returns the results in order.
pub(crate) fn parallel_map<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> R + Sync + Send,
) -> Vec<R> {
    items.par_iter().map(work).collect()
}

/// A duration rounded to milliseconds, written like "12ms" or "1m2.5s".
pub fn format_duration(duration: Duration) -> String {
    let millis = (duration.as_nanos() + 500_000) / 1_000_000;
    if millis == 0 {
        return "0s".to_string();
    }
    if millis < 1000 {
        return format!("{millis}ms");
    }
    let (hours, minutes) = (millis / 3_600_000, millis / 60_000 % 60);
    let mut seconds = format!("{}.{:03}", millis / 1000 % 60, millis % 1000);
    seconds.truncate(seconds.trim_end_matches('0').trim_end_matches('.').len());
    let mut out = String::new();
    if hours > 0 {
        out.push_str(&format!("{hours}h"));
    }
    if hours > 0 || minutes > 0 {
        out.push_str(&format!("{minutes}m"));
    }
    out.push_str(&seconds);
    out.push('s');
    out
}
