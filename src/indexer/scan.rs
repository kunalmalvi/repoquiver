//! Full scans and incremental updates of the index.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Result};
use chrono::Local;
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::discover::{detect_language, discover_files, excluded, linked_parent};
use super::{format_duration, in_scope, lock, resolver, IndexResult, Indexer, MAX_FILE_SIZE};
use crate::graph::Graph;
use crate::model::{FileSnapshot, Symbol};
use crate::smartsearch::redact_secrets;
use crate::{log_debug, log_info, log_warn, parser, util};

/// A file modified this recently is re-read even when its size and mtime
/// match, because coarse timestamps can hide a second write.
const RACY_WINDOW: Duration = Duration::from_secs(2);
/// Raised whenever parsing changes, so persisted entries for unchanged files
/// are parsed again.
const PARSER_VERSION: u32 = 5;

/// What happened to one file.
enum Outcome {
    Unchanged,
    /// Same content, new size or mtime.
    Touched(Box<FileSnapshot>),
    Added(Box<FileSnapshot>),
    Updated(Box<FileSnapshot>),
    Skipped,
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
        let state = lock(&self.scan_state);
        if !state.scanned {
            return false;
        }
        match (max_age, state.last) {
            (None, _) => true,
            (Some(age), Some((started, _))) => !age.is_zero() && started.elapsed() < age,
            (Some(_), None) => false,
        }
    }

    fn scan_locked(&self, target: &str) -> Result<IndexResult> {
        self.ensure_open()?;
        let started = Instant::now();
        let started_at = Local::now();
        let (dir, prefix) = self.resolve_dir(target)?;
        let pinned = {
            let mut pinned = lock(&self.pinned);
            // A directory asked for by name stays indexed, over the cap too.
            if !prefix.is_empty() {
                pinned.retain(|dir| *dir != prefix);
                pinned.insert(0, prefix.clone());
            }
            pinned.clone()
        };
        let (files, over_cap) = discover_files(&self.root, &dir, &pinned, self.max_files)
            .map_err(|e| anyhow!("failed to list project files: {e}"))?;

        let mut graph = self.store.current().graph.clone();
        let dirs = Mutex::new(HashMap::new());
        let process = || -> Vec<Outcome> {
            files
                .par_iter()
                .map(|rel| self.process_file(rel, graph.get(rel).as_deref(), Some(&dirs)))
                .collect()
        };
        let outcomes = match &self.pool {
            Some(pool) => pool.install(process),
            None => process(),
        };

        let mut result = IndexResult {
            truncated: over_cap.is_some(),
            ..IndexResult::default()
        };
        let previous: Vec<String> = graph.files().iter().map(|f| f.path.clone()).collect();
        let mut seen = HashSet::new();
        let mut touched = false;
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
                Outcome::Failed(error) => {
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

        if result.changed() || touched {
            self.install_locked(graph);
        }
        if prefix.is_empty() {
            let mut state = lock(&self.scan_state);
            state.scanned = true;
            state.last = Some((started, started_at));
            state.over_cap = over_cap;
        }
        if let Some(found) = over_cap {
            log_warn!(
                "found {found} indexable files, of which only {} are indexed",
                self.max_files
            );
        }
        result.duration = started.elapsed();
        if result.changed() {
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

    /// Resolves imports for the full file set and swaps in the new graph.
    fn install_locked(&self, mut graph: Graph) {
        let files = graph.files();
        let resolve = || resolver::resolve_all(&self.root, &files, &mut lock(&self.facts));
        let resolved = match &self.pool {
            Some(pool) => pool.install(resolve),
            None => resolve(),
        };
        drop(files);
        graph.set_resolved(resolved);
        self.store.replace(graph);
    }

    /// Re-indexes specific files, typically from file watcher events. Missing
    /// files are removed from the index.
    pub fn update_files<P: AsRef<Path>>(&self, paths: &[P]) -> Result<()> {
        let _guard = lock(&self.store.index_lock);
        self.ensure_open()?;
        let rels: Vec<String> = paths
            .iter()
            .filter_map(|p| self.resolve_path(&p.as_ref().to_string_lossy()).ok())
            .filter(|rel| rel != ".")
            .collect();
        let skip = excluded(&self.root, self.git_repo, &rels);
        let mut graph = self.store.current().graph.clone();
        let mut changed = false;
        let mut errors = Vec::new();
        for rel in &rels {
            let old = graph.get(rel);
            let remove = if skip.contains(rel) {
                true
            } else {
                match self.process_file(rel, old.as_deref(), None) {
                    Outcome::Added(file) | Outcome::Updated(file) | Outcome::Touched(file) => {
                        graph.upsert(*file);
                        changed = true;
                        false
                    }
                    Outcome::Missing | Outcome::Skipped => true,
                    Outcome::Unchanged => false,
                    Outcome::Failed(error) => {
                        errors.push(format!("{rel}: {error}"));
                        false
                    }
                }
            };
            if remove && old.is_some() {
                graph.remove(rel);
                changed = true;
            }
        }
        if changed {
            self.install_locked(graph);
        }
        if !errors.is_empty() {
            bail!("{}", errors.join("\n"));
        }
        Ok(())
    }

    /// Drops the indexed files below `paths` that are no longer there. A
    /// directory that was renamed away leaves them behind when something else
    /// has taken its name, as after `mv pkg old; mkdir pkg`.
    pub fn prune<P: AsRef<Path>>(&self, paths: &[P]) -> Result<()> {
        let _guard = lock(&self.store.index_lock);
        self.ensure_open()?;
        let snapshot = self.store.snapshot();
        let dirs = Mutex::new(HashMap::new());
        let mut gone = Vec::new();
        for path in paths {
            let Ok(rel) = self.resolve_path(&path.as_ref().to_string_lossy()) else {
                continue;
            };
            let prefix = match rel.as_str() {
                "." => String::new(),
                rel => format!("{rel}/"),
            };
            // The files are in path order, so those below `rel` are together.
            let start = snapshot.files.partition_point(|file| file.path < prefix);
            let below = snapshot.files[start..]
                .iter()
                .take_while(|file| file.path.starts_with(&prefix));
            gone.extend(below.filter(|file| {
                linked_parent(&self.root, &file.path, Some(&dirs))
                    || !fs::symlink_metadata(self.root.join(&file.path)).is_ok_and(|m| m.is_file())
            }));
        }
        if !gone.is_empty() {
            let mut graph = self.store.current().graph.clone();
            for file in gone {
                graph.remove(&file.path);
            }
            self.install_locked(graph);
        }
        Ok(())
    }

    /// Removes a file, or every file below a directory, from the index.
    pub fn remove_prefix<P: AsRef<Path>>(&self, target: P) -> Result<()> {
        self.remove_files(&[target])
    }

    /// Removes files or directory trees from the index.
    pub fn remove_files<P: AsRef<Path>>(&self, paths: &[P]) -> Result<()> {
        let _guard = lock(&self.store.index_lock);
        self.ensure_open()?;
        let mut graph = self.store.current().graph.clone();
        let mut changed = false;
        for path in paths {
            let Ok(rel) = self.resolve_path(&path.as_ref().to_string_lossy()) else {
                continue;
            };
            let prefix = if rel == "." { "" } else { rel.as_str() };
            for file in graph.files() {
                if in_scope(&file.path, prefix) {
                    graph.remove(&file.path);
                    changed = true;
                }
            }
        }
        if changed {
            self.install_locked(graph);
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
        let (bytes, size, mod_time) = loop {
            let before = match fs::symlink_metadata(&abs) {
                Ok(meta) => meta,
                Err(e) => return missing_or_failed(e),
            };
            if !before.is_file() || before.len() > MAX_FILE_SIZE {
                return Outcome::Skipped;
            }
            let modified = before.modified().unwrap_or(UNIX_EPOCH);
            let (size, mod_time) = (before.len() as i64, unix_nanos(modified));
            if current.is_some_and(|p| p.size == size && p.mod_time == mod_time)
                && SystemTime::now()
                    .duration_since(modified)
                    .is_ok_and(|age| age > RACY_WINDOW)
            {
                return Outcome::Unchanged;
            }
            // The file may have been replaced since it was looked at.
            let bytes = match util::read_regular(&abs, MAX_FILE_SIZE) {
                Ok(bytes) => bytes,
                Err(e) => return missing_or_failed(e),
            };
            let after = fs::symlink_metadata(&abs);
            if after.as_ref().is_ok_and(|a| !a.is_file()) {
                // Replaced by a link while being read; discard what was read.
                return Outcome::Skipped;
            }
            if after.is_ok_and(|a| {
                a.len() as i64 == size && a.modified().is_ok_and(|m| unix_nanos(m) == mod_time)
            }) {
                break (bytes, size, mod_time);
            }
            if attempt >= 2 {
                // The file keeps changing (an editor or generator is writing
                // it). Index what was read and force a re-read next scan.
                let size = bytes.len() as i64;
                break (bytes, size, 0);
            }
            attempt += 1;
        };

        if is_binary(&bytes) || looks_minified(&bytes) {
            return Outcome::Skipped;
        }
        let hash: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if let Some(previous) = current.filter(|p| p.hash == hash) {
            if previous.size == size && previous.mod_time == mod_time {
                return Outcome::Unchanged;
            }
            let mut updated = previous.clone();
            (updated.size, updated.mod_time) = (size, mod_time);
            return Outcome::Touched(Box::new(updated));
        }

        let mut file = FileSnapshot {
            path: rel.to_string(),
            language: language.to_string(),
            content: decode(bytes),
            hash,
            size,
            mod_time,
            parser_version: PARSER_VERSION,
            ..FileSnapshot::default()
        };
        // A parse failure keeps the file searchable by content; it only loses
        // structure until it parses again.
        if let Some(parsed) = parser::parse_source(&abs.to_string_lossy(), file.content.as_bytes())
        {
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

fn unix_nanos(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i64,
        Err(before) => -(before.duration().as_nanos() as i64),
    }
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
