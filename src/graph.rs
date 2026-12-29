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

    /// Replaces the resolved dependencies of every file. True when any of them
    /// is not what it was.
    pub fn set_resolved(&mut self, mut resolved: Resolution) -> bool {
        let mut changed = false;
        for (path, file) in self.files.iter_mut() {
            let imports = resolved.imports.remove(path).unwrap_or_default();
            let weak = resolved.weak.remove(path).unwrap_or_default();
            let star_sources = resolved.star_sources.remove(path).unwrap_or_default();
            if !file.relationships_resolved
                || file.resolved_imports != imports
                || file.weak_imports != weak
                || file.star_sources != star_sources
            {
                let file = Arc::make_mut(file);
                file.resolved_imports = imports;
                file.weak_imports = weak;
                file.star_sources = star_sources;
                file.relationships_resolved = true;
                changed = true;
            }
        }
        changed
    }
}

/// What resolving found, by file path. Files without an entry have nothing.
#[derive(Default, Debug)]
pub struct Resolution {
    /// The local files each file depends on, sorted.
    pub imports: BTreeMap<String, Vec<String>>,
    /// The positions in `imports` of those that cannot be part of an import
    /// cycle.
    pub weak: BTreeMap<String, Vec<u32>>,
    /// The files behind each file's `star_exports`, "" where unresolved.
    pub star_sources: BTreeMap<String, Vec<String>>,
}
