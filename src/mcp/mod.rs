//! The Model Context Protocol server: 36 tools, 5 resources, and 3 prompts
//! over stdio.

mod args;
mod handlers;
mod json;
mod prompts;
mod protocol;
mod resources;
mod runtime;
mod schema;
mod server;
#[cfg(test)]
mod tests;
mod tools;

use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};

pub use args::Args;
pub use prompts::NAMES as PROMPT_NAMES;
pub use resources::URIS as RESOURCE_URIS;
pub use runtime::Runtime;
pub use server::serve;
pub use tools::CORE_TOOLS;

use crate::log_error;

/// The name the server gives in `initialize`.
pub const SERVER_NAME: &str = "RepoQuiver";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Sent to clients during initialization to guide AI coding harnesses on how
/// to use the server without being asked.
pub const INSTRUCTIONS: &str = "RepoQuiver is a local-first index of this codebase (Go, JS/TS, Python, Rust, Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL). It stays current by itself: use it without asking the user to index or refresh.

Workflow:
- First turn in a repository: get_harness_brief (or resource repoquiver://brief) for the architecture map, session notes and git state.
- Each task: get_task_context(task, file_path) before reading files by hand.
- To locate code: find_symbol, find_references, search_codebase (words, globs, regex) or semantic_search (topics).
- Before changing shared code: analyze_impact(file_path, symbol).
- After editing: sync_after_edit(files, summary) for checks, import cycles, affected tests and a note for later sessions.

Token counts are estimates. Findings are heuristics, not a substitute for tests or SAST. Paths must stay inside the project, and credential files (.env, private keys) are excluded.";

/// Keeps any single response to roughly 25k tokens.
const MAX_OUTPUT_CHARS: usize = 100_000;

/// What a tool replies: text, possibly describing a failure.
#[derive(Clone, Debug)]
pub struct ToolResult {
    pub text: String,
    pub is_error: bool,
}

impl ToolResult {
    fn text(text: impl Into<String>) -> Self {
        ToolResult {
            text: cap_output(text.into(), MAX_OUTPUT_CHARS, ""),
            is_error: false,
        }
    }

    fn error(message: impl Into<String>) -> Self {
        ToolResult {
            text: message.into(),
            is_error: true,
        }
    }
}

/// Cuts output past `limit` characters and says so.
fn cap_output(text: String, limit: usize, hint: &str) -> String {
    let Some((end, _)) = text.char_indices().nth(limit) else {
        return text;
    };
    let total = limit + text[end..].chars().count();
    let mut notice = format!("\n\n[output truncated: showing {limit} of {total} characters");
    if !hint.is_empty() {
        notice.push_str("; ");
        notice.push_str(hint);
    }
    format!("{}{notice}]", &text[..end])
}

fn panic_message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic")
}

/// Turns a panic in a tool into its error reply.
fn guarded(name: &str, tool: impl FnOnce() -> ToolResult) -> ToolResult {
    catch_unwind(AssertUnwindSafe(tool)).unwrap_or_else(|panic| {
        let why = panic_message(panic.as_ref());
        log_error!("panic in {name}: {why}");
        ToolResult::error(format!("internal error in {name}: {why}"))
    })
}

/// The registered tool names in registration order.
pub fn tool_names() -> [&'static str; 36] {
    std::array::from_fn(|at| tools::TOOLS[at].name)
}

impl Runtime {
    /// What the edit of `file` (absolute, or relative to the project) means for
    /// the rest of it, after a `sync_after_edit`. Empty when there is nothing
    /// to act on or the file is outside the project. It never panics.
    pub fn edit_notes(&self, file: &str) -> String {
        let Ok((_, relative)) = self.resolve_path(file, false) else {
            return String::new();
        };
        guarded("edit_notes", || {
            ToolResult::text(handlers::review::edit_notes(self, &relative))
        })
        .text
    }

    /// `text`, followed by a note when the index does not hold every file.
    fn noting_truncation(&self, mut text: String) -> String {
        let note = self.indexer.truncation_note();
        if !note.is_empty() {
            text.truncate(text.trim_end().len());
            text.push_str("\n\n");
            text.push_str(&note);
        }
        text
    }

    /// Runs a tool. It never panics.
    pub fn call_tool(&self, name: &str, args: &Args) -> ToolResult {
        match tools::TOOLS.iter().find(|t| t.name == name) {
            Some(tool) => {
                let mut result = guarded(name, || (tool.handler)(self, args));
                if tools::INDEX_QUERIES.contains(&name) {
                    result.text = self.noting_truncation(result.text);
                }
                result.text.push_str(&tool.ignored(args));
                result
            }
            None => ToolResult::error(tools::not_found(name)),
        }
    }
}
