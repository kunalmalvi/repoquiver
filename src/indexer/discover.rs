//! Finds the files to index.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use super::gitignore::IgnoreTree;
use super::{in_scope, lock};
use crate::parser;

const GIT_LIST_TIMEOUT: Duration = Duration::from_secs(30);
const GIT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Directories that are never indexed, even when committed.
const ALWAYS_SKIPPED: [&str; 3] = ["node_modules", "vendor", "__pycache__"];

/// Directories skipped only when the project is not a git repository. Inside
/// one, .gitignore decides; a committed package named "build" is real source.
const FALLBACK_SKIPPED: [&str; 7] = ["dist", "build", "target", "coverage", "venv", "env", "out"];

/// The parser key for a path, or "" when it is not indexable.
pub(super) fn detect_language(path: &str) -> &'static str {
    parser::detect_language(crate::util::base(path))
}

fn is_hidden(name: &str) -> bool {
    name.starts_with('.') && name != "." && name != ".."
}

/// Whether a walk for project sources should not enter a directory.
pub(super) fn is_skipped_dir(name: &str) -> bool {
    is_hidden(name) || ALWAYS_SKIPPED.contains(&name) || FALLBACK_SKIPPED.contains(&name)
}

/// Lists indexable files under `dir` as slash-separated paths relative to
/// `root`. Inside a git repository it asks git, which applies .gitignore
/// exactly; otherwise it walks the tree and applies .gitignore.
///
/// At most `max` are listed, those in the `pinned` directories first, in their
/// order. When there were more, their number is returned too.
pub(super) fn discover_files(
    root: &Path,
    dir: &Path,
    pinned: &[String],
    max: usize,
) -> io::Result<(Vec<String>, Option<usize>)> {
    let mut files = match git_list_files(root, dir) {
        Some(files) => files,
        None => walk_files(root, dir)?,
    };
    files.sort_unstable();
    let over = (files.len() > max).then_some(files.len());
    if over.is_some() {
        if !pinned.is_empty() {
            // Stable, so that files stay in name order within a directory.
            files.sort_by_cached_key(|rel| {
                let pin = pinned.iter().position(|dir| in_scope(rel, dir));
                pin.unwrap_or(pinned.len())
            });
        }
        files.truncate(max);
        files.sort_unstable();
    }
    Ok((files, over))
}

/// Runs git in `root` and returns its output, or `None` when git is missing,
/// fails, or takes longer than `timeout`.
fn run_git(
    root: &Path,
    args: &[&str],
    input: Option<Vec<u8>>,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let mut command = crate::git::command(root);
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
        // Written from another thread so that neither pipe can fill up.
        std::thread::spawn(move || stdin.write_all(&input));
    }
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let read = stdout.read_to_end(&mut output).map(|_| output);
        let _ = sender.send(read);
    });
    let Ok(Ok(output)) = receiver.recv_timeout(timeout) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    child.wait().ok()?.success().then_some(output)
}

/// The NUL-terminated entries of git output that are valid UTF-8.
fn entries(output: &[u8]) -> impl Iterator<Item = &str> {
    output
        .split(|&b| b == 0)
        .filter_map(|entry| std::str::from_utf8(entry).ok())
}

fn git_list_files(root: &Path, dir: &Path) -> Option<Vec<String>> {
    let scope = match crate::util::to_slash(dir.strip_prefix(root).ok()?) {
        scope if scope.is_empty() => ".".to_string(),
        scope => scope,
    };
    let args = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
        "--",
        &scope,
    ];
    let output = run_git(root, &args, None, GIT_LIST_TIMEOUT)?;
    let mut seen = HashSet::new();
    Some(
        entries(&output)
            .map(str::trim)
            .filter(|e| !e.is_empty() && seen.insert(*e))
            .filter(|e| !skip_path(e) && !detect_language(e).is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Whether `root` is inside a git work tree.
pub(super) fn is_git_work_tree(root: &Path) -> bool {
    run_git(
        root,
        &["rev-parse", "--is-inside-work-tree"],
        None,
        GIT_PROBE_TIMEOUT,
    )
    .is_some_and(|output| output.trim_ascii() == b"true")
}

/// The paths a full scan would not list, so incremental updates from the file
/// watcher agree with it.
pub(super) fn excluded(root: &Path, git_repo: bool, rels: &[String]) -> HashSet<String> {
    let mut result = HashSet::new();
    let mut ignores = IgnoreTree::new(root);
    let mut pending = Vec::new();
    for rel in rels {
        // check-ignore rejects a whole batch containing a path beyond a link.
        if skip_path(rel) || detect_language(rel).is_empty() || linked_parent(root, rel, None) {
            result.insert(rel.clone());
        } else if git_repo {
            pending.push(rel.as_str());
        } else {
            let parents = rel.rsplit_once('/').map_or("", |(parents, _)| parents);
            if ignores.excludes(rel, false)
                || parents.split('/').any(|p| FALLBACK_SKIPPED.contains(&p))
            {
                result.insert(rel.clone());
            }
        }
    }
    if pending.is_empty() {
        return result;
    }
    let mut input = pending.join("\0");
    input.push('\0');
    let args = ["check-ignore", "-z", "--stdin"];
    // Exit status 1 means "nothing is ignored"; any other failure keeps the
    // files, and the next full scan corrects the index if needed.
    if let Some(output) = run_git(root, &args, Some(input.into_bytes()), GIT_LIST_TIMEOUT) {
        result.extend(
            entries(&output)
                .filter(|e| !e.is_empty())
                .map(str::to_string),
        );
    }
    result
}

/// Whether a directory between `root` and `rel` is a symbolic link or junction,
/// so that reading `rel` would not read the path it names. `checked` caches the
/// answers per directory.
pub(super) fn linked_parent(
    root: &Path,
    rel: &str,
    checked: Option<&Mutex<HashMap<String, bool>>>,
) -> bool {
    let ancestors = rel.match_indices('/').map(|(at, _)| &rel[..at]);
    for dir in ancestors {
        let cached = checked.and_then(|c| lock(c).get(dir).copied());
        let linked = cached.unwrap_or_else(|| {
            // A missing directory is left to the caller, which reports it.
            let linked = std::fs::symlink_metadata(root.join(dir)).is_ok_and(|m| !m.is_dir());
            if let Some(checked) = checked {
                lock(checked).insert(dir.to_string(), linked);
            }
            linked
        });
        if linked {
            return true;
        }
    }
    false
}

fn walk_files(root: &Path, dir: &Path) -> io::Result<Vec<String>> {
    let mut files = Vec::new();
    let mut ignores = IgnoreTree::new(root);
    let relative = |path: &Path| path.strip_prefix(root).ok().map(crate::util::to_slash);
    if relative(dir).is_some_and(|scope| !scope.is_empty() && ignores.excludes(&scope, true)) {
        return Ok(files);
    }
    let mut walker = walkdir::WalkDir::new(dir)
        .follow_root_links(false)
        .sort_by_file_name()
        .into_iter();
    while let Some(entry) = walker.next() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if error.depth() == 0 => return Err(error.into()),
            // Unreadable subdirectories are skipped rather than failing.
            Err(_) => continue,
        };
        let is_dir = entry.file_type().is_dir();
        if is_dir && entry.depth() == 0 {
            continue;
        }
        // Names that are not UTF-8 cannot be listed in the index.
        let rel = relative(entry.path()).filter(|_| entry.path().to_str().is_some());
        if is_dir {
            let name = entry.file_name().to_string_lossy();
            if rel.is_none_or(|rel| is_skipped_dir(&name) || ignores.matches(&rel, true)) {
                walker.skip_current_dir();
            }
        } else if let Some(rel) = rel.filter(|_| entry.file_type().is_file()) {
            if !detect_language(&rel).is_empty()
                && !skip_path(&rel)
                && !ignores.matches(&rel, false)
            {
                files.push(rel);
            }
        }
    }
    Ok(files)
}

pub use crate::git::is_secret_file;

/// Whether the index never reads a project-relative path: a sensitive file, one
/// in a hidden or dependency directory, or one behind a link.
pub(crate) fn never_read(root: &Path, rel: &str) -> bool {
    skip_path(rel) || linked_parent(root, rel, None)
}

/// Whether a project-relative path is inside an excluded directory or names a
/// sensitive file.
fn skip_path(rel: &str) -> bool {
    if is_secret_file(rel) {
        return true;
    }
    rel.rsplit_once('/').is_some_and(|(parents, _)| {
        parents
            .split('/')
            .any(|part| is_hidden(part) || ALWAYS_SKIPPED.contains(&part))
    })
}
