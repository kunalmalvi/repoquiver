//! The in-memory file graph. Snapshots are shared, never copied, so readers can
//! keep them after the lock is released.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::model::FileSnapshot;

#[derive(Default, Clone)]
pub struct Graph {
    files: BTreeMap<String, Arc<FileSnapshot>>,
}

impl Graph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_files(files: impl IntoIterator<Item = FileSnapshot>) -> Self {
        let mut graph = Self::new();
        for file in files {
            graph.upsert(file);
        }
        graph
    }

    pub fn upsert(&mut self, file: FileSnapshot) {
        self.files.insert(file.path.clone(), Arc::new(file));
    }

    pub fn remove(&mut self, path: &str) {
        self.files.remove(path);
    }

    pub fn get(&self, path: &str) -> Option<Arc<FileSnapshot>> {
        self.files.get(path).cloned()
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Every file, in path order.
    pub fn files(&self) -> Vec<Arc<FileSnapshot>> {
        self.files.values().cloned().collect()
    }

    /// Resolved local dependencies, or the raw imports before resolution.
    pub fn dependencies(&self, path: &str) -> Vec<String> {
        match self.files.get(path) {
            Some(f) if f.relationships_resolved => f.resolved_imports.clone(),
            Some(f) => f.imports.clone(),
            None => Vec::new(),
        }
    }

    /// Replaces the resolved dependencies of every file.
    pub fn set_resolved(&mut self, resolved: &BTreeMap<String, Vec<String>>) {
        for (path, file) in self.files.iter_mut() {
            let next = resolved.get(path).cloned().unwrap_or_default();
            if !file.relationships_resolved || file.resolved_imports != next {
                let file = Arc::make_mut(file);
                file.resolved_imports = next;
                file.relationships_resolved = true;
            }
        }
    }
}
