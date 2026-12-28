//! Finds the projects inside a directory and the kind of monorepo it is.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Component, Path};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::datadir::files::path_error;
use crate::util;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub path: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub language: String,
    /// The npm/yarn workspace directories declared by `package.json`.
    pub modules: Vec<String>,
}

/// The files that mark a project directory. Every caller should use this list
/// so that they agree about what a directory is.
pub const INDICATORS: [&str; 14] = [
    "go.work",
    "go.mod",
    "pnpm-workspace.yaml",
    "turbo.json",
    "nx.json",
    "lerna.json",
    "rush.json",
    "package.json",
    "Cargo.toml",
    "pyproject.toml",
    "Pipfile",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
];

/// Settles ties between languages, so the answer never depends on the order of
/// a caller's indicator list.
const KIND_PRIORITY: [&str; 6] = ["go", "javascript", "rust", "python", "maven", "gradle"];

/// Bounds the walk that counts source files.
const MAX_EVIDENCE_ENTRIES: usize = 20000;

/// Longer workspace patterns, or ones with more path elements, are ignored:
/// matching recurses once per element.
const MAX_PATTERN_BYTES: usize = 1024;
const MAX_PATTERN_ELEMENTS: usize = 32;
/// Directory listings and entries that the patterns of one `package.json` may
/// examine, which bounds "*/*/*/..." through links back up the tree.
const MAX_GLOB_WORK: usize = 100_000;

fn kind_language(kind: &str) -> &'static str {
    match kind {
        "go" => "Go",
        "javascript" => "JavaScript/TypeScript",
        "rust" => "Rust",
        "python" => "Python",
        "maven" => "Java",
        _ => "Java/Kotlin",
    }
}

fn kind_extensions(kind: &str) -> &'static [&'static str] {
    match kind {
        "go" => &[".go"],
        "javascript" => &[
            ".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".mts", ".cts", ".vue", ".svelte",
        ],
        "rust" => &[".rs"],
        "python" => &[".py"],
        _ => &[".java", ".kt"],
    }
}

#[derive(Clone, Copy, Default)]
pub struct MonorepoDetector;

impl MonorepoDetector {
    pub fn new() -> Self {
        Self
    }

    /// The project at `root` and every project below it, in path order.
    pub fn detect(&self, root: impl AsRef<Path>) -> Result<Vec<Project>> {
        let root = root.as_ref();
        let mut projects: Vec<Project> =
            self.detect_project(root, &INDICATORS).into_iter().collect();
        let meta = fs::symlink_metadata(root).map_err(|e| path_error("lstat", root, &e))?;
        if meta.is_dir() {
            self.walk(root, root, &mut projects)?;
        }
        Ok(projects)
    }

    fn walk(&self, root: &Path, dir: &Path, projects: &mut Vec<Project>) -> Result<()> {
        // A directory is listed once, where its first indicator file sorts
        // among its subdirectories. The root has been handled already.
        let mut listed = dir == root;
        for (name, is_dir) in sorted_entries(dir).map_err(|e| path_error("open", dir, &e))? {
            let path = dir.join(&name);
            let name = name.to_string_lossy();
            if is_dir {
                if !skip_dir(&name) {
                    self.walk(root, &path, projects)?;
                }
            } else if !listed && INDICATORS.contains(&&*name) {
                if let Some(project) = self.detect_project(dir, &INDICATORS) {
                    listed = true;
                    projects.push(project);
                }
            }
        }
        Ok(())
    }

    /// The project at `path` itself, if it holds any of the indicator files.
    pub fn detect_project(&self, path: impl AsRef<Path>, indicators: &[&str]) -> Option<Project> {
        let path = path.as_ref();
        let mut found = BTreeSet::new();
        for &indicator in indicators {
            if fs::metadata(path.join(indicator)).is_err() {
                continue;
            }
            found.insert(match indicator {
                "go.work" | "go.mod" => "go",
                "package.json"
                | "pnpm-workspace.yaml"
                | "turbo.json"
                | "lerna.json"
                | "nx.json"
                | "rush.json" => "javascript",
                "Cargo.toml" => "rust",
                "pyproject.toml" | "Pipfile" => "python",
                "pom.xml" => "maven",
                "build.gradle" | "build.gradle.kts" => "gradle",
                _ => continue,
            });
        }
        if found.is_empty() {
            return None;
        }
        let kind = primary_kind(path, &found);
        let modules = if found.contains("javascript") {
            find_workspaces(path)
        } else {
            Vec::new()
        };
        let text = path.to_string_lossy();
        let name = path
            .file_name()
            .map_or_else(|| text.clone(), |n| n.to_string_lossy());
        Some(Project {
            name: name.into_owned(),
            path: text.into_owned(),
            kind: kind.to_string(),
            language: kind_language(kind).to_string(),
            modules,
        })
    }
}

/// The entries of a directory in name order, with whether each is a directory.
/// Links are not followed.
fn sorted_entries(dir: &Path) -> std::io::Result<Vec<(std::ffi::OsString, bool)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        entries.push((entry.file_name(), entry.file_type()?.is_dir()));
    }
    entries.sort();
    Ok(entries)
}

/// Picks, among the kinds that have a marker file, the one with the most source
/// files. A Go service with a `package.json` for tooling is Go.
fn primary_kind(path: &Path, found: &BTreeSet<&str>) -> &'static str {
    let mut extensions: BTreeMap<String, usize> = BTreeMap::new();
    if found.len() > 1 && fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
        // The root itself is the first entry.
        count_extensions(path, &mut 1, &mut extensions);
    }
    let mut best: Option<(&'static str, usize)> = None;
    for kind in KIND_PRIORITY
        .into_iter()
        .filter(|kind| found.contains(kind))
    {
        let count = kind_extensions(kind)
            .iter()
            .filter_map(|ext| extensions.get(*ext))
            .sum();
        if best.is_none_or(|(_, most)| count > most) {
            best = Some((kind, count));
        }
    }
    best.map_or("", |(kind, _)| kind)
}

/// Walks in name order, stopping after [`MAX_EVIDENCE_ENTRIES`]. Returns
/// whether to go on.
fn count_extensions(
    dir: &Path,
    entries: &mut usize,
    extensions: &mut BTreeMap<String, usize>,
) -> bool {
    let Ok(listed) = sorted_entries(dir) else {
        // Go visits an unreadable directory a second time to report it.
        *entries += 1;
        return *entries <= MAX_EVIDENCE_ENTRIES;
    };
    for (name, is_dir) in listed {
        *entries += 1;
        if *entries > MAX_EVIDENCE_ENTRIES {
            return false;
        }
        let text = name.to_string_lossy();
        if !is_dir {
            *extensions
                .entry(util::ext(&text).to_lowercase())
                .or_default() += 1;
        } else if !skip_dir(&text) && !count_extensions(&dir.join(&name), entries, extensions) {
            return false;
        }
    }
    true
}

fn skip_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules" | "vendor" | "target" | "dist" | "build" | "__pycache__"
        )
}

fn find_workspaces(root: &Path) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut workspaces = Vec::new();
    let clean_root = clean(&root.to_string_lossy());
    let mut work = MAX_GLOB_WORK;
    for pattern in read_package_json_workspaces(root) {
        let pattern = pattern.trim();
        if pattern.is_empty()
            || pattern.starts_with('!')
            || pattern.len() > MAX_PATTERN_BYTES
            || pattern.split(['/', '\\']).count() > MAX_PATTERN_ELEMENTS
        {
            continue;
        }
        // A pattern such as "../*" must not list directories outside the
        // project, whether by name or through a link. Concatenating, rather
        // than `Path::join`, keeps "/etc" below the root.
        let joined = clean(&format!("{clean_root}/{pattern}"));
        if !within(Path::new(&clean_root), Path::new(&joined)) {
            continue;
        }
        for found in glob(&joined, &mut work) {
            if resolves_within(root, Path::new(&found))
                && Path::new(&found).is_dir()
                && seen.insert(found.clone())
            {
                workspaces.push(found);
            }
        }
    }
    workspaces
}

/// Go's `filepath.Clean`.
fn clean(path: &str) -> String {
    if cfg!(windows) {
        util::clean(&path.replace('\\', "/")).replace('/', "\\")
    } else {
        util::clean(path)
    }
}

/// Whether the cleaned `path` is `root` or lies below it.
fn within(root: &Path, path: &Path) -> bool {
    if root == Path::new(".") {
        !path.is_absolute() && !path.components().any(|c| c == Component::ParentDir)
    } else {
        path.starts_with(root)
    }
}

fn resolves_within(root: &Path, path: &Path) -> bool {
    match (fs::canonicalize(root), fs::canonicalize(path)) {
        (Ok(root), Ok(path)) => path.starts_with(root),
        _ => false,
    }
}

/// The `workspaces` patterns, given as a list or as `{"packages": [...]}`.
fn read_package_json_workspaces(root: &Path) -> Vec<String> {
    let manifest = root.join("package.json");
    let Ok(data) = util::read_within(root, &manifest, util::MAX_NAMED_FILE_BYTES) else {
        return Vec::new();
    };
    let Ok(package) = serde_json::from_slice::<Value>(&data) else {
        return Vec::new();
    };
    let mut workspaces = &package["workspaces"];
    if workspaces.is_object() {
        workspaces = &workspaces["packages"];
    }
    // Go accepts null elements as "" and rejects a list with anything else.
    let Some(list) = workspaces.as_array() else {
        return Vec::new();
    };
    list.iter()
        .map(|item| match item {
            Value::Null => Some(String::new()),
            other => other.as_str().map(str::to_string),
        })
        .collect::<Option<_>>()
        .unwrap_or_default()
}

fn has_cargo_workspace(root: &Path) -> bool {
    let manifest = root.join("Cargo.toml");
    util::read_within(root, &manifest, util::MAX_NAMED_FILE_BYTES)
        .is_ok_and(|data| String::from_utf8_lossy(&data).contains("[workspace]"))
}

/// The monorepo tool used at `root`, if any.
pub fn detect_monorepo_type(root: impl AsRef<Path>) -> Option<&'static str> {
    const CHECKS: [(&str, &str); 11] = [
        ("go.work", "Go workspace"),
        ("pnpm-workspace.yaml", "pnpm workspaces"),
        ("turbo.json", "Turborepo"),
        ("nx.json", "Nx"),
        ("lerna.json", "Lerna"),
        ("rush.json", "Rush"),
        ("WORKSPACE", "Bazel"),
        ("MODULE.bazel", "Bazel"),
        ("pom.xml", "Maven"),
        ("settings.gradle", "Gradle"),
        ("settings.gradle.kts", "Gradle"),
    ];
    let root = root.as_ref();
    if let Some((_, kind)) = CHECKS
        .iter()
        .find(|(file, _)| fs::metadata(root.join(file)).is_ok())
    {
        return Some(kind);
    }
    if !read_package_json_workspaces(root).is_empty() {
        return Some("npm/yarn workspaces");
    }
    has_cargo_workspace(root).then_some("Cargo workspace")
}

/// Go's `filepath.Glob`: matches in name order, nothing for a bad pattern or an
/// unreadable directory. `work` is what remains of [`MAX_GLOB_WORK`].
fn glob(pattern: &str, work: &mut usize) -> Vec<String> {
    let has_meta =
        |text: &str| text.contains(['*', '?', '[']) || (!cfg!(windows) && text.contains('\\'));
    if !has_meta(pattern) {
        return match fs::symlink_metadata(pattern) {
            Ok(_) => vec![pattern.to_string()],
            Err(_) => Vec::new(),
        };
    }
    let split = pattern
        .rfind(std::path::is_separator)
        .map_or(0, |at| at + 1);
    let (dir, file) = pattern.split_at(split);
    let dir = match dir.len() {
        0 => ".",
        1 => dir,
        n => &dir[..n - 1],
    };
    let Some(tokens) = parse_pattern(file) else {
        return Vec::new();
    };
    let dirs = if has_meta(dir) {
        if dir == pattern {
            return Vec::new();
        }
        glob(dir, work)
    } else {
        vec![dir.to_string()]
    };

    let mut matches = Vec::new();
    for dir in dirs {
        if *work == 0 {
            break;
        }
        *work -= 1;
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<String> = entries
            .map_while(|entry| {
                *work = work.checked_sub(1)?;
                Some(entry)
            })
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| matches_tokens(&tokens, name))
            .collect();
        names.sort();
        matches.extend(
            names
                .iter()
                .map(|name| clean(&format!("{dir}{}{name}", std::path::MAIN_SEPARATOR))),
        );
    }
    matches
}

enum Token {
    Star,
    Any,
    Literal(char),
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

/// Parses one path element of a Go `filepath.Match` pattern.
fn parse_pattern(pattern: &str) -> Option<Vec<Token>> {
    let escapes = !cfg!(windows);
    let mut chars = pattern.chars().peekable();
    let mut tokens = Vec::new();
    while let Some(c) = chars.next() {
        tokens.push(match c {
            '*' => Token::Star,
            '?' => Token::Any,
            '\\' if escapes => Token::Literal(chars.next()?),
            '[' => {
                let negated = chars.next_if_eq(&'^').is_some();
                let mut ranges = Vec::new();
                loop {
                    if !ranges.is_empty() && chars.next_if_eq(&']').is_some() {
                        break;
                    }
                    let mut bound = || match chars.next()? {
                        '-' | ']' => None,
                        '\\' if escapes => chars.next(),
                        c => Some(c),
                    };
                    let low = bound()?;
                    let high = if chars.next_if_eq(&'-').is_some() {
                        match chars.next()? {
                            '-' | ']' => return None,
                            '\\' if escapes => chars.next()?,
                            c => c,
                        }
                    } else {
                        low
                    };
                    ranges.push((low, high));
                }
                Token::Class { negated, ranges }
            }
            c => Token::Literal(c),
        });
    }
    Some(tokens)
}

/// Wildcard matching that backtracks to the last `*` only.
fn matches_tokens(tokens: &[Token], name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let (mut token, mut at) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while at < name.len() {
        let c = name[at];
        let matched = match tokens.get(token) {
            Some(Token::Star) => {
                star = Some((token, at));
                token += 1;
                continue;
            }
            Some(Token::Any) => true,
            Some(Token::Literal(expected)) => *expected == c,
            Some(Token::Class { negated, ranges }) => {
                ranges.iter().any(|&(low, high)| low <= c && c <= high) != *negated
            }
            None => false,
        };
        if matched {
            token += 1;
            at += 1;
        } else if let Some((star_token, star_at)) = star {
            token = star_token + 1;
            at = star_at + 1;
            star = Some((star_token, at));
        } else {
            return false;
        }
    }
    tokens[token..].iter().all(|t| matches!(t, Token::Star))
}

#[cfg(test)]
mod tests;
