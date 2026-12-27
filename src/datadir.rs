//! The per-project data directory. Signatures only until ported.

use std::path::{Path, PathBuf};

use anyhow::Result;

pub const NAME: &str = ".repoquiver";

pub fn path(project: &Path) -> PathBuf {
    project.join(NAME)
}

pub fn ensure(project: &Path, sub: &[&str]) -> Result<PathBuf> {
    let mut dir = path(project);
    dir.extend(sub);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Releases the lock when dropped.
pub struct LockGuard {
    _file: std::fs::File,
}

/// An exclusive cross-process lock on the file at `path`.
pub fn lock(path: &Path) -> Result<LockGuard> {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
    file.lock()?;
    Ok(LockGuard { _file: file })
}
