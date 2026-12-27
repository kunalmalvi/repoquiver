//! Persists the index between runs.
//!
//! The index is one file, `.repoquiver/index.bin`: a magic number, a format
//! version, then the gzipped JSON of all file snapshots. It is replaced
//! atomically, and `index.lock` stays locked while the storage is open so that
//! only one server writes it. The Badger `index/` directory of earlier versions
//! is left alone.

use std::fs::{self, File, TryLockError};
use std::io::{BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Result};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;

use crate::datadir;
use crate::datadir::files::{create_private, io_message, path_error, rename_with_retry};
use crate::model::FileSnapshot;

const INDEX_FILE: &str = "index.bin";
const TEMP_FILE: &str = "index.bin.tmp";
pub(crate) const LOCK_FILE: &str = "index.lock";

const MAGIC: &[u8; 4] = b"RQIX";
/// Raise this when the stored layout changes; older files are then ignored and
/// the project is indexed again.
const FORMAT_VERSION: u32 = 1;

pub trait Storage: Send + Sync {
    /// Replaces everything stored with these files.
    fn save(&self, files: &[Arc<FileSnapshot>]) -> Result<()>;
    fn load(&self) -> Result<Vec<FileSnapshot>>;
    /// Whether saved files survive a restart.
    fn persistent(&self) -> bool;
}

/// Used when the on-disk index is unavailable, and in tests.
#[derive(Default)]
pub struct MemoryStorage {
    files: Mutex<Vec<Arc<FileSnapshot>>>,
}

impl Storage for MemoryStorage {
    fn save(&self, files: &[Arc<FileSnapshot>]) -> Result<()> {
        *self.files.lock().unwrap_or_else(|e| e.into_inner()) = files.to_vec();
        Ok(())
    }

    fn load(&self) -> Result<Vec<FileSnapshot>> {
        let files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        Ok(files.iter().map(|f| (**f).clone()).collect())
    }

    fn persistent(&self) -> bool {
        false
    }
}

/// The on-disk index of one project. Dropping it releases the lock.
pub struct DiskStorage {
    dir: PathBuf,
    writing: Mutex<()>,
    lock: File,
}

impl Drop for DiskStorage {
    fn drop(&mut self) {
        // As for `datadir::LockGuard`: release now, not when the last copy of
        // the handle goes away.
        let _ = self.lock.unlock();
    }
}

impl DiskStorage {
    /// Fails when the data directory is unusable or another server holds the
    /// index.
    pub fn open(project: &Path) -> Result<Self> {
        let dir = datadir::ensure(project, &[])
            .map_err(|error| anyhow!("failed to create storage dir: {error}"))?;
        let lock_path = dir.join(LOCK_FILE);
        let lock = datadir::open_lock_file(&lock_path).map_err(|error| {
            anyhow!(
                "failed to open index database: {}",
                path_error("open", &lock_path, &error)
            )
        })?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => bail!(
                "failed to open index database: Cannot acquire lock on \"{}\".  Another process \
                 is using this index. err: resource temporarily unavailable",
                lock_path.display()
            ),
            Err(TryLockError::Error(error)) => bail!(
                "failed to open index database: Cannot acquire lock on \"{}\". err: {}",
                lock_path.display(),
                io_message(&error)
            ),
        }
        // Left behind if a server died while saving.
        let _ = fs::remove_file(dir.join(TEMP_FILE));
        Ok(Self {
            dir,
            writing: Mutex::new(()),
            lock,
        })
    }

    fn write_temp(temp: &Path, files: &[&FileSnapshot]) -> Result<()> {
        let mut file = create_private(temp)?;
        file.write_all(MAGIC)?;
        file.write_all(&FORMAT_VERSION.to_le_bytes())?;
        let mut out = BufWriter::new(GzEncoder::new(file, Compression::fast()));
        serde_json::to_writer(&mut out, files)?;
        let encoder = out.into_inner().map_err(|e| e.into_error())?;
        encoder.finish()?.sync_all()?;
        Ok(())
    }
}

impl Storage for DiskStorage {
    fn save(&self, files: &[Arc<FileSnapshot>]) -> Result<()> {
        let mut sorted: Vec<&FileSnapshot> = files.iter().map(Arc::as_ref).collect();
        sorted.sort_by(|a, b| a.path.cmp(&b.path));

        let _guard = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let temp = self.dir.join(TEMP_FILE);
        let _ = fs::remove_file(&temp);
        let saved = Self::write_temp(&temp, &sorted).and_then(|()| {
            rename_with_retry(&temp, &self.dir.join(INDEX_FILE)).map_err(Into::into)
        });
        if saved.is_err() {
            let _ = fs::remove_file(&temp);
        }
        saved.map_err(|error| anyhow!("failed to write graph data: {error}"))
    }

    /// Nothing saved yet is an empty list. A damaged file, or one in another
    /// format, is an error the caller can log before indexing again.
    fn load(&self) -> Result<Vec<FileSnapshot>> {
        let path = self.dir.join(INDEX_FILE);
        let data = match fs::read(&path) {
            Ok(data) => data,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(path_error("open", &path, &error)),
        };
        let Some((header, body)) = data.split_first_chunk::<8>() else {
            bail!("failed to load graph data: {} is truncated", path.display());
        };
        let (magic, version) = header.split_at(MAGIC.len());
        if magic != MAGIC {
            bail!(
                "failed to load graph data: {} is not an index file",
                path.display()
            );
        }
        if version != FORMAT_VERSION.to_le_bytes() {
            let version = u32::from_le_bytes(version.try_into()?);
            bail!("unsupported graph snapshot version {version}");
        }
        let mut json = Vec::new();
        GzDecoder::new(body)
            .read_to_end(&mut json)
            .map_err(|error| anyhow!("failed to decompress graph entry: {error}"))?;
        let mut files: Vec<FileSnapshot> = serde_json::from_slice(&json)
            .map_err(|error| anyhow!("failed to decode graph entry: {error}"))?;
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    fn persistent(&self) -> bool {
        true
    }
}

/// Opens the project's on-disk index. When that is not possible (most often
/// because another server holds its lock) it returns memory storage together
/// with the reason.
pub fn open(project: &Path) -> (Box<dyn Storage>, Option<String>) {
    match DiskStorage::open(project) {
        Ok(storage) => (Box::new(storage), None),
        Err(error) => (Box::new(MemoryStorage::default()), Some(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(path: &str, content: &str) -> Arc<FileSnapshot> {
        Arc::new(FileSnapshot {
            path: path.to_string(),
            language: "go".to_string(),
            content: content.to_string(),
            relationships_resolved: true,
            mod_time: 1_700_000_000_123_456_789,
            non_code: vec![0, 4],
            ..FileSnapshot::default()
        })
    }

    #[test]
    fn saving_replaces_what_was_stored() {
        let project = tempfile::tempdir().unwrap();
        {
            let store = DiskStorage::open(project.path()).unwrap();
            assert!(store.persistent());
            assert!(store.load().unwrap().is_empty());
            store
                .save(&[snapshot("b.go", "package b"), snapshot("a.go", "package a")])
                .unwrap();
            assert_eq!(store.load().unwrap()[0].path, "a.go");
            store.save(&[snapshot("c.go", "package c <é>")]).unwrap();
        }
        let reopened = DiskStorage::open(project.path()).unwrap();
        let files = reopened.load().unwrap();
        assert_eq!(files, vec![(*snapshot("c.go", "package c <é>")).clone()]);
        let dir = project.path().join(".repoquiver");
        assert!(!dir.join(TEMP_FILE).exists());
        assert!(
            !dir.join("index").exists(),
            "the Badger directory is not ours"
        );
    }

    #[test]
    fn open_falls_back_to_memory_when_locked() {
        let project = tempfile::tempdir().unwrap();
        let (holder, reason) = open(project.path());
        assert!(holder.persistent() && reason.is_none(), "{reason:?}");

        let (second, reason) = open(project.path());
        assert!(!second.persistent());
        let reason = reason.unwrap();
        assert!(
            reason.starts_with("failed to open index database: Cannot acquire lock on \"")
                && reason.ends_with(
                    "index.lock\".  Another process is using this index. err: resource \
                     temporarily unavailable"
                ),
            "{reason}"
        );
        second.save(&[snapshot("a.go", "x")]).unwrap();
        assert_eq!(second.load().unwrap().len(), 1);

        drop(holder);
        assert!(open(project.path()).0.persistent());
    }

    #[test]
    fn damaged_files_are_reported_and_then_overwritten() {
        let project = tempfile::tempdir().unwrap();
        let store = DiskStorage::open(project.path()).unwrap();
        store
            .save(&[snapshot("a.go", &"package a\n".repeat(100))])
            .unwrap();
        let path = project.path().join(".repoquiver").join(INDEX_FILE);
        let good = fs::read(&path).unwrap();

        let mut other_version = good.clone();
        other_version[4] = 99;
        let mut flipped = good.clone();
        flipped[good.len() / 2] ^= 0xff;
        let damaged = [
            Vec::new(),
            good[..3].to_vec(),
            good[..8].to_vec(),
            good[..good.len() / 2].to_vec(),
            good[..good.len() - 1].to_vec(),
            b"not an index file at all".to_vec(),
            flipped,
            other_version,
        ];
        for data in damaged {
            fs::write(&path, &data).unwrap();
            assert!(store.load().is_err(), "accepted {} bytes", data.len());
        }
        store.save(&[snapshot("b.go", "package b")]).unwrap();
        assert_eq!(store.load().unwrap()[0].path, "b.go");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_data_directory_outside_the_project_degrades() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), project.path().join(".repoquiver")).unwrap();
        let (store, reason) = open(project.path());
        assert!(!store.persistent());
        let reason = reason.unwrap();
        assert!(
            reason.starts_with("failed to create storage dir: refusing to use "),
            "{reason}"
        );
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}
