//! The state the tools share, and access to project files.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use anyhow::{anyhow, Result};
use serde::Serialize;

use crate::config::Config;
use crate::git::GitAnalyzer;
use crate::harness::files::{eval_symlinks, reason};
use crate::indexer::{format_duration, is_secret_file, Indexer};
use crate::logger::{self, Level};
use crate::lsp;
use crate::project;
use crate::session::SessionManager;
use crate::{log_debug, log_info, log_warn, util};

/// How many post-edit syncs are remembered for `repoquiver://sync-history`.
const SYNC_HISTORY: usize = 50;

/// One post-edit synchronization run.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SyncEvent {
    pub timestamp: String,
    pub summary: String,
    pub touched_files: Vec<String>,
    /// `None` when the sync did not look.
    pub findings_count: Option<usize>,
    pub cycle_count: usize,
    pub affected_tests: Option<usize>,
    pub duration_ms: u128,
}

/// Everything the tools work on for one project.
pub struct Runtime {
    pub(super) config: Config,
    pub(super) indexer: Arc<Indexer>,
    pub(super) servers: Option<Arc<lsp::Manager>>,
    pub(super) sessions: SessionManager,
    pub(super) projects: Option<project::Index>,
    /// Set once the project is known to be in a git repository.
    git: OnceLock<GitAnalyzer>,
    syncs: Mutex<Vec<SyncEvent>>,
    /// Set when watching was asked for and could not be started.
    watch_failed: AtomicBool,
}

impl Runtime {
    /// Opens the index, sessions, project history, and git repository of
    /// `config.project_path`, which must be a directory.
    pub fn new(config: &Config) -> Result<Runtime> {
        Runtime::open(config, Indexer::new_indexer)
    }

    /// As [`Runtime::new`], for a short-lived command that may run while a
    /// server holds the index; see [`Indexer::new_beside_server`].
    pub fn new_beside_server(config: &Config) -> Result<Runtime> {
        Runtime::open(config, Indexer::new_beside_server)
    }

    fn open(config: &Config, indexer: fn(&Config) -> Result<Indexer>) -> Result<Runtime> {
        let mut config = config.clone();
        config.normalize()?;
        let shown = config.project_path.display().to_string();
        let info = std::fs::metadata(&config.project_path).map_err(|e| {
            anyhow!(
                "cannot access PROJECT_PATH {shown}: stat {shown}: {}",
                reason(&e)
            )
        })?;
        if !info.is_dir() {
            return Err(anyhow!("PROJECT_PATH must be a directory: {shown}"));
        }
        if let Ok(resolved) = eval_symlinks(&config.project_path) {
            config.project_path = resolved;
        }
        logger::set_level(if config.verbose {
            Level::Debug
        } else if config.quiet {
            Level::Warn
        } else {
            Level::Info
        });

        let indexer =
            indexer(&config).map_err(|e| anyhow!("failed to initialize indexer: {e:#}"))?;
        let servers = config.lsp.then(|| {
            let servers = Arc::new(lsp::Manager::new(&config.project_path));
            if config.lsp_restricted {
                servers.restrict();
            }
            indexer.set_reference_provider(servers.clone());
            servers
        });
        let sessions = SessionManager::open(&config.project_path);
        if let Some(reason) = sessions.persist_reason() {
            log_warn!("sessions are kept in memory and will not be saved: {reason}");
        }

        let history = match &config.history_dir {
            Some(dir) => Ok(dir.clone()),
            None => project::default_dir(),
        };
        let projects = history
            .and_then(project::Index::new)
            .map_err(|e| log_warn!("project history is unavailable: {e:#}"))
            .ok();
        let git = OnceLock::new();
        match GitAnalyzer::new(&config.project_path) {
            Ok(found) => {
                let _ = git.set(found);
            }
            Err(e) => log_info!("git tools disabled: {e:#}"),
        }

        log_info!("runtime initialized for {}", config.project_path.display());
        Ok(Runtime {
            config,
            indexer: Arc::new(indexer),
            servers,
            sessions,
            projects,
            git,
            syncs: Mutex::default(),
            watch_failed: AtomicBool::new(false),
        })
    }

    /// Records that the configured file watcher did not start.
    pub fn note_watch_failed(&self) {
        self.watch_failed.store(true, Ordering::Relaxed);
        self.indexer.watch_incomplete();
    }

    /// Whether changed files are being watched for.
    pub(super) fn watching(&self) -> bool {
        self.config.watch && !self.watch_failed.load(Ordering::Relaxed)
    }

    /// The index, shared with the file watcher.
    pub fn indexer(&self) -> Arc<Indexer> {
        self.indexer.clone()
    }

    /// The configuration in use, with the project path resolved.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Scans the project in the background so that the first query is fast.
    /// Optional: every query brings the index up to date itself.
    pub fn warm_up(self: &Arc<Self>) -> Option<JoinHandle<()>> {
        let runtime = self.clone();
        thread::Builder::new()
            .name("warm-up".to_string())
            .spawn(move || {
                let started = Instant::now();
                if let Err(error) = runtime.indexer.ensure_fresh(None) {
                    log_warn!("initial scan failed: {error:#}");
                    return;
                }
                log_info!(
                    "index ready: {} files ({})",
                    runtime.indexer.node_count(),
                    format_duration(started.elapsed())
                );
                runtime.record_index();
                // Now rather than at the next flush: the sync hook reads it,
                // and a failure shows in the brief.
                if let Err(error) = runtime.indexer.save() {
                    log_warn!("failed to save index: {error:#}");
                }
            })
            .ok()
    }

    /// Stops the language servers and saves the index.
    pub fn close(&self) -> Result<()> {
        if let Some(servers) = &self.servers {
            servers.close();
        }
        self.indexer.close()
    }

    /// The project's repository, if it is in one. Looked for again while none
    /// was found, so that `git init` does not call for a restart.
    pub(super) fn git(&self) -> Option<&GitAnalyzer> {
        if self.git.get().is_none() {
            if !crate::indexer::has_git_dir(&self.config.project_path) {
                return None;
            }
            let found = GitAnalyzer::new(&self.config.project_path).ok()?;
            let _ = self.git.set(found);
        }
        self.git.get()
    }

    /// The index after bringing it up to date with the files on disk: with
    /// what a watcher has seen, and otherwise subject to the configured refresh
    /// interval.
    pub(super) fn fresh_index(&self) -> Result<&Indexer, String> {
        self.indexer.catch_up();
        self.indexer
            .ensure_fresh(self.config.refresh_interval)
            .map_err(|e| format!("failed to refresh the index: {e:#}"))?;
        Ok(&self.indexer)
    }

    pub(super) fn record_index(&self) {
        let Some(projects) = &self.projects else {
            return;
        };
        let root = self.indexer.root();
        let path = root.to_string_lossy();
        if let Err(error) =
            projects.record_index(&path, detect_language(root), self.indexer.node_count())
        {
            log_debug!("failed to update project history: {error:#}");
        }
    }

    pub(super) fn project_path(&self) -> String {
        self.config.project_path.to_string_lossy().into_owned()
    }

    /// Turns user input into an absolute path inside the project and its
    /// project-relative form. With `must_exist`, links are resolved and must
    /// also stay inside the project; even when `must_exist` is false, symlinked
    /// workspace aliases (e.g. `/var` vs `/private/var`) and escaping ancestor
    /// symlinks are resolved against the canonical project root.
    pub(super) fn resolve_path(
        &self,
        input: &str,
        must_exist: bool,
    ) -> Result<(PathBuf, String), String> {
        let base = &self.config.project_path;
        let mut candidate = match input.trim() {
            "" => base.clone(),
            path => crate::config::absolute(&base.join(path)).map_err(|e| reason(&e))?,
        };
        let resolved_base = eval_symlinks(base)?;
        let relative = match candidate.strip_prefix(base) {
            Ok(rest) => {
                // Even if lexically under `base`, reject escaping ancestor symlinks.
                if !must_exist {
                    let resolved_anc = resolve_existing_ancestor(&candidate)?;
                    if !resolved_anc.starts_with(&resolved_base) {
                        return Err(format!("path resolves outside the project: {input}"));
                    }
                }
                if rest.as_os_str().is_empty() {
                    ".".to_string()
                } else {
                    crate::util::to_slash(rest)
                }
            }
            Err(_) => {
                // Input may reference the same project through a symlink alias
                // (e.g. `/var/...` vs `/private/var/...` on macOS).
                let resolved_anc = resolve_existing_ancestor(&candidate)?;
                let rest = resolved_anc
                    .strip_prefix(&resolved_base)
                    .map_err(|_| format!("path must stay within the project: {input}"))?;
                candidate = resolved_anc.clone();
                if rest.as_os_str().is_empty() {
                    ".".to_string()
                } else {
                    crate::util::to_slash(rest)
                }
            }
        };
        if must_exist {
            let resolved = eval_symlinks(&candidate).map_err(|why| {
                if why.ends_with("no such file or directory") {
                    format!("no such file or directory: {input}")
                } else {
                    why
                }
            })?;
            if !resolved.starts_with(&resolved_base) {
                return Err(format!("path resolves outside the project: {input}"));
            }
            candidate = resolved;
        }
        Ok((candidate, relative))
    }

    /// The absolute path, relative path, and text of a project file that may be
    /// analyzed.
    pub(super) fn read_file(&self, path: &str) -> Result<(PathBuf, String, String), String> {
        /// Default cap for direct file reads when `budgets.max_file_size` is unset.
        const DEFAULT_MAX_READ_BYTES: u64 = 16 << 20;

        let (absolute, relative) = self.resolve_path(path, true)?;
        // Check the link target too: conf.txt may point at .env.
        let base = eval_symlinks(&self.config.project_path)?;
        let target = absolute
            .strip_prefix(&base)
            .map(crate::util::to_slash)
            .map_err(|_| format!("path resolves outside the project: {path}"))?;
        if is_secret_file(&relative) || is_secret_file(&target) {
            return Err(format!(
                "access denied for sensitive credential/secret file: {relative}"
            ));
        }
        let failed =
            |op: &str, e: std::io::Error| format!("{op} {}: {}", absolute.display(), reason(&e));
        let info = std::fs::metadata(&absolute).map_err(|e| failed("stat", e))?;
        if !info.is_file() {
            return Err(format!("not a regular file: {path}"));
        }
        let limit = self
            .config
            .budgets
            .max_file_size
            .unwrap_or(DEFAULT_MAX_READ_BYTES);
        let data = util::read_regular(&absolute, limit).map_err(|e| failed("open", e))?;
        let text = String::from_utf8(data).unwrap_or_else(|e| super::json::lossy(e.as_bytes()));
        Ok((absolute, relative, text))
    }

    fn syncs(&self) -> MutexGuard<'_, Vec<SyncEvent>> {
        self.syncs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why session memory does not outlive this process, if it does not.
    pub fn unsaved_sessions(&self) -> Option<&str> {
        self.sessions.persist_reason()
    }

    /// Current git branch and working-tree file counts, when inside a git
    /// repository.
    pub fn git_status(&self) -> Option<crate::git::RepoStatus> {
        self.git().and_then(|git| git.get_status().ok())
    }

    pub(super) fn record_sync(&self, event: SyncEvent) {
        let mut syncs = self.syncs();
        syncs.push(event);
        let excess = syncs.len().saturating_sub(SYNC_HISTORY);
        syncs.drain(..excess);
    }

    /// The latest syncs, newest first.
    pub(super) fn recent_syncs(&self, limit: usize) -> Vec<SyncEvent> {
        self.syncs().iter().rev().take(limit).cloned().collect()
    }
}

/// The main language of a project, judged by its manifest files.
pub(super) fn detect_language(project: &Path) -> &'static str {
    const MANIFESTS: [(&str, &str); 10] = [
        ("go.mod", "Go"),
        ("Cargo.toml", "Rust"),
        ("pyproject.toml", "Python"),
        ("requirements.txt", "Python"),
        ("setup.py", "Python"),
        ("tsconfig.json", "TypeScript"),
        ("package.json", "JavaScript"),
        ("pom.xml", "Java"),
        ("build.gradle", "Java"),
        ("Gemfile", "Ruby"),
    ];
    let is_file = |name: &str| std::fs::metadata(project.join(name)).is_ok_and(|m| !m.is_dir());
    if let Some((_, language)) = MANIFESTS.iter().find(|(name, _)| is_file(name)) {
        return language;
    }
    let has_csharp = std::fs::read_dir(project).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".csproj"))
    });
    if has_csharp {
        "C#"
    } else {
        "Unknown"
    }
}

/// Resolves symlinks on the longest existing ancestor of `path` and reattaches
/// any non-existent trailing components, so symlinked workspace roots and
/// escaping ancestor links are caught even for not-yet-created paths.
fn resolve_existing_ancestor(path: &Path) -> Result<PathBuf, String> {
    let mut existing = path;
    let mut suffix = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        match existing.parent() {
            Some(parent) => existing = parent,
            None => break,
        }
    }
    let mut resolved = eval_symlinks(existing)?;
    for part in suffix.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}
