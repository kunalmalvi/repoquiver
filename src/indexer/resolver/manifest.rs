//! Project files outside the index that affect how imports resolve.

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::indexer::discover::is_skipped_dir;
use crate::util;

#[derive(Clone)]
pub(super) struct GoModule {
    pub path: String,
    /// "" for the root, or a directory such as "services/api".
    pub dir: String,
}

#[derive(Default)]
pub(super) struct Manifests {
    /// Longest module path first, so nested modules win over root modules.
    pub go_modules: Vec<GoModule>,
    /// Namespaces that MSBuild files make visible to all C# sources.
    pub csharp_usings: Vec<String>,
}

static MSBUILD_USING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<Using\s+Include\s*=\s*"([^"]+)""#).expect("valid pattern"));

/// Reads go.mod, go.work, and MSBuild files up to three levels deep, without
/// entering dependency directories.
pub(super) fn scan(root: &Path) -> Manifests {
    let mut found = Manifests::default();
    let mut seen = HashSet::new();
    let read = |file: &Path| util::read_within(root, file, util::MAX_NAMED_FILE_BYTES);
    let mut add_module = |file: &Path, found: &mut Manifests| {
        let Some(dir) = file.parent().and_then(|d| d.strip_prefix(root).ok()) else {
            return;
        };
        let dir = util::to_slash(dir);
        if seen.contains(&dir) {
            return;
        }
        let Ok(data) = read(file) else {
            return;
        };
        let text = String::from_utf8_lossy(&data);
        let module = text.split('\n').find_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next() == Some("module"))
                .then(|| fields.next())
                .flatten()
                .map(|name| name.trim_matches(['"', '`']).to_string())
        });
        if let Some(path) = module {
            seen.insert(dir.clone());
            found.go_modules.push(GoModule {
                path,
                dir: dir.clone(),
            });
        }
        for (old, rel_target) in parse_go_replaces(&text) {
            let target_dir = util::clean(&util::join(&[&dir, &rel_target]));
            if target_dir != ".." && !target_dir.starts_with("../") {
                let target_dir = if target_dir == "." {
                    String::new()
                } else {
                    target_dir
                };
                found.go_modules.push(GoModule {
                    path: old,
                    dir: target_dir,
                });
            }
        }
    };
    add_module(&root.join("go.mod"), &mut found);

    // Parse root go.work for workspace modules (may live deeper than max_depth)
    // and workspace-level local replace directives.
    if let Ok(data) = read(&root.join("go.work")) {
        let text = String::from_utf8_lossy(&data);
        for use_dir in parse_go_work_uses(&text) {
            let clean_dir = util::clean(&use_dir);
            if clean_dir != ".." && !clean_dir.starts_with("../") {
                let mod_path = if clean_dir == "." {
                    root.join("go.mod")
                } else {
                    root.join(&clean_dir).join("go.mod")
                };
                add_module(&mod_path, &mut found);
            }
        }
        for (old, rel_target) in parse_go_replaces(&text) {
            let target_dir = util::clean(&rel_target);
            if target_dir != ".." && !target_dir.starts_with("../") {
                let target_dir = if target_dir == "." {
                    String::new()
                } else {
                    target_dir
                };
                found.go_modules.push(GoModule {
                    path: old,
                    dir: target_dir,
                });
            }
        }
    }

    let walker = walkdir::WalkDir::new(root)
        .max_depth(4)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || !is_skipped_dir(&e.file_name().to_string_lossy())
        });
    for entry in walker.flatten() {
        if entry.file_type().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if name == "go.mod" {
            add_module(entry.path(), &mut found);
        } else if (name.ends_with(".csproj") || name.ends_with(".props"))
            && entry.file_type().is_file()
        {
            if let Ok(data) = read(entry.path()) {
                let text = String::from_utf8_lossy(&data);
                let usings = MSBUILD_USING.captures_iter(&text);
                found.csharp_usings.extend(usings.map(|c| c[1].to_string()));
            }
        }
    }
    found
        .go_modules
        .sort_by_key(|m| std::cmp::Reverse(m.path.len()));
    found
}

/// Extracts local `replace old => ./path` directives from `go.mod` or `go.work`.
fn parse_go_replaces(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_block = false;
    for raw in text.lines() {
        let line = raw.split("//").next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if in_block {
            if line.starts_with(')') {
                in_block = false;
                continue;
            }
            if let Some(pair) = parse_replace_entry(line) {
                out.push(pair);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("replace") {
            let rest = rest.trim_start();
            if rest.starts_with('(') {
                in_block = true;
                if let Some(inside) = rest.strip_prefix('(') {
                    let inside = inside.trim();
                    if let Some(before_close) = inside.strip_suffix(')') {
                        in_block = false;
                        if let Some(pair) = parse_replace_entry(before_close.trim()) {
                            out.push(pair);
                        }
                    } else if let Some(pair) = parse_replace_entry(inside) {
                        out.push(pair);
                    }
                }
            } else if let Some(pair) = parse_replace_entry(rest) {
                out.push(pair);
            }
        }
    }
    out
}

fn parse_replace_entry(entry: &str) -> Option<(String, String)> {
    let (lhs, rhs) = entry.split_once("=>")?;
    let old = lhs.split_whitespace().next()?.trim_matches(['"', '`']);
    let new = rhs.split_whitespace().next()?.trim_matches(['"', '`']);
    // Only local filesystem paths (starting with ./ or ../ or .).
    if new == "." || new.starts_with("./") || new.starts_with("../") {
        Some((old.to_string(), new.to_string()))
    } else {
        None
    }
}

/// Extracts `use` directories from `go.work`.
fn parse_go_work_uses(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_block = false;
    for raw in text.lines() {
        let line = raw.split("//").next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if in_block {
            if line.starts_with(')') {
                in_block = false;
                continue;
            }
            if let Some(dir) = line.split_whitespace().next() {
                out.push(dir.trim_matches(['"', '`']).to_string());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("use") {
            let rest = rest.trim_start();
            if rest.starts_with('(') {
                in_block = true;
            } else if let Some(dir) = rest.split_whitespace().next() {
                out.push(dir.trim_matches(['"', '`']).to_string());
            }
        }
    }
    out
}
