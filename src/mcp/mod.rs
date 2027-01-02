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
- To locate code: find_symbol, find_references (filterable by kind=call|import|reference), search_codebase (words, globs, regex) or semantic_search (topics).
- Before changing shared code: analyze_impact(file_path, symbol, direction=callers|callees|both).
- After editing: sync_after_edit(files, summary) and review_changes() for breaking changes, import cycles, heuristic checks, affected tests and a note for later sessions.

Token counts are estimates. Findings are heuristics, not a substitute for tests or SAST. Usages come from static analysis: a likely one is inferred from names, and finding none is not proof that nothing uses a symbol. Paths must stay inside the project, and credential files (.env, private keys) are excluded.";

/// Keeps a response to roughly 25k tokens, the most some clients accept, unless
/// the call says how much it wants.
const MAX_OUTPUT_CHARS: usize = 100_000;
/// The arguments that say so.
const SIZE_ARGUMENTS: [&str; 4] = ["limit", "max_files", "max_tokens", "end_line"];

/// The tools that answer from the index, whose replies say when it does not
/// hold everything. `index_project` words that itself.
const INDEX_QUERIES: [&str; 15] = [
    "analyze_impact",
    "find_references",
    "find_symbol",
    "get_code_hotspots",
    "get_file_context",
    "get_harness_brief",
    "get_project_graph",
    "get_related_files",
    "get_repo_map",
    "get_task_context",
    "get_token_stats",
    "review_changes",
    "search_codebase",
    "semantic_search",
    "sync_after_edit",
];

/// What a tool replies: text, possibly describing a failure.
#[derive(Clone, Debug)]
pub struct ToolResult {
    pub text: String,
    pub is_error: bool,
}

impl ToolResult {
    fn text(text: impl Into<String>) -> Self {
        ToolResult {
            text: text.into(),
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

/// The schema type ("string", "number", "boolean") of `param` on `tool`, if known.
pub fn tool_param_kind(tool: &str, param: &str) -> Option<&'static str> {
    tools::param_kind(tool, param)
}

/// Whether `param` on `tool` accepts a JSON array of strings as well as a string.
pub fn tool_param_accepts_list(tool: &str, param: &str) -> bool {
    tools::param_accepts_list(tool, param)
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

    /// Runs a tool. It never panics.
    pub fn call_tool(&self, name: &str, args: &Args) -> ToolResult {
        match tools::TOOLS.iter().find(|t| t.name == name) {
            Some(tool) => {
                let mut result = guarded(name, || (tool.handler)(self, args));
                let sized = SIZE_ARGUMENTS
                    .iter()
                    .any(|key| tool.has_param(key) && args.get(*key).is_some_and(|v| !v.is_null()));
                if !sized {
                    let hint = "narrow it, or pass limit or max_tokens for all of it";
                    result.text = cap_output(result.text, MAX_OUTPUT_CHARS, hint);
                }
                // After the cut, so that it is never what is cut off.
                if INDEX_QUERIES.contains(&name) {
                    if let Some(note) = self.indexer.incomplete_note() {
                        result.text.truncate(result.text.trim_end().len());
                        result.text.push_str("\n\n");
                        result.text.push_str(&note);
                    }
                }
                result.text.push_str(&tool.ignored(args));
                result
            }
            None => ToolResult::error(tools::not_found(name)),
        }
    }
}
