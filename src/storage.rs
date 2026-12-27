//! Persists the index between runs.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Result;

use crate::model::FileSnapshot;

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

/// Opens the project's on-disk index. When that is not possible (most often
/// because another server holds its lock) it returns memory storage together
/// with the reason.
pub fn open(_project: &Path) -> (Box<dyn Storage>, Option<String>) {
    // Disk storage is implemented by the storage port.
    (Box::new(MemoryStorage::default()), Some("disk storage is not implemented yet".to_string()))
}
