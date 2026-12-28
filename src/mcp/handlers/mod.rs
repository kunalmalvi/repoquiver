//! One function per tool. Each takes the runtime and the call's arguments.

pub(super) mod analysis;
pub(super) mod git;
pub(super) mod lifecycle;
pub(super) mod navigation;
pub(super) mod projects;
pub(super) mod review;
pub(super) mod sessions;

use super::{Runtime, ToolResult};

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
