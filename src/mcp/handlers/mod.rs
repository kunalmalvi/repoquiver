//! One function per tool. Each takes the runtime and the call's arguments.

pub(super) mod analysis;
mod declaration;
pub(super) mod git;
pub(super) mod impact;
pub(super) mod lifecycle;
pub(super) mod navigation;
mod notes;
pub(super) mod projects;
pub(super) mod review;
pub(super) mod sessions;

use std::borrow::Cow;

use super::{Runtime, ToolResult};
use crate::indexer::{limit_query, RemovedSymbol, MAX_DISTINCT_QUERY_WORDS, MAX_QUERY_WORDS};

/// Keeps unrelated same-named matches from crowding out confirmed ones.
const MAX_UNCONFIRMED_SHOWN: usize = 25;

/// The first `limit` characters, marked when there were more.
fn truncate(text: &str, limit: usize) -> std::borrow::Cow<'_, str> {
    let head = crate::util::take_chars(text, limit);
    if head.len() == text.len() {
        text.into()
    } else {
        format!("{head}...").into()
    }
}

/// How much of a shortened query a reply repeats.
const SHORTENED_QUERY_SHOWN: usize = 200;

/// A query as ranked search reads it, how to name it in the reply, and the note
/// saying that part of it was left out, or "".
fn limited_query(query: &str) -> (Cow<'_, str>, String, String) {
    match limit_query(query) {
        Cow::Borrowed(whole) => (whole.into(), whole.to_string(), String::new()),
        Cow::Owned(part) => {
            let shown = truncate(&part, SHORTENED_QUERY_SHOWN).into_owned();
            let note = format!("Note: the query was long and has been shortened: at most {MAX_QUERY_WORDS} words, {MAX_DISTINCT_QUERY_WORDS} of them different (common ones aside), are searched for.\n");
            (part.into(), shown, note)
        }
    }
}

/// The first seven bytes of a commit hash or ref.
fn short_hash(hash: &str) -> std::borrow::Cow<'_, str> {
    match hash.as_bytes().get(..7) {
        Some(head) if hash.len() > 7 => super::json::lossy(head).into(),
        _ => hash.into(),
    }
}

fn git_unavailable(runtime: &Runtime) -> ToolResult {
    ToolResult::error(format!(
        "Git tools are unavailable: {} is not inside a git repository, or git is not installed.",
        runtime.project_path()
    ))
}

/// The places listed that still use a removed symbol.
const USES_PER_SYMBOL: usize = 6;

/// "`name` removed; still referenced in a.py:3".
fn describe_removed(removed: &RemovedSymbol) -> String {
    let (name, uses) = (&removed.name, &removed.uses);
    if uses.is_empty() {
        return format!("`{name}` removed; no remaining references found");
    }
    let places: Vec<String> = uses
        .iter()
        .take(USES_PER_SYMBOL)
        .map(|(path, line)| format!("{path}:{line}"))
        .collect();
    let mut text = format!(
        "`{name}` removed; still referenced in {}",
        places.join(", ")
    );
    let more = uses.len().saturating_sub(USES_PER_SYMBOL) + removed.more_uses;
    if more > 0 {
        text.push_str(&format!(" +{more} more"));
    }
    if removed.ambiguous {
        let bare = name.rsplit('.').next().unwrap_or(name);
        text.push_str(&format!(" (by name; another `{bare}` exists)"));
    }
    text
}
