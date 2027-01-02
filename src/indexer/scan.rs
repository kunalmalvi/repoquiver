//! Full scans and incremental updates of the index.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{anyhow, bail, Result};
use chrono::Local;
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::budget::{Gaps, LeftOut};
use super::discover::{detect_language, discover_files, excluded, linked_parent, Discovered};
use super::search::history::git_dir;
use super::{format_duration, in_scope, lock, resolver, IndexResult, Indexer};
use crate::config::DEFAULT_REFRESH_INTERVAL;
use crate::graph::Graph;
use crate::model::{FileSnapshot, PackedFacts, Symbol};
use crate::smartsearch::redact_secrets;
use crate::util::{self, unix_nanos, Stamp};
use crate::{log_debug, log_info, log_warn, parser};

/// Raised whenever parsing changes, so persisted entries for unchanged files
/// are parsed again.
const PARSER_VERSION: u32 = 12;

/// Tells one listing of a project from another.
fn listing_hash(found: &Discovered) -> u64 {
    let mut hasher = DefaultHasher::new();
    (&found.files, &found.settings).hash(&mut hasher);
    hasher.finish()
}

/// What happened to one file.
enum Outcome {
    Unchanged,
    /// Same content, new size or times.
    Touched(Box<FileSnapshot>),
    /// Nothing is new: read again only to make sure of that.
    Rechecked(Box<FileSnapshot>),
    Added(Box<FileSnapshot>),
    Updated(Box<FileSnapshot>),
    Skipped,
    /// A budget leaves it out.
    LeftOut(LeftOut),
    Missing,
    Failed(io::Error),
}

impl Indexer {
    /// Scans the project, or one directory inside it, and persists any changes
    /// immediately. An empty target means the whole project. When they cannot
    /// be saved the index in memory is current all the same, and
    /// [`Indexer::status`] says why it is not persistent.
    pub fn index(&self, target: &str) -> Result<IndexResult> {
        let _guard = lock(&self.store.index_lock);
        let result = self.scan_locked(target)?;
        if let Err(error) = self.store.persist() {
            log_warn!("failed to save index: {error:#}");
        }
        Ok(result)
    }

    /// Rescans the project when the last full scan is older than `max_age`.
    /// Zero always rescans; `None` scans only once per process. Concurrent
    /// callers share one scan.
    pub fn ensure_fresh(&self, max_age: Option<Duration>) -> Result<()> {
        if self.is_fresh(max_age) {
            return Ok(());
        }
        let _guard = lock(&self.store.index_lock);
        if max_age != Some(Duration::ZERO) && self.is_fresh(max_age) {
            return Ok(());
        }
        self.scan_locked("")?;
        Ok(())
    }

    fn is_fresh(&self, max_age: Option<Duration>) -> bool {
        // With rescans off a watcher is relied on. Where it does not see all of
        // the project they stay on.
        let max_age = match max_age {
            None if self.partly_watched.load(Ordering::SeqCst) => Some(DEFAULT_REFRESH_INTERVAL),
            other => other,
        };
        {
            let state = lock(&self.scan_state);
            if !state.scanned || state.invalidations < self.invalidations.load(Ordering::SeqCst) {
                return false;
            }
            match (max_age, state.last) {
                (None, _) => {}
                (Some(age), Some((started, _))) => {
                    return !age.is_zero() && started.elapsed() < age
                }
                (Some(_), None) => return false,
            }
        }
        // A watcher reports neither a change to a settings file that imports
        // resolve through in a hidden or dependency directory, nor one to what
        // git lists. Without a watcher nothing is looked for.
        lock(&self.catch_up).is_none() || !(self.links_outdated(None) || self.git_listing_changed())
    }

    /// Git's own files that decide what it lists, stamped.
    fn git_inputs(&self) -> util::Reads {
        let Some(dir) = git_dir(&self.root) else {
            return Vec::new();
        };
        // A linked worktree shares the excludes of the main one.
        let common = fs::read_to_string(dir.join("commondir"))
            .map_or_else(|_| dir.clone(), |common| dir.join(common.trim()));
        let mut inputs = vec![dir.join("index"), common.join("info").join("exclude")];
        // Above a project that is a directory of its repository.
        if !self.root.join(".git").exists() {
            for above in self.root.ancestors().skip(1) {
                inputs.push(above.join(".gitignore"));
                if above.join(".git").exists() {
                    break;
                }
            }
        }
        inputs
            .into_iter()
            .map(|path| {
                let stamp = Stamp::of(&path);
                (path, stamp)
            })
            .collect()
    }

    /// Whether git lists other files than at the last full scan, as after
    /// `git add -f` or `git rm --cached`, which change no file of the project.
    fn git_listing_changed(&self) -> bool {
        let recorded = lock(&self.scan_state).git.clone();
        let now = self.git_inputs();
        let same = recorded.len() == now.len()
            && recorded
                .iter()
                .zip(&now)
                .all(|((path, stamp), (at, _))| path == at && !Stamp::differs(*stamp, path));
        if same {
            return false;
        }
        // Git rewrites its index for much else: only other files matter.
        let Ok(found) = discover_files(&self.root, &self.root) else {
            return true;
        };
        let mut state = lock(&self.scan_state);
        if listing_hash(&found) != state.listing {
            return true;
        }
        state.git = now;
        false
    }

    fn scan_locked(&self, target: &str) -> Result<IndexResult> {
        self.ensure_open()?;
        let started = Instant::now();
        let started_at = Local::now();
        let invalidations = self.invalidations.load(Ordering::SeqCst);
        let (mut dir, mut prefix) = self.resolve_dir(target)?;
        // What a budget over the whole project admits is only known by
        // looking at all of it.
        if self.budgets.project_wide() {
            (dir, prefix) = (self.root.clone(), String::new());
        }
        // Stamped before listing, so that a change during it is seen later.
        let git = prefix.is_empty().then(|| self.git_inputs());
        let found = discover_files(&self.root, &dir)
            .map_err(|e| anyhow!("failed to list project files: {e}"))?;
        let listing = listing_hash(&found);
        let Discovered { files, settings } = found;
        let mut gaps = Gaps::default();
        let files = self.budgets.admit(&self.root, files, &mut gaps);
        let mut graph = self.store.current().graph.clone();
        let dirs = Mutex::new(HashMap::new());
        // Counted from here, so that listing a large project leaves time to
        // read some of it, and each scan gets further than the last.
        let deadline = self
            .budgets
            .index_timeout
            .and_then(|limit| Instant::now().checked_add(limit));
        let process = || -> Vec<Outcome> {
            files
                .par_iter()
                .map(|rel| {
                    let previous = graph.get(rel);
                    self.process_file(rel, previous.as_deref(), Some(&dirs), false, deadline)
                })
                .collect()
        };
        let outcomes = match &self.pool {
            Some(pool) => pool.install(process),
            None => process(),
        };

        let mut result = IndexResult::default();
        let previous: Vec<String> = graph.files().iter().map(|f| f.path.clone()).collect();
        let mut seen = HashSet::new();
        let (mut touched, mut rechecked) = (false, false);
        for (rel, outcome) in files.iter().zip(outcomes) {
            let file = match outcome {
                Outcome::Unchanged => {
                    result.unchanged += 1;
                    None
                }
                Outcome::Touched(file) => {
                    result.unchanged += 1;
                    touched = true;
                    Some(file)
                }
                Outcome::Rechecked(file) => {
                    result.unchanged += 1;
                    rechecked = true;
                    Some(file)
                }
                Outcome::Added(file) => {
                    result.added += 1;
                    Some(file)
                }
                Outcome::Updated(file) => {
                    result.updated += 1;
                    Some(file)
                }
                Outcome::Skipped => {
                    result.skipped += 1;
                    continue;
                }
                Outcome::Missing => continue,
                Outcome::LeftOut(why) => {
                    gaps.add(why, rel);
                    // A modified file that hit the scan time budget should keep
                    // its previous snapshot rather than vanishing as deleted.
                    if why == LeftOut::Time && graph.get(rel).is_some() {
                        seen.insert(rel.as_str());
                    }
                    continue;
                }
                Outcome::Failed(error) => {
                    gaps.add(LeftOut::Unreadable, rel);
                    result.failed += 1;
                    log_debug!("failed to index {rel}: {error}");
                    continue;
                }
            };
            if let Some(file) = file {
                graph.upsert(*file);
            }
            seen.insert(rel.as_str());
        }
        for rel in &previous {
            if in_scope(rel, &prefix) && !seen.contains(rel.as_str()) {
                graph.remove(rel);
                result.removed += 1;
            }
        }
        result.files = graph.len();
        result.left_out = gaps.total() - result.failed;

        // Imports are also resolved through files that are not indexed.
        let settings = prefix.is_empty().then(|| {
            let stamped = |rel: String| {
                let stamp = Stamp::of(&self.root.join(&rel));
                (rel, stamp)
            };
            settings.into_iter().map(stamped).collect::<Vec<_>>()
        });
        let relink = self.links_outdated(settings.as_deref());
        if let Some(settings) = settings {
            lock(&self.inputs).listed = settings;
        }
        let files_changed = result.changed() || touched;
        if files_changed || relink {
            self.install_locked(graph, files_changed || rechecked);
        } else if rechecked {
            self.store.replace_unsaved(graph);
        }
        if let Some(git) = git {
            let mut state = lock(&self.scan_state);
            state.git = git;
            state.listing = listing;
            state.scanned = true;
            state.invalidations = invalidations;
            state.last = Some((started, started_at));
            drop(state);
            *lock(&self.gaps) = gaps;
        } else if gaps.total() > 0 {
            // Recorded by the next scan of the whole project.
            self.invalidate();
        }
        result.duration = started.elapsed();
        if result.changed() {
            self.release_pool_memory();
            log_info!(
                "index updated in {}: {} added, {} updated, {} removed ({} files)",
                format_duration(result.duration),
                result.added,
                result.updated,
                result.removed,
                result.files
            );
        }
        Ok(result)
    }

    /// Resolves imports for the full file set and swaps in the new graph, if
    /// its files or their links differ from the current one.
    fn install_locked(&self, mut graph: Graph, files_changed: bool) {
        let files = graph.files();
        let resolve = || {
            util::recording_reads(|| {
                resolver::resolve_all(&self.root, &files, &mut lock(&self.facts))
            })
        };
        let (resolved, reads) = self.in_pool(resolve);
        drop(files);
        lock(&self.inputs).reads = Some(reads);
        if graph.set_resolved(resolved) || files_changed {
            self.store.replace(graph);
        }
    }

    /// Whether the imports have to be resolved again although no indexed file
    /// changed: not yet in this process, or a settings file that resolution
    /// reads, such as go.mod or tsconfig.json, is not what it was. `listed`
    /// holds those found by listing the whole project.
    fn links_outdated(&self, listed: Option<&[(String, Option<Stamp>)]>) -> bool {
        let inputs = lock(&self.inputs);
        let Some(reads) = &inputs.reads else {
            return true;
        };
        listed.is_some_and(|listed| inputs.listed != listed)
            || reads
                .iter()
                .any(|(path, stamp)| Stamp::differs(*stamp, path))
    }

    /// Re-indexes specific files, typically from file watcher events. Missing
    /// files are removed from the index.
    pub fn update_files<P: AsRef<Path>>(&self, paths: &[P]) -> Result<()> {
        self.apply_changes(&[], &[], paths)
    }

    /// Drops the indexed files at or below `paths` that are no longer there. A
    /// directory that was renamed away leaves them behind when something else
    /// has taken its name, as after `mv pkg old; mkdir pkg`.
    pub fn prune<P: AsRef<Path>>(&self, paths: &[P]) -> Result<()> {
        self.apply_changes(paths, &[], &[])
    }

    /// Removes a file, or every file below a directory, from the index.
    pub fn remove_prefix<P: AsRef<Path>>(&self, target: P) -> Result<()> {
        self.remove_files(&[target])
    }

    /// Removes files or directory trees from the index.
    pub fn remove_files<P: AsRef<Path>>(&self, paths: &[P]) -> Result<()> {
        self.apply_changes(&[], paths, &[])
    }

    /// Applies one batch of changes: [`Indexer::prune`], then
    /// [`Indexer::remove_files`], then [`Indexer::update_files`]. Imports are
    /// resolved once, and no query sees a state in between, such as a renamed
    /// file that is under neither name.
    pub(crate) fn apply_changes<P: AsRef<Path>>(
        &self,
        replaced: &[P],
        removed: &[P],
        changed: &[P],
    ) -> Result<()> {
        let _guard = lock(&self.store.index_lock);
        self.ensure_open()?;
        let relative = |paths: &[P]| -> Vec<String> {
            paths
                .iter()
                .filter_map(|p| self.resolve_path(&p.as_ref().to_string_lossy()).ok())
                .collect()
        };
        let snapshot = self.store.snapshot();
        let mut graph = self.store.current().graph.clone();
        let mut dirty = false;

        let dirs = Mutex::new(HashMap::new());
        let gone = |file: &str| {
            linked_parent(&self.root, file, Some(&dirs))
                || !fs::symlink_metadata(self.root.join(file)).is_ok_and(|m| m.is_file())
        };
        for rel in relative(replaced) {
            for file in at_or_below(&snapshot.files, &rel) {
                if gone(&file.path) {
                    graph.remove(&file.path);
                    dirty = true;
                }
            }
        }
        for rel in relative(removed) {
            for file in at_or_below(&snapshot.files, &rel) {
                graph.remove(&file.path);
                dirty = true;
            }
        }

        let mut rels = relative(changed);
        rels.retain(|rel| rel != ".");
        let skip = excluded(&self.root, &rels);
        let mut errors = Vec::new();
        let mut left_out = false;
        let project_wide = self.budgets.project_wide();
        let work: Vec<(String, Option<Arc<FileSnapshot>>, bool)> = rels
            .into_iter()
            .map(|rel| {
                let old = graph.get(&rel);
                let drop_it = skip.contains(&rel) || (old.is_none() && project_wide);
                (rel, old, drop_it)
            })
            .collect();
        let had_rels = !work.is_empty();
        let outcomes: Vec<(String, bool, Option<Outcome>)> = if work.len() > 1 {
            self.in_pool(|| {
                work.par_iter()
                    .map(|(rel, old, drop_it)| {
                        let outcome = (!*drop_it)
                            .then(|| self.process_file(rel, old.as_deref(), None, true, None));
                        (rel.clone(), old.is_some(), outcome)
                    })
                    .collect()
            })
        } else {
            work.iter()
                .map(|(rel, old, drop_it)| {
                    let outcome = (!*drop_it)
                        .then(|| self.process_file(rel, old.as_deref(), None, true, None));
                    (rel.clone(), old.is_some(), outcome)
                })
                .collect()
        };
        for (rel, had_old, outcome) in outcomes {
            let remove = match outcome {
                None => true,
                Some(
                    Outcome::Added(file)
                    | Outcome::Updated(file)
                    | Outcome::Touched(file)
                    | Outcome::Rechecked(file),
                ) => {
                    graph.upsert(*file);
                    dirty = true;
                    false
                }
                Some(Outcome::Missing | Outcome::Skipped) => true,
                Some(Outcome::Unchanged) => false,
                Some(Outcome::LeftOut(_)) => {
                    left_out = true;
                    true
                }
                // Left out, as a full scan would leave it.
                Some(Outcome::Failed(error)) => {
                    left_out = true;
                    errors.push(format!("{rel}: {error}"));
                    true
                }
            };
            if remove && had_old {
                graph.remove(&rel);
                dirty = true;
            }
        }
        if dirty {
            self.install_locked(graph, true);
        }
        // The next scan records what is left out, and picks what fits.
        if left_out || (project_wide && had_rels) || project_wide && dirty {
            self.invalidate();
        }
        if !errors.is_empty() {
            bail!("{}", errors.join("\n"));
        }
        Ok(())
    }

    /// The directory to scan and its project-relative prefix ("" for all).
    fn resolve_dir(&self, target: &str) -> Result<(PathBuf, String)> {
        let target = if target.trim().is_empty() {
            self.root.to_string_lossy().into_owned()
        } else {
            target.to_string()
        };
        let rel = self.resolve_path(&target)?;
        let (dir, prefix) = if rel == "." {
            (self.root.clone(), String::new())
        } else {
            (self.root.join(&rel), rel)
        };
        let info = fs::metadata(&dir).map_err(|e| {
            anyhow!(
                "cannot access {target}: stat {}: {}",
                dir.display(),
                io_reason(&e)
            )
        })?;
        if !info.is_dir() {
            bail!("not a directory: {target}");
        }
        Ok((dir, prefix))
    }

    /// Reads and parses one file unless the previous entry is still current.
    /// `dirs` caches the symlink checks of one scan.
    fn process_file(
        &self,
        rel: &str,
        previous: Option<&FileSnapshot>,
        dirs: Option<&Mutex<HashMap<String, bool>>>,
        // Read even when the size and times have not changed.
        force: bool,
        // From when on only what has not changed is looked at.
        deadline: Option<Instant>,
    ) -> Outcome {
        let language = detect_language(rel);
        if language.is_empty() {
            return Outcome::Skipped;
        }
        // Symbolic links are never followed: they can expose secrets such as
        // .env, or files outside the project.
        if linked_parent(&self.root, rel, dirs) {
            return Outcome::Skipped;
        }
        let abs = self.root.join(rel);
        let mut current = previous.filter(|p| p.parser_version == PARSER_VERSION);
        // The parser gave up last time; try once more in this process.
        if current.is_some_and(|p| p.degraded) && !lock(&self.retried).contains(rel) {
            current = None;
        }

        let mut attempt = 0;
        let (bytes, stamp, recheck) = loop {
            let before = match fs::symlink_metadata(&abs) {
                Ok(meta) => meta,
                Err(e) => return missing_or_failed(e),
            };
            if !before.is_file() {
                return Outcome::Skipped;
            }
            if self
                .budgets
                .max_file_size
                .is_some_and(|max| before.len() > max)
            {
                return Outcome::LeftOut(LeftOut::Size);
            }
            let modified = before.modified().unwrap_or(UNIX_EPOCH);
            let stamp = (
                before.len() as i64,
                unix_nanos(modified),
                util::change_time(&before),
            );
            if !force && current.is_some_and(|p| !p.recheck && stamp_of(p) == stamp) {
                return Outcome::Unchanged;
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                // What looks as it did at the current parser version is kept,
                // to be read again another time.
                return match current {
                    Some(current) if stamp_of(current) == stamp => Outcome::Unchanged,
                    _ => Outcome::LeftOut(LeftOut::Time),
                };
            }
            // A file already indexed is always read again: an edit must not
            // drop it.
            if previous.is_none() && self.budgets.out_of_memory() {
                return Outcome::LeftOut(LeftOut::Memory);
            }
            let recheck = util::just_written(modified);
            // The file may have been replaced since it was looked at.
            // A `.ts` video or the like is not read whole only to be skipped.
            if before.len() > PEEKED_FROM && starts_binary(&abs) {
                return Outcome::Skipped;
            }
            let bytes = match util::read_regular(&abs, u64::MAX) {
                Ok(bytes) => bytes,
                Err(e) => return missing_or_failed(e),
            };
            let after = fs::symlink_metadata(&abs);
            if after.as_ref().is_ok_and(|a| !a.is_file()) {
                // Replaced by a link while being read; discard what was read.
                return Outcome::Skipped;
            }
            if after.is_ok_and(|a| {
                let modified = a.modified().map_or(0, unix_nanos);
                (a.len() as i64, modified, util::change_time(&a)) == stamp
            }) {
                break (bytes, stamp, recheck);
            }
            if attempt >= 2 {
                // The file keeps changing (an editor or generator is writing
                // it). Index what was read and force a re-read next scan.
                let stamp = (bytes.len() as i64, 0, 0);
                break (bytes, stamp, true);
            }
            attempt += 1;
        };
        let (size, mod_time, change_time) = stamp;

        if is_binary(&bytes) || looks_minified(&bytes) {
            return Outcome::Skipped;
        }
        let hash: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if let Some(previous) = current.filter(|p| p.hash == hash) {
            let same = stamp_of(previous) == stamp;
            if same && previous.recheck == recheck {
                return Outcome::Unchanged;
            }
            let mut updated = previous.clone();
            (updated.size, updated.mod_time) = (size, mod_time);
            (updated.change_time, updated.recheck) = (change_time, recheck);
            return if same {
                Outcome::Rechecked(Box::new(updated))
            } else {
                Outcome::Touched(Box::new(updated))
            };
        }

        let mut file = FileSnapshot {
            path: rel.to_string(),
            language: language.to_string(),
            content: decode(bytes),
            hash,
            size,
            mod_time,
            change_time,
            recheck,
            parser_version: PARSER_VERSION,
            ..FileSnapshot::default()
        };
        // A parse failure keeps the file searchable by content; it only loses
        // structure until it parses again.
        let parsed = parser::within(self.budgets.parse_timeout, || {
            parser::parse_source(&abs.to_string_lossy(), file.content.as_bytes())
        });
        if let Some(parsed) = parsed {
            if !parsed.parse_error.is_empty() {
                log_debug!("partial parse of {rel}: {}", parsed.parse_error);
            }
            if parser::is_component(rel) {
                file.language = parsed.language;
            }
            file.imports = parsed.imports;
            file.exports = parsed.exports;
            file.symbols = convert_symbols(parsed.symbols);
            file.sub_imports = parsed.sub_imports;
            file.type_imports = parsed.type_imports;
            file.star_exports = parsed.star_exports;
            file.lexed = parsed.lexed;
            file.non_code = parsed.non_code;
            file.facts = PackedFacts::new(&parsed.facts);
            file.degraded = parsed.degraded;
            if file.degraded {
                lock(&self.retried).insert(rel.to_string());
            }
        }
        file.compact();
        if previous.is_some() {
            Outcome::Updated(Box::new(file))
        } else {
            Outcome::Added(Box::new(file))
        }
    }
}

/// What tells whether a file has to be read again.
fn stamp_of(file: &FileSnapshot) -> (i64, i64, i64) {
    (file.size, file.mod_time, file.change_time)
}

/// The indexed file `rel` and those below it ("." is everything). `files` is in
/// path order, so those below a directory are together.
fn at_or_below<'a>(
    files: &'a [Arc<FileSnapshot>],
    rel: &str,
) -> impl Iterator<Item = &'a Arc<FileSnapshot>> {
    let (exact, prefix) = match rel {
        "." => (None, String::new()),
        rel => (
            files
                .binary_search_by(|file| file.path.as_str().cmp(rel))
                .ok(),
            format!("{rel}/"),
        ),
    };
    let start = files.partition_point(|file| file.path < prefix);
    let below = files[start..]
        .iter()
        .take_while(move |file| file.path.starts_with(&prefix));
    exact.map(|at| &files[at]).into_iter().chain(below)
}

fn missing_or_failed(error: io::Error) -> Outcome {
    if error.kind() == io::ErrorKind::NotFound {
        Outcome::Missing
    } else {
        Outcome::Failed(error)
    }
}

/// An I/O error worded as in earlier releases ("no such file or directory").
fn io_reason(error: &io::Error) -> String {
    let text = error.to_string();
    let text = match text.rfind(" (os error ") {
        Some(at) => &text[..at],
        None => &text,
    };
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The content as text, with one replacement character per invalid byte.
fn decode(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|error| {
        let mut text = String::with_capacity(error.as_bytes().len());
        for chunk in error.as_bytes().utf8_chunks() {
            text.push_str(chunk.valid());
            text.extend(chunk.invalid().iter().map(|_| char::REPLACEMENT_CHARACTER));
        }
        text
    })
}

/// Signatures and docs are shown apart from their files, in maps, briefs, and
/// symbol lists, so their secrets are masked as they are indexed.
pub(super) fn convert_symbols(symbols: Vec<Symbol>) -> Vec<Symbol> {
    symbols
        .into_iter()
        .map(|mut symbol| {
            symbol.location.end_line = symbol.location.end_line.max(symbol.location.line);
            for text in [&mut symbol.signature, &mut symbol.doc] {
                if let Some(redacted) = redact_secrets(text) {
                    *text = redacted;
                }
            }
            symbol
        })
        .collect()
}

/// The size from which a file's first bytes are looked at before it is read.
const PEEKED_FROM: u64 = 1 << 20;

fn starts_binary(path: &Path) -> bool {
    let mut head = Vec::new();
    util::open_regular(path)
        .and_then(|file| file.take(8000).read_to_end(&mut head))
        .is_ok_and(|_| is_binary(&head))
}

pub(crate) fn is_binary(content: &[u8]) -> bool {
    content[..content.len().min(8000)].contains(&0)
}

/// Flags bundled or minified sources: large files whose average line is far
/// longer than hand-written code.
fn looks_minified(content: &[u8]) -> bool {
    if content.len() < 20_000 {
        return false;
    }
    let lines = content.iter().filter(|&&b| b == b'\n').count() + 1;
    content.len() / lines > 500
}
