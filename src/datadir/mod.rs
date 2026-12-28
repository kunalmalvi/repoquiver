//! The per-project data directory (`.repoquiver`).

pub(crate) mod files;

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};

use crate::{log_info, log_warn};
use files::{io_message, path_error};

/// The directory created inside each indexed project.
pub const NAME: &str = ".repoquiver";

/// Directory names used by earlier versions. An existing legacy directory is
/// renamed to [`NAME`] the first time the server starts.
pub const LEGACY_NAMES: [&str; 2] = [".ai-codebase-brain", ".ai-coder-context"];

const GITIGNORE: &str = "# Created by repoquiver. Holds the local index and session\n\
     # history, which include copies of source code and conversation text.\n*\n";

const LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// Serializes migration within one process. Across processes rename is atomic:
/// one process wins and the others see the new directory.
static MIGRATE: Mutex<()> = Mutex::new(());

/// The data directory of a project, without creating it. When only a legacy
/// directory exists it is moved to the current name. If another server is
/// using the legacy directory, or the move fails, the legacy directory is
/// returned so that nothing breaks and no data is lost.
pub fn path(project: &Path) -> PathBuf {
    let _guard = MIGRATE.lock().unwrap_or_else(|e| e.into_inner());
    let current = project.join(NAME);
    if current.is_dir() {
        return current;
    }
    for name in LEGACY_NAMES {
        let legacy = project.join(name);
        if !legacy.is_dir() {
            continue;
        }
        // Moving the folder while another server is running would break that
        // server's writes, so wait until it has stopped.
        if in_use(&legacy) {
            log_info!(
                "{} is in use by another server; using it in place until that server stops",
                legacy.display()
            );
            return legacy;
        }
        return match fs::rename(&legacy, &current) {
            Ok(()) => {
                log_info!("moved {} to {}", legacy.display(), current.display());
                current
            }
            // Another process may have moved it first.
            Err(_) if current.is_dir() => current,
            Err(error) => {
                log_warn!(
                    "could not move {} to {} ({}); using the old location",
                    legacy.display(),
                    current.display(),
                    io_message(&error)
                );
                legacy
            }
        };
    }
    current
}

/// Whether a server holds its index lock inside `dir`: the Go server locks the
/// Badger `index` directory itself, this one locks a file next to its index.
#[cfg(unix)]
fn in_use(dir: &Path) -> bool {
    [dir.join("index"), dir.join(crate::storage::LOCK_FILE)]
        .iter()
        .any(|target| {
            // A committed link may lead to a device or a pipe, which opening
            // could block on. The servers create neither links nor those.
            let plain = fs::symlink_metadata(target).is_ok_and(|m| m.is_file() || m.is_dir());
            if !plain {
                return false;
            }
            let Ok(file) = File::open(target) else {
                return false;
            };
            match file.try_lock() {
                Ok(()) => {
                    // Unlocking, not just closing, also releases the lock if a
                    // child process is being started right now.
                    let _ = file.unlock();
                    false
                }
                Err(error) => matches!(error, TryLockError::WouldBlock),
            }
        })
}

/// Windows refuses to rename a folder with open files, so the rename fails
/// safely there and the old folder stays in use.
#[cfg(not(unix))]
fn in_use(_dir: &Path) -> bool {
    false
}

/// Creates the data directory (and an optional subdirectory) with owner-only
/// permissions, plus a `.gitignore` that ignores all of it so index data and
/// conversations are never committed by accident. Fails if a symlink would
/// take any of this outside the project.
pub fn ensure(project: &Path, sub: &[&str]) -> Result<PathBuf> {
    let root = path(project);
    let mut dir = root.clone();
    dir.extend(sub);
    refuse_escape(project, &dir)?;
    create_private_dir(&root)?;
    // Best effort: a read-only checkout must not prevent the server from
    // starting. `create_new` never follows an existing link.
    if let Ok(mut file) = files::create_private(&root.join(".gitignore")) {
        let _ = file.write_all(GITIGNORE.as_bytes());
    }
    if !sub.is_empty() {
        create_private_dir(&dir)?;
    }
    Ok(dir)
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(|error| {
        if error.kind() == ErrorKind::AlreadyExists {
            anyhow!("mkdir {}: not a directory", dir.display())
        } else {
            path_error("mkdir", dir, &error)
        }
    })
}

/// Checks every link on the way from the project to `dir`, and every link
/// directly inside `dir`. A repository can commit such a link, and writing
/// through it would change files that do not belong to the project.
fn refuse_escape(project: &Path, dir: &Path) -> Result<()> {
    let real_project = match fs::canonicalize(project) {
        Ok(real) => real,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(path_error("lstat", project, &error)),
    };
    let mut current = project.to_path_buf();
    for part in dir.strip_prefix(project)?.components() {
        current.push(part);
        check_link(&real_project, &current)?;
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(path_error("open", dir, &error)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| path_error("readdirent", dir, &e))?;
        if entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
            check_link(&real_project, &entry.path())?;
        }
    }
    Ok(())
}

fn check_link(real_project: &Path, path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {}
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(path_error("lstat", path, &error)),
    }
    let target = fs::canonicalize(path).map_err(|error| {
        anyhow!(
            "refusing to use {}: broken symlink: {}",
            path.display(),
            io_message(&error)
        )
    })?;
    match target.strip_prefix(real_project) {
        Ok(rel) if !rel.as_os_str().is_empty() => Ok(()),
        _ => bail!(
            "refusing to use {}: it is a symlink to {}, outside the project",
            path.display(),
            target.display()
        ),
    }
}

/// Releases the lock when dropped.
pub struct LockGuard {
    file: File,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        // Closing the file also releases the lock, but not at once on Windows,
        // or while a child process is being started.
        let _ = self.file.unlock();
    }
}

/// An exclusive lock on the file at `path`, creating it if needed, so that
/// separate server and CLI processes update shared files in turn. The operating
/// system drops the lock if the holder exits. Waits at most ten seconds.
pub fn lock(path: &Path) -> Result<LockGuard> {
    lock_within(path, LOCK_TIMEOUT)
}

/// As [`lock`], without waiting for a holder.
pub(crate) fn try_lock(path: &Path) -> Result<LockGuard> {
    lock_within(path, Duration::ZERO)
}

fn lock_within(path: &Path, timeout: Duration) -> Result<LockGuard> {
    let file = open_lock_file(path)
        .map_err(|error| anyhow!("open lock file: {}", path_error("open", path, &error)))?;
    let deadline = Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(LockGuard { file }),
            Err(TryLockError::WouldBlock) if Instant::now() <= deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::WouldBlock) => {
                bail!(
                    "lock {}: another process has held it for {timeout:?}",
                    path.display()
                )
            }
            Err(TryLockError::Error(error)) => {
                bail!("lock {}: {}", path.display(), io_message(&error))
            }
        }
    }
}

/// Opens (creating if needed, never truncating) a file used only for locking.
pub(crate) fn open_lock_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

#[cfg(test)]
mod tests;
