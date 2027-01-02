//! The three workflow prompts.

use std::fmt::Write;

use super::json::Json;
use crate::util::quote;

/// The prompt names in the order they are registered.
pub const NAMES: [&str; 3] = ["autonomous-start", "safe-change-workflow", "post-edit-sync"];

struct Argument {
    name: &'static str,
    description: &'static str,
    required: bool,
}

struct Prompt {
    name: &'static str,
    description: &'static str,
    arguments: &'static [Argument],
}

const fn optional(name: &'static str, description: &'static str) -> Argument {
    Argument {
        name,
        description,
        required: false,
    }
}

/// Sorted by name, the order clients are given.
const PROMPTS: [Prompt; 3] = [
    Prompt {
        name: "autonomous-start",
        description: "Orient in a repository using RepoQuiver's architecture brief and task context packer before reading raw files.",
        arguments: &[optional("task", "Optional development task description to focus context retrieval")],
    },
    Prompt {
        name: "post-edit-sync",
        description: "Run post-edit incremental synchronization, heuristic checks of the touched files, import-cycle checks, and session memory recording.",
        arguments: &[
            optional("files", "Optional comma-separated modified file paths"),
            optional("summary", "Short summary of the completed change"),
        ],
    },
    Prompt {
        name: "safe-change-workflow",
        description: "Inspect blast radius, transitive dependents, symbol references, and affected tests before modifying a file or symbol.",
        arguments: &[
            Argument {
                name: "file_path",
                description: "Target file path relative to the repository root",
                required: true,
            },
            optional("symbol", "Optional symbol name inside file_path to trace callers"),
        ],
    },
];

/// The `prompts/list` entries with their sort names.
pub(super) fn listing() -> Vec<(&'static str, Json)> {
    let argument = |a: &Argument| {
        let mut members = vec![
            ("name".to_string(), a.name.into()),
            ("description".to_string(), a.description.into()),
        ];
        if a.required {
            members.push(("required".to_string(), true.into()));
        }
        Json::Object(members)
    };
    PROMPTS
        .iter()
        .map(|p| {
            let entry = Json::object([
                ("name", p.name.into()),
                ("description", p.description.into()),
                (
                    "arguments",
                    Json::Array(p.arguments.iter().map(argument).collect()),
                ),
            ]);
            (p.name, entry)
        })
        .collect()
}

/// The description and message of a prompt. `argument` returns "" for one not
/// given.
pub(super) fn render<'a>(
    name: &str,
    argument: impl Fn(&str) -> &'a str,
) -> Option<(&'static str, String)> {
    let argument = |name: &str| argument(name).trim();
    match name {
        "autonomous-start" => Some((
            "RepoQuiver repository orientation workflow",
            start(argument("task")),
        )),
        "safe-change-workflow" => Some((
            "RepoQuiver safe-change blast-radius workflow",
            safe_change(argument("file_path"), argument("symbol")),
        )),
        "post-edit-sync" => Some((
            "RepoQuiver post-edit synchronization workflow",
            post_edit(argument("files"), argument("summary")),
        )),
        _ => None,
    }
}

fn start(task: &str) -> String {
    let mut body = String::from("Start this coding session using RepoQuiver codebase intelligence:\n1. Call `get_harness_brief()` (or read `repoquiver://brief`) to load the repository architecture map, git status, storage health, and recent session notes.\n");
    if task.is_empty() {
        body.push_str("2. Call `get_task_context(task=...)` once the task goal is clear instead of scanning directories manually.\n");
    } else {
        let _ = writeln!(body, "2. Call `get_task_context(task={})` to gather a token-budgeted context pack for this task before reading raw files.", quote(task));
    }
    body.push_str(
        "3. Use `find_symbol` and `find_references` (optionally with `kind=\"call\"`) for exact definitions and callers.\n",
    );
    body.push_str("4. After editing files, run `sync_after_edit(files, summary)` and `review_changes()` to refresh the graph, check breaking changes, import cycles, heuristic alerts, and affected tests, and update project memory.");
    body
}

fn safe_change(file_path: &str, symbol: &str) -> String {
    let file_path = if file_path.is_empty() {
        "<target-file>"
    } else {
        file_path
    };
    let mut body =
        format!("Before modifying `{file_path}`, run RepoQuiver's safe-change workflow:\n");
    let file = quote(file_path);
    if symbol.is_empty() {
        let _ = writeln!(body, "1. Call `analyze_impact(file_path={file}, direction=\"both\")` to inspect upstream callers by hop, downstream callees, affected test files, and importers without a call.");
        let _ = writeln!(body, "2. Call `get_file_context(file_path={file})` to review imports, exports, and recent commits.");
    } else {
        let symbol = quote(symbol);
        let _ = writeln!(body, "1. Call `analyze_impact(file_path={file}, symbol={symbol}, direction=\"both\")` to inspect upstream callers by hop, downstream callees, affected test files, and git co-change coupling.");
        let _ = writeln!(body, "2. Call `find_references(symbol={symbol}, file_path={file}, kind=\"call\")` to inspect call sites before altering signatures.");
    }
    body.push_str("3. Implement the change cleanly, run the affected test suite, and finish by calling `sync_after_edit(files, summary)` and `review_changes()`.");
    body
}

fn post_edit(files: &str, summary: &str) -> String {
    let mut body =
        String::from("Finalize your code changes with RepoQuiver post-edit synchronization:\n");
    // An argument that was not given is not to be passed on as "": the call
    // would then record no word of what changed.
    let files = match files {
        "" => String::new(),
        given => format!("files={}, ", quote(given)),
    };
    let summary = match summary {
        "" => quote("<one line on what you changed>"),
        given => quote(given),
    };
    let _ = writeln!(
        body,
        "1. Call `sync_after_edit({files}summary={summary}, record_memory=true, run_checks=true)`."
    );
    body.push_str("2. Inspect any reported heuristic security/quality alerts or circular local imports and address genuine issues.\n");
    body.push_str(
        "3. Run the recommended affected tests listed by `sync_after_edit` before concluding.",
    );
    body
}
