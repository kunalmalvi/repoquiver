//! A small history of the projects this server has worked on. It lives in a
//! user-level directory shared by every server process, so one project's server
//! can list the others.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

use crate::datadir::files::{
    create_private, go_json, go_time, go_time_opt, io_message, now, null_default, path_error,
    write_atomic, zero_time,
};
use crate::util;

const FILE_VERSION: i64 = 1;
/// Waiters are not served in turn, so this covers many writers on a slow disk.
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
/// A lock file older than this was left by a crashed process.
const STALE_LOCK: Duration = Duration::from_secs(15);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Project {
    #[serde(deserialize_with = "null_default")]
    pub path: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub language: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub last_work: String,
    #[serde(deserialize_with = "null_default")]
    pub session_count: usize,
    #[serde(with = "go_time_opt")]
    pub last_session: Option<DateTime<FixedOffset>>,
    #[serde(with = "go_time_opt")]
    pub last_indexed: Option<DateTime<FixedOffset>>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "is_zero")]
    pub indexed_files: usize,
    #[serde(with = "go_time")]
    pub updated_at: DateTime<FixedOffset>,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl Default for Project {
    fn default() -> Self {
        Self {
            path: String::new(),
            name: String::new(),
            language: String::new(),
            last_work: String::new(),
            session_count: 0,
            last_session: None,
            last_indexed: None,
            indexed_files: 0,
            updated_at: zero_time(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DiskIndex {
    #[serde(deserialize_with = "null_default")]
    version: i64,
    #[serde(deserialize_with = "null_default")]
    projects: Vec<Option<Project>>,
}

#[derive(Serialize)]
struct DiskIndexRef<'a> {
    version: i64,
    projects: Vec<&'a Project>,
}

/// Projects by path.
type Projects = BTreeMap<String, Project>;

/// Safe for concurrent use within a process and across processes: every write
/// re-reads the file under a lock and replaces it atomically.
pub struct Index {
    writing: Mutex<()>,
    file_path: PathBuf,
    lock_path: PathBuf,
}

/// Removes the lock file when dropped.
struct LockFile<'a>(&'a Path);

impl Drop for LockFile<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

/// The user-level history directory.
pub fn default_dir() -> Result<PathBuf> {
    default_dir_from(|name| std::env::var_os(name).map(PathBuf::from))
}

fn default_dir_from(env: impl Fn(&str) -> Option<PathBuf>) -> Result<PathBuf> {
    let var = |name: &str| env(name).filter(|value| !value.as_os_str().is_empty());
    let (home_name, home_missing) = if cfg!(windows) {
        ("USERPROFILE", "%userprofile% is not defined")
    } else {
        ("HOME", "$HOME is not defined")
    };
    // Go's os.UserConfigDir.
    let config = if cfg!(windows) {
        var("AppData").ok_or("%AppData% is not defined")
    } else if cfg!(target_os = "macos") {
        var("HOME")
            .map(|home| home.join("Library/Application Support"))
            .ok_or("$HOME is not defined")
    } else {
        match var("XDG_CONFIG_HOME") {
            Some(dir) if dir.is_absolute() => Ok(dir),
            Some(_) => Err("path in $XDG_CONFIG_HOME is relative"),
            None => var("HOME")
                .map(|home| home.join(".config"))
                .ok_or("neither $XDG_CONFIG_HOME nor $HOME are defined"),
        }
    };
    let base = config.or_else(|reason| {
        var(home_name)
            .map(|home| home.join(".config"))
            .ok_or_else(|| {
                anyhow!("cannot determine a history directory: {reason} ({home_missing})")
            })
    })?;
    Ok(base.join("repoquiver"))
}

impl Index {
    /// Fails when the directory cannot be created or the history file cannot be
    /// read, so that a damaged file is not overwritten.
    pub fn new(storage_dir: impl AsRef<Path>) -> Result<Self> {
        let dir = storage_dir.as_ref();
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(dir).map_err(|error| {
            anyhow!(
                "failed to create project history directory: {}",
                path_error("mkdir", dir, &error)
            )
        })?;
        let index = Self {
            writing: Mutex::new(()),
            file_path: dir.join("projects.json"),
            lock_path: dir.join("projects.lock"),
        };
        index.read()?;
        Ok(index)
    }

    /// Records a project and, optionally, a note about recent work. Empty
    /// arguments leave the stored values alone.
    pub fn register_project(&self, path: &str, language: &str, last_work: &str) -> Result<()> {
        self.update(path, language, |project| {
            if !last_work.is_empty() {
                project.last_work = util::take_chars(last_work, 500).to_string();
            }
        })
    }

    /// Records a completed index of the project.
    pub fn record_index(&self, path: &str, language: &str, files: usize) -> Result<()> {
        self.update(path, language, |project| {
            project.last_indexed = Some(now());
            project.indexed_files = files;
        })
    }

    /// Increments the project's session count.
    pub fn record_session(&self, path: &str, language: &str) -> Result<()> {
        self.update(path, language, |project| {
            project.session_count = project.session_count.saturating_add(1);
            project.last_session = Some(now());
        })
    }

    /// The most recently active projects.
    pub fn get_recent_projects(&self, limit: usize) -> Vec<Project> {
        let Ok(projects) = self.read() else {
            return Vec::new();
        };
        let mut list = by_activity(projects.into_values());
        list.truncate(limit);
        list
    }

    /// Projects whose name, path, language or last work contains `query`,
    /// ignoring case.
    pub fn search_projects(&self, query: &str) -> Vec<Project> {
        let query = query.trim().to_lowercase();
        let Ok(projects) = self.read() else {
            return Vec::new();
        };
        if query.is_empty() {
            return Vec::new();
        }
        by_activity(projects.into_values().filter(|p| {
            [p.name.as_str(), &p.path, &p.language, &p.last_work]
                .join(" ")
                .to_lowercase()
                .contains(&query)
        }))
    }

    pub fn get_project(&self, path: &str) -> Option<Project> {
        let path = normalize_path(path).ok()?;
        self.read().ok()?.remove(&path)
    }

    fn update(&self, path: &str, language: &str, change: impl FnOnce(&mut Project)) -> Result<()> {
        let path = normalize_path(path)?;
        let _guard = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let _lock = self.lock()?;

        let mut projects = self.read()?;
        let project = projects.entry(path).or_insert_with_key(|path| Project {
            path: path.clone(),
            name: project_name(path),
            ..Project::default()
        });
        if !language.is_empty() {
            project.language = language.to_string();
        }
        change(project);
        project.updated_at = now();
        self.write(&projects)
    }

    /// Takes a cross-process lock by exclusively creating a file, as the Go
    /// server does.
    fn lock(&self) -> Result<LockFile<'_>> {
        let path = &self.lock_path;
        let deadline = Instant::now() + LOCK_TIMEOUT;
        loop {
            let error = match create_private(path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}", std::process::id());
                    return Ok(LockFile(path));
                }
                Err(error) => error,
            };
            // On Windows, creating a file that another process is deleting is
            // "access denied" rather than "exists"; both mean busy.
            if !matches!(
                error.kind(),
                ErrorKind::AlreadyExists | ErrorKind::PermissionDenied
            ) {
                bail!(
                    "failed to lock project history: {}",
                    path_error("open", path, &error)
                );
            }
            // One that cannot be removed counts against the deadline.
            if is_stale(path) && fs::remove_file(path).is_ok() {
                continue;
            }
            if Instant::now() > deadline {
                bail!(
                    "timed out waiting for the project history lock {}: open {}: {}",
                    path.display(),
                    path.display(),
                    io_message(&error)
                );
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn read(&self) -> Result<Projects> {
        let data = match fs::read(&self.file_path) {
            Ok(data) => data,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Projects::new()),
            Err(error) => bail!(
                "failed to read project history: {}",
                path_error("open", &self.file_path, &error)
            ),
        };
        if String::from_utf8_lossy(&data).trim().is_empty() {
            return Ok(Projects::new());
        }
        let disk: DiskIndex = serde_json::from_slice(&data).map_err(|error| {
            anyhow!(
                "failed to decode project history {}: {error}",
                self.file_path.display()
            )
        })?;
        if disk.version != FILE_VERSION {
            bail!("unsupported project history version {}", disk.version);
        }
        Ok(disk
            .projects
            .into_iter()
            .flatten()
            .filter(|project| !project.path.is_empty())
            .map(|project| (project.path.clone(), project))
            .collect())
    }

    fn write(&self, projects: &Projects) -> Result<()> {
        let disk = DiskIndexRef {
            version: FILE_VERSION,
            projects: projects.values().collect(),
        };
        write_atomic(&self.file_path, ".projects-", go_json(&disk)?.as_bytes())
    }
}

fn is_stale(lock: &Path) -> bool {
    let modified = fs::metadata(lock).and_then(|meta| meta.modified());
    modified.is_ok_and(|at| {
        SystemTime::now()
            .duration_since(at)
            .is_ok_and(|age| age > STALE_LOCK)
    })
}

/// The absolute, lexically cleaned form of a path.
fn normalize_path(path: &str) -> Result<String> {
    if path.trim().is_empty() {
        bail!("project path is required");
    }
    let mut absolute = PathBuf::from(path);
    if !absolute.is_absolute() {
        absolute = std::env::current_dir()?.join(absolute);
    }
    let mut cleaned = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            // At the root there is nothing to remove.
            Component::ParentDir => {
                cleaned.pop();
            }
            other => cleaned.push(other),
        }
    }
    Ok(cleaned.to_string_lossy().into_owned())
}

fn project_name(path: &str) -> String {
    match Path::new(path).file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.to_string(),
    }
}

fn last_activity(project: &Project) -> DateTime<FixedOffset> {
    [project.last_session, project.last_indexed]
        .into_iter()
        .flatten()
        .fold(project.updated_at, Ord::max)
}

fn by_activity(projects: impl Iterator<Item = Project>) -> Vec<Project> {
    let mut list: Vec<Project> = projects.collect();
    list.sort_by(|a, b| {
        last_activity(b)
            .cmp(&last_activity(a))
            .then_with(|| a.path.cmp(&b.path))
    });
    list
}

#[cfg(test)]
mod tests;
