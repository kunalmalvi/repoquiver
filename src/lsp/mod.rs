//! Type-aware references from installed language servers.
//!
//! Language servers can execute code from the project they analyze, so callers
//! must only create a [`Manager`] for projects the user trusts.

mod client;
mod manager;
mod mirror;
mod project;
mod restricted;
mod servers;
mod swift;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::time::Instant;

pub use manager::Manager;

/// Kills every language server of this process, with everything it started, for
/// an exit that cannot wait for them. None can be started afterwards.
pub fn kill_servers() {
    client::kill_all();
}

/// Removes the private directories that earlier runs left in the temporary
/// directory because they were killed.
pub fn remove_stale_directories() {
    mirror::remove_stale(&std::env::temp_dir());
}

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
