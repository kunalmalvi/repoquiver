//! Read-only access to the project's git history and working tree, by running
//! the `git` program.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Local, TimeZone};

use crate::indexer::{is_binary, never_read};
use crate::util;

mod harden;
pub(crate) use harden::command;

const GIT_TIMEOUT: Duration = Duration::from_secs(30);
/// A search waits for the history, and does without it past this.
const HISTORY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OUTPUT_BYTES: usize = 16 << 20;
/// Keeps one command line under the Windows 32k limit.
const MAX_PATH_ARG_BYTES: usize = 24 << 10;
/// The files read by one `cat-file --batch`, and the most bytes kept of them.
const BATCH_FILES: usize = 64;
const MAX_BATCH_BYTES: usize = 80 << 20;
const COMMIT_FORMAT: &str = "--format=%H%x1f%an%x1f%ae%x1f%at%x1f%s%x1e";

/// The special "to" value that diffs against uncommitted files.
pub const WORKING_TREE: &str = "WORKTREE";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub author: String,
    pub email: String,
    pub date: DateTime<Local>,
    pub message: String,
    /// Only set by [`GitAnalyzer::get_file_history`].
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub is_active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub file: String,
    /// "added", "modified", "deleted", "renamed", "copied" or "type_changed".
    pub kind: String,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoInfo {
    pub root: String,
    pub branches: Vec<Branch>,
    pub active_branch: String,
    pub remotes: Vec<String>,
}

/// The active branch and the changed files of the working tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoStatus {
    pub branch: String,
    pub modified: Vec<String>,
    pub added: Vec<String>,
    pub deleted: Vec<String>,
    pub untracked: Vec<String>,
    /// The former names of renamed files.
    pub renamed_from: Vec<String>,
}

/// Who last changed one line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlameLine {
    pub line: usize,
    pub hash: String,
    pub author: String,
    pub date: Option<DateTime<Local>>,
    pub summary: String,
    pub code: String,
}

/// A file that often changes in the same commits as another one.
#[derive(Clone, Debug, PartialEq)]
pub struct CoChangedFile {
    pub path: String,
    pub co_change_count: usize,
    pub total_commits: usize,
    pub coupling_ratio: f64,
}

/// How much one file changed over a period.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileChurn {
    pub path: String,
    pub commits: usize,
    pub additions: usize,
    pub deletions: usize,
}

/// A 1-based inclusive line span. It is empty, with `end == start - 1`, where
/// lines were only removed and `start` is the line that now follows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineRange {
    pub start: usize,
    pub end: usize,
}

/// The changed lines of one file in a diff.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileDiffHunks {
    pub path: String,
    /// The path before the change, which differs from `path` for a rename.
    pub old_path: String,
    /// "added", "modified", "deleted" or "renamed".
    pub status: String,
    pub additions: usize,
    pub deletions: usize,
    /// The added or changed lines of the new version, without context.
    pub ranges: Vec<LineRange>,
    /// The removed or replaced lines of the old version.
    pub removed: Vec<LineRange>,
}

/// What a review compares.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeSet {
    /// The commit (or empty tree) that holds the old versions.
    pub base: String,
    pub files: Vec<FileDiffHunks>,
    /// What the comparison had to leave out or approximate.
    pub notes: Vec<String>,
    /// The commit reviewed; `None` when it is the working tree.
    pub target: Option<String>,
}

pub struct GitAnalyzer {
    repo_path: PathBuf,
    /// The project's path below the repository root ("sub/dir/"), or empty at
    /// the root. Output is limited to it so that a project inside a larger
    /// repository never reports the files around it.
    prefix: String,
}

impl GitAnalyzer {
    pub fn new(repo_path: impl AsRef<Path>) -> Result<Self> {
        let repo_path = repo_path.as_ref().to_path_buf();
        // A repository's `core.worktree` can point somewhere else, and diffs
        // would then show files that are not part of the project.
        let output = run_git_raw(
            &repo_path,
            ["rev-parse", "--is-inside-work-tree", "--show-prefix"],
        )
        .map_err(|error| anyhow!("not a git repository: {error}"))?;
        let text = lossy(output);
        let mut lines = text.split('\n');
        let inside = lines.next().unwrap_or("").trim();
        if inside != "true" {
            return Err(anyhow!(
                "not a git repository: its work tree does not contain the project"
            ));
        }
        let prefix = lines
            .next()
            .unwrap_or("")
            .trim_end_matches('\r')
            .to_string();
        Ok(Self { repo_path, prefix })
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        run_git(&self.repo_path, args)
    }

    /// Limits a history command to the project when it is a subdirectory. At
    /// the root it adds nothing, which keeps merge commits in the log.
    fn run_scoped(&self, args: &[&str]) -> Result<String> {
        let mut args = args.to_vec();
        if !self.prefix.is_empty() {
            args.extend(["--", "."]);
        }
        self.run(&args)
    }

    pub fn get_repo_info(&self) -> Result<RepoInfo> {
        let mut info = RepoInfo {
            root: self.repo_path.to_string_lossy().into_owned(),
            ..RepoInfo::default()
        };
        if let Ok(root) = self.run(&["rev-parse", "--show-toplevel"]) {
            if !root.is_empty() {
                info.root = root;
            }
        }
        if let Ok(output) = self.run(&["branch", "-a", "--no-color"]) {
            for line in output.split('\n').map(str::trim).filter(|l| !l.is_empty()) {
                let is_active = line.starts_with('*');
                let name = line.strip_prefix('*').unwrap_or(line).trim().to_string();
                if is_active {
                    info.active_branch.clone_from(&name);
                }
                info.branches.push(Branch { name, is_active });
            }
        }
        if let Ok(output) = self.run(&["remote"]) {
            for remote in output.split('\n').map(str::trim).filter(|r| !r.is_empty()) {
                if !info.remotes.iter().any(|seen| seen == remote) {
                    info.remotes.push(remote.to_string());
                }
            }
        }
        Ok(info)
    }

    /// The latest commits. A limit of 0 means 10.
    pub fn get_commits(&self, limit: usize) -> Result<Vec<Commit>> {
        let limit = normalize_limit(limit).to_string();
        let output = self.run_scoped(&["log", COMMIT_FORMAT, "-n", &limit])?;
        Ok(parse_commits(&output, ""))
    }

    pub fn get_file_history(&self, file_path: &str, limit: usize) -> Result<Vec<Commit>> {
        let file_path = safe_repo_path(file_path)?;
        let limit = normalize_limit(limit).to_string();
        let output = self.run(&[
            "log",
            "--no-ext-diff",
            "--no-textconv",
            "--follow",
            COMMIT_FORMAT,
            "-n",
            &limit,
            "--",
            &file_path,
        ])?;
        Ok(parse_commits(&output, &file_path))
    }

    pub fn get_changed_files(&self, commit_hash: &str) -> Result<Vec<FileChange>> {
        let commit = self.resolve_commit(commit_hash)?;
        let parents = self.run(&["rev-list", "--parents", "-n", "1", &commit])?;
        let merge = parents.split_whitespace().count() > 2;
        let first_parent = format!("{commit}^1");
        let list = |renames: &str| {
            if merge {
                // A merge commit: report what it brought in relative to its
                // first parent.
                self.run(&[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--name-status",
                    "-z",
                    renames,
                    "--relative",
                    &first_parent,
                    &commit,
                    "--",
                ])
            } else {
                self.run(&[
                    "diff-tree",
                    "--root",
                    "--no-commit-id",
                    "--name-status",
                    "-r",
                    "-z",
                    renames,
                    "--relative",
                    &commit,
                    "--",
                ])
            }
        };
        // Finding renames reads contents, which a partial clone may not have.
        let output = list("-M").or_else(|_| list("--no-renames"))?;
        Ok(parse_name_status(&output))
    }

    /// A unified diff. With no refs it shows the last commit. A `to` of
    /// [`WORKING_TREE`] (or "working") diffs `from` (default HEAD) against the
    /// working tree, including staged and unstaged changes. `paths` limit the
    /// diff to files or directories relative to the project. Secret files are
    /// left out.
    pub fn get_diff(&self, from: &str, to: &str, paths: &[&str]) -> Result<String> {
        let (from, mut to, merge_base) = split_range(from.trim(), to.trim());
        let mut path_args = vec!["--".to_string()];
        for path in paths {
            path_args.push(visible_path(path)?);
        }

        if is_working_tree(to) {
            let from = if from.is_empty() { "HEAD" } else { from };
            let from = self.resolve_commit(from)?;
            return self.diff_visible(&[from], &path_args);
        }

        if to.is_empty() {
            to = "HEAD";
        }
        let to = self.resolve_commit(to)?;
        let from = if from.is_empty() {
            self.parent_of(&to)?
        } else if merge_base {
            self.merge_base(self.resolve_commit(from)?, &to, &mut Vec::new())
        } else {
            self.resolve_commit(from)?
        };
        self.diff_visible(&[from, to], &path_args)
    }

    /// Lists the changed files, drops the secret ones, and diffs the rest by
    /// name.
    fn diff_visible(&self, revs: &[String], path_args: &[String]) -> Result<String> {
        const BASE: [&str; 9] = [
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--relative",
            "--submodule=short",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ];
        let base: Vec<OsString> = BASE.iter().map(OsString::from).collect();
        let revs: Vec<OsString> = revs.iter().map(OsString::from).collect();

        let mut list_args = base.clone();
        list_args.extend(["--name-only", "-z", "--no-renames"].map(OsString::from));
        list_args.extend(revs.iter().cloned());
        list_args.extend(path_args.iter().map(OsString::from));
        let listed = run_git_raw(&self.repo_path, &list_args)?;

        // Names stay as bytes so that one that is not UTF-8 can still be diffed.
        let (secrets, mut files): (Vec<&[u8]>, Vec<&[u8]>) = listed
            .split(|&b| b == 0)
            .filter(|file| !file.is_empty())
            .partition(|file| is_secret_file(&String::from_utf8_lossy(file)));
        // A pathspec also matches everything below it, so a name that changed
        // between file and directory must not pull a secret file back in.
        files.retain(|file| {
            !secrets.iter().any(|secret| {
                secret
                    .strip_prefix(*file)
                    .is_some_and(|rest| rest.starts_with(b"/"))
            })
        });

        let mut out = Vec::new();
        let mut remaining = files.as_slice();
        while !remaining.is_empty() && out.len() < MAX_OUTPUT_BYTES {
            let (mut count, mut size) = (1, remaining[0].len());
            while count < remaining.len() && size + remaining[count].len() < MAX_PATH_ARG_BYTES {
                size += remaining[count].len() + 1;
                count += 1;
            }
            let mut args = base.clone();
            args.extend(revs.iter().cloned());
            args.push("--".into());
            args.extend(remaining[..count].iter().map(|name| os_arg(name)));
            out.extend(run_git_raw(&self.repo_path, &args)?);
            remaining = &remaining[count..];
        }
        Ok(lossy(out).trim().to_string())
    }

    /// `git status --short` for the project.
    pub fn get_current_changes(&self) -> Result<String> {
        let args = [
            "-c",
            "status.relativePaths=true",
            "status",
            "--short",
            "--",
            ".",
        ];
        // The leading space of a line says that its change is not staged.
        let output = lossy(run_git_raw(&self.repo_path, args)?);
        Ok(output.trim_end().to_string())
    }

    /// The branch and the changed files, with project-relative slash paths.
    pub fn get_status(&self) -> Result<RepoStatus> {
        let output = run_git_raw(
            &self.repo_path,
            [
                "status",
                "--porcelain=v1",
                "-z",
                "-b",
                "--untracked-files=all",
                "--",
                ".",
            ],
        )?;
        Ok(parse_porcelain_status(&lossy(output), &self.prefix))
    }

    pub fn get_staged_changes(&self) -> Result<String> {
        self.run(&[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--cached",
            "--stat",
            "--relative",
        ])
    }

    pub fn get_blame(&self, file_path: &str) -> Result<String> {
        let file_path = visible_path(file_path)?;
        self.run(&[
            "blame",
            "--no-textconv",
            "--line-porcelain",
            "--",
            &file_path,
        ])
    }

    /// Per-line blame, optionally bounded to `[start_line, end_line]` (1-based
    /// and inclusive). A `start_line` of 0 means the whole file.
    pub fn get_blame_lines(
        &self,
        file_path: &str,
        start_line: usize,
        end_line: usize,
    ) -> Result<Vec<BlameLine>> {
        let file_path = visible_path(file_path)?;
        let range = format!("-L{start_line},{}", end_line.max(start_line));
        let mut args = vec!["blame", "--no-textconv", "--line-porcelain"];
        if start_line > 0 {
            args.push(&range);
        }
        args.extend(["--", &file_path]);
        let output = run_git_raw(&self.repo_path, &args)?;
        Ok(parse_blame_porcelain(&lossy(output)))
    }

    /// Ranks the files that changed alongside `file_path` in its recent
    /// commits. A window of 0 means 50 (the most is 300); a limit of 0 means 10.
    pub fn get_co_changed_files(
        &self,
        file_path: &str,
        commit_window: usize,
        limit: usize,
    ) -> Result<Vec<CoChangedFile>> {
        let file_path = safe_repo_path(file_path)?;
        let window = match commit_window {
            0 => 50,
            n => n.min(300),
        };
        let limit = if limit == 0 { 10 } else { limit };
        let window = window.to_string();
        let history = self.run(&[
            "log",
            "--no-ext-diff",
            "--no-textconv",
            "--no-merges",
            "--follow",
            "--name-only",
            "-z",
            "--relative",
            "--format=COMMIT:%H",
            "-n",
            &window,
            "--",
            &file_path,
        ])?;
        let mut hashes: Vec<&str> = Vec::new();
        let mut self_paths: HashSet<String> = HashSet::from([file_path.clone()]);
        for entry in history.split('\0') {
            let entry = entry.trim_start_matches('\n');
            if let Some(hash) = entry.strip_prefix("COMMIT:") {
                let hash = hash.trim();
                if !hash.is_empty() {
                    hashes.push(hash);
                }
            } else if !entry.is_empty() {
                self_paths.insert(native_to_slash(entry));
            }
        }
        if hashes.is_empty() {
            return Ok(Vec::new());
        }

        // A single log over those commits.
        let mut args = vec![
            "log",
            "--no-ext-diff",
            "--no-textconv",
            "--no-walk",
            "--name-only",
            "-z",
            "--relative",
            "--format=COMMIT:%H",
        ];
        args.extend(&hashes);
        let output = self.run(&args)?;

        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut current: Vec<String> = Vec::new();
        let mut flush = |current: &mut Vec<String>| {
            // Huge commits, such as formatting sweeps, say nothing about coupling.
            if current.len() <= 40 {
                let mut seen = HashSet::new();
                for file in current.iter() {
                    if !self_paths.contains(file) && seen.insert(file) {
                        *counts.entry(file.clone()).or_default() += 1;
                    }
                }
            }
            current.clear();
        };
        for entry in output.split('\0') {
            let entry = entry.trim_start_matches('\n');
            if entry.starts_with("COMMIT:") {
                flush(&mut current);
            } else if !entry.is_empty() {
                current.push(native_to_slash(entry));
            }
        }
        flush(&mut current);

        let total = hashes.len();
        let mut files: Vec<CoChangedFile> = counts
            .into_iter()
            .filter(|&(_, count)| count >= 2 || total < 3)
            .map(|(path, count)| CoChangedFile {
                path,
                co_change_count: count,
                total_commits: total,
                coupling_ratio: count as f64 / total as f64,
            })
            .collect();
        files.sort_by(|a, b| {
            b.co_change_count
                .cmp(&a.co_change_count)
                .then_with(|| a.path.cmp(&b.path))
        });
        files.truncate(limit);
        Ok(files)
    }

    /// Commits and changed lines per file over the last `days` days (0 means
    /// 90), for the `limit` (0 means 20) busiest files.
    pub fn get_file_churn(&self, days: usize, limit: usize) -> Result<Vec<FileChurn>> {
        let days = if days == 0 { 90 } else { days.min(36_500) };
        let limit = if limit == 0 { 20 } else { limit };
        let since = format!("--since={days}.days.ago");
        let output = self.run_scoped(&[
            "log",
            "--no-ext-diff",
            "--no-textconv",
            "--numstat",
            "-z",
            "-M",
            "--relative",
            "--format=COMMIT:%H",
            &since,
        ])?;

        let mut by_file: BTreeMap<String, FileChurn> = BTreeMap::new();
        // Former names and what each file is called now. The log is newest
        // first, so a rename is seen before the changes made under the old name.
        let mut renamed: HashMap<String, String> = HashMap::new();
        let mut fields = output.split('\0');
        while let Some(field) = fields.next() {
            let mut parts = field.trim_start_matches('\n').splitn(3, '\t');
            let (Some(added), Some(deleted), Some(path)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue; // a commit
            };
            let current = |renamed: &HashMap<String, String>, name: &str| {
                renamed.get(name).map_or(name, String::as_str).to_string()
            };
            let path = if path.is_empty() {
                // A rename: the two names follow.
                let (Some(old), Some(new)) = (fields.next(), fields.next()) else {
                    break;
                };
                let new = current(&renamed, &native_to_slash(new));
                renamed.insert(native_to_slash(old), new.clone());
                new
            } else {
                current(&renamed, &native_to_slash(path))
            };
            // Binary files show "-" instead of counts.
            let (Ok(added), Ok(deleted)) = (added.parse::<usize>(), deleted.parse::<usize>())
            else {
                continue;
            };
            if path.is_empty() {
                continue;
            }
            let entry = by_file.entry(path).or_insert_with_key(|path| FileChurn {
                path: path.clone(),
                ..FileChurn::default()
            });
            entry.commits += 1;
            entry.additions = entry.additions.saturating_add(added);
            entry.deletions = entry.deletions.saturating_add(deleted);
        }
        // A parallel branch may have changed the old name "after" the rename.
        for (old, new) in &renamed {
            if old == new || self.repo_path.join(old).exists() || !by_file.contains_key(new) {
                continue;
            }
            if let (Some(before), Some(entry)) = (by_file.remove(old), by_file.get_mut(new)) {
                entry.commits += before.commits;
                entry.additions = entry.additions.saturating_add(before.additions);
                entry.deletions = entry.deletions.saturating_add(before.deletions);
            }
        }

        let score = |f: &FileChurn| {
            f.commits
                .saturating_mul(10)
                .saturating_add(f.additions)
                .saturating_add(f.deletions)
        };
        let mut files: Vec<FileChurn> = by_file.into_values().collect();
        files.sort_by(|a, b| score(b).cmp(&score(a)).then_with(|| a.path.cmp(&b.path)));
        files.truncate(limit);
        Ok(files)
    }

    /// What a review looks at, with the refs of [`GitAnalyzer::get_diff`],
    /// except that an empty `to` means the working tree (with `from` empty too,
    /// it is compared with HEAD). Unlike `get_diff` it compares from the merge
    /// base, like "from...to", so that what only `from` has gained since is not
    /// shown as removed. The working tree includes its untracked files.
    pub fn get_changes(&self, from: &str, to: &str) -> Result<ChangeSet> {
        let (from, to, _) = split_range(from.trim(), to.trim());
        let working = is_working_tree(to) || to.is_empty();
        let mut changes = ChangeSet::default();
        let revs = if working {
            let from = self.resolve_commit(if from.is_empty() { "HEAD" } else { from })?;
            changes.base = match self.resolve_commit("HEAD") {
                Ok(head) => self.merge_base(from, &head, &mut changes.notes),
                Err(_) => from,
            };
            vec![changes.base.clone()]
        } else {
            let to = self.resolve_commit(to)?;
            changes.target = Some(to.clone());
            changes.base = if from.is_empty() {
                self.parent_of(&to)?
            } else {
                self.merge_base(self.resolve_commit(from)?, &to, &mut changes.notes)
            };
            vec![changes.base.clone(), to]
        };
        changes.files = parse_diff_hunks(&self.diff_visible(&revs, &["--".to_string()])?);
        if working {
            self.add_untracked(&mut changes)?;
        }
        Ok(changes)
    }

    /// Single-file counterpart of [`GitAnalyzer::get_changes`] for fast
    /// post-edit hooks: diffs only `path` against `HEAD` (or checks whether
    /// `path` is untracked) instead of diffing the whole dirty working tree.
    pub fn get_file_change(&self, path: &str) -> Result<Option<(String, FileDiffHunks)>> {
        let path = safe_repo_path(path)?;
        let base = self.resolve_commit("HEAD")?;
        let diff = self.diff_visible(
            std::slice::from_ref(&base),
            &["--".to_string(), path.clone()],
        )?;
        if let Some(hunk) = parse_diff_hunks(&diff).into_iter().find(|h| h.path == path) {
            return Ok(Some((base, hunk)));
        }
        // Check whether this single file is untracked and readable.
        let listed = run_git_raw(
            &self.repo_path,
            [
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                &path,
            ],
        )?;
        let Some(name) = listed
            .split(|&b| b == 0)
            .find(|name| !name.is_empty() && !name.ends_with(b"/"))
        else {
            return Ok(None);
        };
        let rel = lossy(name.to_vec());
        let full = self.repo_path.join(os_arg(name));
        if never_read(&self.repo_path, &rel) {
            return Ok(None);
        }
        let Ok(meta) = full.symlink_metadata() else {
            return Ok(None);
        };
        if !meta.is_file() || meta.len() > MAX_OUTPUT_BYTES as u64 {
            return Ok(None);
        }
        let Ok(bytes) = util::read_within(&self.repo_path, &full, MAX_OUTPUT_BYTES as u64) else {
            return Ok(None);
        };
        if is_binary(&bytes) {
            return Ok(None);
        }
        let lines = lossy(bytes).lines().count();
        let ranges = (lines > 0)
            .then_some(LineRange {
                start: 1,
                end: lines,
            })
            .into_iter()
            .collect();
        Ok(Some((
            base,
            FileDiffHunks {
                path: rel.clone(),
                old_path: rel,
                status: "added".into(),
                additions: lines,
                deletions: 0,
                ranges,
                removed: Vec::new(),
            },
        )))
    }

    /// The files of [`GitAnalyzer::get_changes`].
    pub fn get_changed_hunks(&self, from: &str, to: &str) -> Result<Vec<FileDiffHunks>> {
        Ok(self.get_changes(from, to)?.files)
    }

    /// The first parent of `commit`, or the empty tree for a root commit.
    fn parent_of(&self, commit: &str) -> Result<String> {
        match self.resolve_commit(&format!("{commit}^")) {
            Ok(parent) => Ok(parent),
            Err(_) => self.run(&["hash-object", "-t", "tree", "--stdin"]),
        }
    }

    /// The commit both sides last shared, or `from` where none is found.
    fn merge_base(&self, from: String, to: &str, notes: &mut Vec<String>) -> String {
        match self.run(&["merge-base", &from, to]) {
            Ok(base) if !base.is_empty() => base,
            _ => {
                notes.push(
                    "no merge base found (unrelated or shallow history); compared directly".into(),
                );
                from
            }
        }
    }

    /// Adds the files that are neither tracked nor ignored, with all their
    /// lines new. Only what the index would read is read.
    fn add_untracked(&self, changes: &mut ChangeSet) -> Result<()> {
        let listed = run_git_raw(
            &self.repo_path,
            ["ls-files", "--others", "--exclude-standard", "-z"],
        )?;
        // A name ending in "/" is a repository of its own.
        for name in listed
            .split(|&b| b == 0)
            .filter(|name| !name.is_empty() && !name.ends_with(b"/"))
        {
            let path = lossy(name.to_vec());
            let full = self.repo_path.join(os_arg(name));
            if never_read(&self.repo_path, &path)
                || !full.symlink_metadata().is_ok_and(|meta| meta.is_file())
            {
                continue;
            }
            let lines = match util::read_within(&self.repo_path, &full, u64::MAX) {
                Ok(data) if is_binary(&data) => continue,
                Ok(data) => {
                    let unterminated = !data.is_empty() && !data.ends_with(b"\n");
                    data.iter().filter(|&&b| b == b'\n').count() + usize::from(unterminated)
                }
                Err(_) => continue,
            };
            let ranges = match lines {
                0 => Vec::new(),
                end => vec![LineRange { start: 1, end }],
            };
            // "git rm --cached" leaves a file both deleted and untracked.
            if let Some(file) = changes.files.iter_mut().find(|file| file.path == path) {
                file.status = "modified".into();
                file.additions = lines;
                file.ranges = ranges;
                continue;
            }
            changes.files.push(FileDiffHunks {
                old_path: path.clone(),
                path,
                status: "added".into(),
                additions: lines,
                ranges,
                ..FileDiffHunks::default()
            });
        }
        Ok(())
    }

    /// A project file as `commit` has it. Secret files are refused.
    pub fn get_file_at(&self, commit: &str, file_path: &str) -> Result<Vec<u8>> {
        if !valid_revision(commit) {
            bail!("invalid commit reference: {commit}");
        }
        let file_path = visible_path(file_path)?;
        let object = format!("{commit}:./{file_path}");
        run_git_raw(&self.repo_path, ["cat-file", "blob", &object])
    }

    /// Several project files as `commit` has them, in the order asked for,
    /// read with one git process for many. `None` for each that it does not
    /// hold or that is refused.
    pub fn get_files_at(&self, commit: &str, paths: &[&str]) -> Result<Vec<Option<Vec<u8>>>> {
        if !valid_revision(commit) {
            bail!("invalid commit reference: {commit}");
        }
        let mut found = vec![None; paths.len()];
        let mut single = Vec::new();
        let mut batched = Vec::new();
        for (at, path) in paths.iter().enumerate() {
            match visible_path(path) {
                // Such a name cannot be written on the input.
                Ok(path) if path.contains(['\n', '\r']) => single.push(at),
                Ok(path) => batched.push((at, path)),
                Err(_) => {}
            }
        }
        for chunk in batched.chunks(BATCH_FILES) {
            let input: String = chunk
                .iter()
                .map(|(_, path)| format!("{commit}:./{path}\n"))
                .collect();
            let mut command = command(&self.repo_path);
            harden::override_repository(&mut command, &self.repo_path, false, GIT_TIMEOUT)?;
            command.args(["cat-file", "--batch"]).stdin(Stdio::piped());
            let output = capture(
                command,
                Some(input.into_bytes()),
                GIT_TIMEOUT,
                MAX_BATCH_BYTES,
            )?;
            let mut replies = batch_replies(&output);
            for &(at, _) in chunk {
                match replies.next() {
                    Some(content) => found[at] = content.map(<[u8]>::to_vec),
                    // Cut off by the limit.
                    None => single.push(at),
                }
            }
        }
        for at in single {
            found[at] = self.get_file_at(commit, paths[at]).ok();
        }
        Ok(found)
    }

    /// Commits per author name.
    pub fn get_contributors(&self) -> Result<BTreeMap<String, usize>> {
        let output = self.run_scoped(&["shortlog", "-sn", "HEAD"])?;
        let mut contributors = BTreeMap::new();
        for line in output.split('\n') {
            let line = line.trim();
            let Some((count, name)) = line.split_once('\t') else {
                continue;
            };
            let name = name.trim();
            if let (Ok(count), false) = (count.trim().parse::<usize>(), name.is_empty()) {
                *contributors.entry(name.to_string()).or_default() += count;
            }
        }
        Ok(contributors)
    }

    /// Commits on any branch whose message contains the text, ignoring case.
    pub fn search_commits(&self, query: &str, limit: usize) -> Result<Vec<Commit>> {
        let query = query.trim();
        if query.is_empty() {
            bail!("search query is required");
        }
        let limit = normalize_limit(limit).to_string();
        let grep = format!("--grep={query}");
        let output = self.run_scoped(&[
            "log",
            "--all",
            "-i",
            "--fixed-strings",
            &grep,
            COMMIT_FORMAT,
            "-n",
            &limit,
        ])?;
        Ok(parse_commits(&output, ""))
    }

    /// Commits of the last `days` days (0 means 7).
    pub fn get_recent_changes(&self, days: usize) -> Result<Vec<Commit>> {
        let days = if days == 0 { 7 } else { days.min(36_500) };
        let since = format!("--since={days}.days.ago");
        let output = self.run_scoped(&["log", COMMIT_FORMAT, &since])?;
        Ok(parse_commits(&output, ""))
    }

    fn resolve_commit(&self, revision: &str) -> Result<String> {
        let revision = revision.trim();
        if revision.is_empty() {
            bail!("commit reference is required");
        }
        if !valid_revision(revision) {
            bail!("invalid commit reference: {revision}");
        }
        let unknown = || {
            let quoted = util::quote(revision);
            format!("cannot resolve commit {quoted}: no such commit, branch or tag")
        };
        let hash = self
            .run(&["rev-parse", "--verify", &format!("{revision}^{{commit}}")])
            .map_err(|error| {
                // What git says of an unknown name ("Needed a single revision")
                // explains nothing; anything else may.
                if error.to_string().ends_with("Needed a single revision") {
                    anyhow!(unknown())
                } else {
                    error.context(unknown())
                }
            })?;
        if hash.is_empty() {
            bail!(unknown());
        }
        Ok(hash)
    }
}

/// The entries of `cat-file --batch` output, each "<id> <type> <size>\n", the
/// content and a newline, or "<name> missing\n". `None` for what is not a
/// file. Ends early where the output was cut off.
fn batch_replies(mut output: &[u8]) -> impl Iterator<Item = Option<&[u8]>> {
    std::iter::from_fn(move || {
        let end = output.iter().position(|&b| b == b'\n')?;
        let (header, rest) = output.split_at(end);
        output = &rest[1..];
        let mut fields = header.rsplit(|&b| b == b' ');
        let size = fields.next().and_then(|field| {
            let field = std::str::from_utf8(field).ok()?;
            field.parse::<usize>().ok()
        });
        let Some(size) = size else {
            return Some(None);
        };
        let (content, rest) = output.split_at_checked(size)?;
        output = rest.strip_prefix(b"\n").unwrap_or(rest);
        Some((fields.next() == Some(b"blob")).then_some(content))
    })
}

/// Reads "a..b" or "a...b" given where one revision belongs, as `git diff`
/// takes it: the two sides, and whether to compare from their merge base.
fn split_range<'a>(from: &'a str, to: &'a str) -> (&'a str, &'a str, bool) {
    let range = match (from.is_empty(), to.is_empty()) {
        (false, true) => from,
        (true, false) => to,
        _ => return (from, to, false),
    };
    let (sides, merge_base) = match range.split_once("...") {
        Some(sides) => (Some(sides), true),
        None => (range.split_once(".."), false),
    };
    let or_head = |side: &'a str| if side.is_empty() { "HEAD" } else { side };
    match sides {
        Some((a, b)) => (or_head(a), or_head(b), merge_base),
        None => (from, to, false),
    }
}

/// Reports whether a project-relative path names a credential, key, or
/// environment file whose contents must never be indexed or returned.
pub fn is_secret_file(rel: &str) -> bool {
    let normalized = native_to_slash(rel.trim());
    if normalized.is_empty() || normalized == "." {
        return false;
    }
    // One character for one, as Go lowers case: "İ" becomes a plain "i".
    let base: String = util::base(&normalized)
        .chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect();
    match base.as_str() {
        // Explicitly non-secret templates.
        ".env.example" | ".env.sample" | ".env.template" => return false,
        ".env" | ".npmrc" | ".pypirc" | ".netrc" | ".dockercfg" | ".htpasswd" | "id_rsa"
        | "id_ed25519" | "id_ecdsa" | "id_dsa" | "credentials.json" | "secrets.json"
        | "secrets.yaml" | "secrets.yml" | "secrets.toml" => return true,
        _ => {}
    }
    base.starts_with(".env.")
        || base.starts_with("id_rsa.")
        || base.starts_with("id_ed25519.")
        || (base.starts_with("service-account") && base.ends_with(".json"))
        || matches!(
            util::ext(&base),
            ".pem" | ".key" | ".p12" | ".pfx" | ".jks" | ".keystore"
        )
}

/// Turns native separators into slashes. Only Windows has another one.
fn native_to_slash(path: &str) -> String {
    util::to_slash(Path::new(path))
}

/// Parses `status --porcelain=v1 -b -z` output, whose names are unquoted and
/// relative to the repository root.
fn parse_porcelain_status(output: &str, prefix: &str) -> RepoStatus {
    let mut status = RepoStatus::default();
    let mut seen = HashSet::new();
    let mut entries = output.split('\0');
    while let Some(line) = entries.next() {
        if let Some(header) = line.strip_prefix("## ") {
            let mut header = header.trim();
            header = header
                .strip_prefix("No commits yet on ")
                .or_else(|| header.strip_prefix("Initial commit on "))
                .unwrap_or(header);
            header = header.split("...").next().unwrap_or(header);
            header = header.split(" [").next().unwrap_or(header);
            status.branch = header.trim().to_string();
            continue;
        }
        let &[x, y, _, _, ..] = line.as_bytes() else {
            continue;
        };
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            let original = entries.next();
            if x == b'R' || y == b'R' {
                let original = original.and_then(|path| path.strip_prefix(prefix));
                status.renamed_from.extend(original.map(str::to_string));
            }
        }
        let Some(path) = line.get(3..).and_then(|path| path.strip_prefix(prefix)) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let list = match (x, y) {
            (b'?', b'?') => &mut status.untracked,
            (b'!', b'!') => continue,
            (b'D', _) | (_, b'D') => &mut status.deleted,
            (b'A', _) | (_, b'A') => &mut status.added,
            _ => &mut status.modified,
        };
        if seen.insert((x == b'?', path)) {
            list.push(path.to_string());
        }
    }
    status
}

fn parse_commits(output: &str, file_path: &str) -> Vec<Commit> {
    output
        .split('\x1e')
        .filter_map(|record| {
            let record = record.trim_matches(['\r', '\n']);
            let parts: Vec<&str> = record.splitn(5, '\x1f').collect();
            let [hash, author, email, time, message] = parts[..] else {
                return None;
            };
            let date = local_time(time.trim().parse().ok()?)?;
            let files = if file_path.is_empty() {
                Vec::new()
            } else {
                vec![file_path.to_string()]
            };
            Some(Commit {
                hash: hash.trim().to_string(),
                author: author.trim().to_string(),
                email: email.trim().to_string(),
                date,
                message: message.to_string(),
                files,
            })
        })
        .collect()
}

fn local_time(seconds: i64) -> Option<DateTime<Local>> {
    Local.timestamp_opt(seconds, 0).earliest()
}

fn parse_name_status(output: &str) -> Vec<FileChange> {
    let mut changes = Vec::new();
    let mut tokens = output.split('\0');
    while let Some(status) = tokens.next() {
        let Some(code) = status.trim().chars().next() else {
            continue;
        };
        let Some(mut file) = tokens.next() else { break };
        let kind = match code {
            'A' => "added",
            'D' => "deleted",
            'R' | 'C' => {
                file = tokens.next().unwrap_or(file);
                if code == 'R' {
                    "renamed"
                } else {
                    "copied"
                }
            }
            'T' => "type_changed",
            _ => "modified",
        };
        if !file.is_empty() {
            changes.push(FileChange {
                file: file.to_string(),
                kind: kind.to_string(),
                additions: 0,
                deletions: 0,
            });
        }
    }
    changes
}

fn parse_blame_porcelain(output: &str) -> Vec<BlameLine> {
    let mut result = Vec::new();
    let mut current: Option<BlameLine> = None;
    for line in output.replace("\r\n", "\n").split('\n') {
        if let Some(code) = line.strip_prefix('\t') {
            if let Some(mut blame) = current.take() {
                blame.code = code.to_string();
                result.push(blame);
            }
            continue;
        }
        let Some(blame) = current.as_mut() else {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() >= 3 && fields[0].len() >= 7 {
                if let Ok(number) = fields[2].parse() {
                    let hash = fields[0].to_string();
                    current = Some(BlameLine {
                        hash,
                        line: number,
                        ..BlameLine::default()
                    });
                }
            }
            continue;
        };
        if let Some(author) = line.strip_prefix("author ") {
            blame.author = author.to_string();
        } else if let Some(time) = line.strip_prefix("author-time ") {
            if let Ok(seconds) = time.trim().parse() {
                blame.date = local_time(seconds);
            }
        } else if let Some(summary) = line.strip_prefix("summary ") {
            blame.summary = summary.to_string();
        }
    }
    result
}

fn parse_diff_hunks(diff: &str) -> Vec<FileDiffHunks> {
    let mut files: Vec<FileDiffHunks> = Vec::new();
    let mut current: Option<FileDiffHunks> = None;
    let mut hunk = Hunk::default();
    let diff = diff.replace("\r\n", "\n");
    for line in diff.split('\n') {
        if let Some(file) = current.as_mut() {
            if hunk.take(line, file) {
                continue;
            }
        }
        if let Some(rest) = line.strip_prefix("diff --git ") {
            files.extend(current.take().filter(|file| !file.path.is_empty()));
            let mut file = FileDiffHunks {
                status: "modified".into(),
                ..FileDiffHunks::default()
            };
            // "a/old b/new", either of which may be quoted.
            if let Some(path) = parse_diff_git_header(rest) {
                file.path = path;
            }
            current = Some(file);
            continue;
        }
        let Some(file) = current.as_mut() else {
            continue;
        };
        if line.starts_with("new file mode") {
            file.status = "added".into();
        } else if line.starts_with("deleted file mode") {
            file.status = "deleted".into();
        } else if let Some(name) = line.strip_prefix("rename from ") {
            file.old_path = git_path(name);
        } else if let Some(name) = line.strip_prefix("rename to ") {
            file.status = "renamed".into();
            file.path = git_path(name);
        } else if line.starts_with("+++ b/") || line.starts_with("+++ \"b/") {
            file.path = strip_b(git_path(&line[4..]));
        } else if line.starts_with("@@ ") {
            hunk = parse_hunk_header(line).unwrap_or_default();
        }
    }
    if let Some(file) = current.as_mut() {
        hunk.record(file);
    }
    files.extend(current.filter(|file| !file.path.is_empty()));
    for file in &mut files {
        if file.old_path.is_empty() {
            file.old_path.clone_from(&file.path);
        }
    }
    files
}

/// Extracts the destination path from the remainder of a `diff --git ` header,
/// handling C-quoted paths and unquoted paths containing `" b/"`.
fn parse_diff_git_header(rest: &str) -> Option<String> {
    if rest.starts_with('"') {
        // Quoted old path: scan past its closing unescaped quote.
        let bytes = rest.as_bytes();
        let mut i = 1;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                b'"' => {
                    let after = rest.get(i + 1..)?.strip_prefix(' ')?;
                    return Some(strip_b(git_path(after)));
                }
                _ => i += 1,
            }
        }
        return None;
    }
    if rest.ends_with('"') {
        if let Some(at) = rest.find(" \"b/") {
            return Some(strip_b(git_path(&rest[at + 1..])));
        }
    }
    // Non-rename unquoted header `a/<p> b/<p>` splits cleanly at the exact midpoint
    // even when `<p>` itself contains `" b/"`.
    if rest.starts_with("a/") && rest.len() % 2 == 1 {
        let mid = rest.len() / 2;
        if rest.as_bytes()[mid] == b' '
            && rest[mid + 1..].starts_with("b/")
            && rest[2..mid] == rest[mid + 3..]
        {
            return Some(rest[mid + 3..].to_string());
        }
    }
    let at = rest.rfind(" \"b/").or_else(|| rest.rfind(" b/"))?;
    Some(strip_b(git_path(&rest[at + 1..])))
}

/// The position inside one hunk, and the run of removed and added lines that is
/// not recorded yet.
#[derive(Default)]
struct Hunk<'a> {
    /// The next line of each version.
    old_line: usize,
    new_line: usize,
    /// The lines of each version still to come.
    old_left: usize,
    new_left: usize,
    removed: Vec<&'a str>,
    added: Vec<&'a str>,
    /// The last removed line had no newline.
    unterminated: bool,
}

impl<'a> Hunk<'a> {
    /// Reads a line of the hunk's body, or records what is left and returns
    /// false when `line` is not part of it.
    fn take(&mut self, line: &'a str, file: &mut FileDiffHunks) -> bool {
        match line.as_bytes().first() {
            // "\ No newline at end of file"
            Some(b'\\') => {
                self.unterminated |= self.added.is_empty() && !self.removed.is_empty();
            }
            Some(b'-') if self.old_left > 0 => {
                if !self.added.is_empty() {
                    self.record(file);
                }
                self.removed.push(&line[1..]);
                self.old_line += 1;
                self.old_left -= 1;
                file.deletions += 1;
            }
            Some(b'+') if self.new_left > 0 => {
                self.added.push(&line[1..]);
                self.new_line += 1;
                self.new_left -= 1;
                file.additions += 1;
            }
            // Blank context has no space with "diff.suppressBlankEmpty".
            Some(b' ') | None if self.old_left > 0 && self.new_left > 0 => {
                self.record(file);
                self.old_line += 1;
                self.new_line += 1;
                self.old_left -= 1;
                self.new_left -= 1;
            }
            _ => {
                self.record(file);
                (self.old_left, self.new_left) = (0, 0);
                return false;
            }
        }
        true
    }

    fn record(&mut self, file: &mut FileDiffHunks) {
        if self.removed.is_empty() && self.added.is_empty() {
            return;
        }
        // Gaining a final newline rewrites the last line without changing it.
        let same = usize::from(self.unterminated && self.removed.last() == self.added.first());
        let removed = self.removed.len().saturating_sub(same);
        if removed > 0 {
            let start = self.old_line - self.removed.len();
            let end = start + removed - 1;
            file.removed.push(LineRange { start, end });
        }
        let added = self.added.len().saturating_sub(same);
        if removed > 0 || added > 0 {
            // With nothing added this is the empty span where lines were removed.
            let start = self.new_line - added;
            let end = self.new_line - 1;
            file.ranges.push(LineRange { start, end });
        }
        self.removed.clear();
        self.added.clear();
        self.unterminated = false;
    }
}

fn strip_b(path: String) -> String {
    match path.strip_prefix("b/") {
        Some(rest) => rest.to_string(),
        None => path,
    }
}

/// Undoes the C-style quoting git keeps, even with `core.quotePath` off, for
/// names containing quotes, backslashes or control characters.
fn git_path(name: &str) -> String {
    let name = name.trim();
    unquote(name).unwrap_or_else(|| name.to_string())
}

/// Go's `strconv.Unquote` for a double-quoted string.
fn unquote(text: &str) -> Option<String> {
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    let mut bytes = inner.bytes();
    let mut out = Vec::with_capacity(inner.len());
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' | b'\n' => return None,
            b'\\' => {}
            _ => {
                out.push(byte);
                continue;
            }
        }
        let escape = bytes.next()?;
        let mut number = |count: usize, radix: u32, mut value: u32| {
            for _ in 0..count {
                value = value * radix + char::from(bytes.next()?).to_digit(radix)?;
            }
            Some(value)
        };
        match escape {
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0b),
            b'\\' | b'"' => out.push(escape),
            b'0'..=b'7' => {
                let value = number(2, 8, u32::from(escape - b'0'))?;
                out.push(u8::try_from(value).ok()?);
            }
            b'x' => out.push(u8::try_from(number(2, 16, 0)?).ok()?),
            b'u' | b'U' => {
                let digits = if escape == b'u' { 4 } else { 8 };
                let c = char::from_u32(number(digits, 16, 0)?)?;
                out.extend(c.encode_utf8(&mut [0; 4]).bytes());
            }
            _ => return None,
        }
    }
    Some(lossy(out))
}

/// The state at the start of a hunk such as "@@ -10,4 +12,7 @@ func foo()".
fn parse_hunk_header<'a>(line: &str) -> Option<Hunk<'a>> {
    let mut sides = line.split_whitespace().skip(1);
    let mut side = |sign: char| {
        let text = sides.next()?.strip_prefix(sign)?;
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        let (start, count) = (start.parse::<usize>().ok()?, count.parse::<usize>().ok()?);
        // An empty side names the line before the change.
        let next = if count == 0 {
            start.saturating_add(1)
        } else {
            start.max(1)
        };
        Some((next, count))
    };
    let (old_line, old_left) = side('-')?;
    let (new_line, new_left) = side('+')?;
    Some(Hunk {
        old_line,
        new_line,
        old_left,
        new_left,
        ..Hunk::default()
    })
}

fn is_working_tree(to: &str) -> bool {
    to.eq_ignore_ascii_case(WORKING_TREE) || to.eq_ignore_ascii_case("working")
}

fn valid_revision(revision: &str) -> bool {
    !revision.is_empty()
        && !revision.starts_with('-')
        && !revision
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "\\\"'`$;&|<>".contains(c))
}

/// A cleaned, slash-separated path that stays inside the repository.
fn safe_repo_path(file_path: &str) -> Result<String> {
    let file_path = file_path.trim();
    if file_path.is_empty() {
        bail!("file path is required");
    }
    // Rooted paths are rejected on every OS ("/etc" is not absolute on Windows).
    let has_volume = cfg!(windows) && file_path.as_bytes().get(1) == Some(&b':');
    if Path::new(file_path).is_absolute() || file_path.starts_with(['/', '\\']) || has_volume {
        bail!("file path must be relative to the repository");
    }
    if file_path.starts_with('-') {
        bail!("file path must not start with '-'");
    }
    let cleaned = util::clean(&native_to_slash(file_path));
    if cleaned == ".." || cleaned.starts_with("../") {
        bail!("file path must stay within the repository");
    }
    Ok(cleaned)
}

/// [`safe_repo_path`] for commands that print file contents, which must never
/// include secret files.
fn visible_path(file_path: &str) -> Result<String> {
    let safe = safe_repo_path(file_path)?;
    if is_secret_file(&safe) {
        bail!("access denied for sensitive credential/secret file: {safe}");
    }
    Ok(safe)
}

fn normalize_limit(limit: usize) -> usize {
    match limit {
        0 => 10,
        n => n,
    }
}

/// Text from git, replacing each invalid byte with U+FFFD as Go's JSON
/// encoder does.
fn lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|error| {
        let mut out = String::new();
        for chunk in error.as_bytes().utf8_chunks() {
            out.push_str(chunk.valid());
            out.extend(chunk.invalid().iter().map(|_| char::REPLACEMENT_CHARACTER));
        }
        out
    })
}

#[cfg(unix)]
fn os_arg(name: &[u8]) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(name.to_vec())
}

#[cfg(not(unix))]
fn os_arg(name: &[u8]) -> OsString {
    String::from_utf8_lossy(name).into_owned().into()
}

/// The message and the files of each of the last `limit` commits that are not
/// merges, latest first, for ranking search results. Only files below `dir`
/// are named, relative to it.
pub(crate) fn message_history(dir: &Path, limit: usize) -> Result<Vec<(String, Vec<String>)>> {
    let limit = limit.to_string();
    let args = [
        "log",
        "--no-ext-diff",
        "--no-textconv",
        "--no-merges",
        "--no-renames",
        "--name-only",
        "--relative",
        "--format=%x1e%s %b%x1f",
        "-n",
        &limit,
        "--",
        ".",
    ];
    Ok(lossy(run_git_within(HISTORY_TIMEOUT, dir, args)?)
        .split('\x1e')
        .filter_map(|record| record.split_once('\x1f'))
        .map(|(message, names)| {
            let files = names.lines().filter(|name| !name.is_empty());
            (message.to_string(), files.map(native_to_slash).collect())
        })
        .collect())
}

/// The trimmed output of a git command.
fn run_git<I, S>(dir: &Path, args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Ok(lossy(run_git_raw(dir, args)?).trim().to_string())
}

/// The output of a git command, cut off at [`MAX_OUTPUT_BYTES`].
fn run_git_raw<I, S>(dir: &Path, args: I) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_git_within(GIT_TIMEOUT, dir, args)
}

fn run_git_within<I, S>(timeout: Duration, dir: &Path, args: I) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<S> = args.into_iter().collect();
    // Both look into the working trees of submodules.
    let submodules = args
        .iter()
        .any(|arg| matches!(arg.as_ref().to_str(), Some("status" | "diff")));
    let mut command = command(dir);
    harden::override_repository(&mut command, dir, submodules, timeout)?;
    command.args(args);
    capture(command, None, timeout, MAX_OUTPUT_BYTES)
}

/// Runs a prepared git command, writing `input` to it, and returns at most
/// `limit` bytes of its output. A command with input has its stdin piped.
fn capture(
    mut command: Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
    limit: usize,
) -> Result<Vec<u8>> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
        // Written from another thread so that neither pipe can fill up.
        thread::spawn(move || stdin.write_all(&input));
    }

    let deadline = Instant::now() + timeout;
    let (sender, receiver) = mpsc::channel();
    if let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) {
        read_capped(stdout, true, limit, sender.clone());
        read_capped(stderr, false, limit, sender);
    }

    let (mut output, mut errors) = (Ok(Vec::new()), Vec::new());
    for _ in 0..2 {
        match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((true, result)) => output = result,
            Ok((false, result)) => errors = result.unwrap_or_default(),
            Err(_) => return Err(kill_timed_out(child, timeout)),
        }
    }
    let Some(status) = wait_until(&mut child, deadline)? else {
        return Err(kill_timed_out(child, timeout));
    };
    let output = output?;
    if !status.success() {
        let message = lossy(errors).trim().to_string();
        if message.is_empty() {
            match status.code() {
                Some(code) => bail!("exit status {code}"),
                None => bail!("{status}"),
            }
        }
        bail!("git command failed: {message}");
    }
    Ok(output)
}

type PipeResult = (bool, io::Result<Vec<u8>>);

/// Reads a pipe on its own thread, keeping at most `limit` bytes and draining
/// the rest so that git is not blocked.
fn read_capped(
    mut pipe: impl Read + Send + 'static,
    is_stdout: bool,
    limit: usize,
    sender: mpsc::Sender<PipeResult>,
) {
    thread::spawn(move || {
        let mut data = Vec::new();
        let result = (&mut pipe)
            .take(limit as u64)
            .read_to_end(&mut data)
            .and_then(|_| io::copy(&mut pipe, &mut io::sink()))
            .map(|_| data);
        // The receiver is gone only after a timeout.
        let _ = sender.send((is_stdout, result));
    });
}

fn wait_until(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    let mut pause = Duration::from_micros(50);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(10));
    }
}

fn kill_timed_out(mut child: Child, timeout: Duration) -> anyhow::Error {
    let _ = child.kill();
    let _ = child.wait();
    anyhow!("git command timed out after {timeout:?}")
}

#[cfg(test)]
mod tests;
