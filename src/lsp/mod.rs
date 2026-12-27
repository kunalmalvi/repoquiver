//! Type-aware references from installed language servers. Types only until
//! ported.

use std::collections::HashMap;
use std::time::Instant;

/// A place in a project file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Position {
    /// Slash-separated, relative to the project root.
    pub path: String,
    /// 1-based.
    pub line: usize,
    /// 0-based byte offset in the line.
    pub column: usize,
    /// In a query, the identifier expected at this position.
    pub name: String,
}

/// Answers reference queries with language knowledge.
pub trait ReferenceProvider: Send + Sync {
    /// The server for a parser language key. `Ok(None)` when the language has
    /// none; `Err` says why a supported server cannot be used.
    fn server(&self, language: &str) -> Result<Option<String>, String>;

    /// Usages of the identifier at `at`, without its declaration. `files` maps
    /// project source paths to content hashes.
    fn references(
        &self,
        language: &str,
        at: &Position,
        files: &HashMap<String, String>,
        deadline: Instant,
    ) -> anyhow::Result<Vec<Position>>;
}
