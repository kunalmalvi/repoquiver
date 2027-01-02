//! Packages of npm, yarn, and pnpm workspaces, which import each other by
//! package name.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use serde_json::Value;

use crate::util::{self, clean, dir, join};

/// Workspaces are looked for at the project root and this many levels below.
const MAX_ROOT_DEPTH: usize = 3;
/// Longer patterns are ignored, as are patterns beyond the count per workspace.
const MAX_PATTERN_BYTES: usize = 256;
const MAX_PATTERNS: usize = 128;
/// Bounds the reading of nested `exports` conditions.
const MAX_EXPORT_DEPTH: usize = 8;
const MAX_EXPORT_TARGETS: usize = 32;

const EXTENSIONS: [&str; 10] = [
    ".ts", ".tsx", ".js", ".jsx", ".mts", ".cts", ".mjs", ".cjs", ".vue", ".svelte",
];
/// Directories of build output, which a manifest names although the project
/// holds only the sources.
const BUILD_DIRS: [&str; 7] = ["dist", "build", "lib", "out", "esm", "cjs", "types"];
/// Directories below a build directory that only separate output formats.
const FORMAT_DIRS: [&str; 7] = ["esm", "cjs", "es", "mjs", "commonjs", "types", "src"];

struct Package {
    /// Project-relative directory.
    dir: String,
    /// The directory of the workspace that lists the package.
    workspace: String,
    manifest: Value,
}

#[derive(Default)]
pub(super) struct Workspaces {
    by_name: HashMap<String, Vec<Package>>,
    /// Package manifests keyed by project-relative directory (for `#imports`
    /// and directory `"main"` / `"exports"` resolution).
    by_dir: HashMap<String, Value>,
}

/// One entry of a workspace's package list.
struct Pattern {
    negated: bool,
    segments: Vec<String>,
}

/// Finds the workspaces and their packages among the directories that hold
/// indexed files.
pub(super) fn load<'a>(root: &Path, file_dirs: impl Iterator<Item = &'a str>) -> Workspaces {
    let mut all = BTreeSet::new();
    for at in file_dirs {
        let mut at = at.to_string();
        while all.insert(at.clone()) && at != "." {
            at = dir(&at);
        }
    }
    let read = |at: &str, name: &str| {
        let path = root.join(at).join(name);
        util::read_within(root, &path, util::MAX_NAMED_FILE_BYTES).ok()
    };
    let manifest = |at: &str| serde_json::from_slice::<Value>(&read(at, "package.json")?).ok();

    let mut manifests: HashMap<String, Value> = HashMap::new();
    for at in &all {
        if *at == "." || at.matches('/').count() <= MAX_ROOT_DEPTH {
            if let Some(m) = manifest(at) {
                manifests.insert(at.clone(), m);
            }
        }
    }

    let workspaces: Vec<(&str, Vec<Pattern>)> = all
        .iter()
        .filter(|at| *at == "." || at.matches('/').count() < MAX_ROOT_DEPTH)
        .filter_map(|at| {
            let mut listed = manifests.get(at.as_str()).map_or_else(Vec::new, |m| {
                let list = &m["workspaces"];
                strings(if list.is_object() {
                    &list["packages"]
                } else {
                    list
                })
            });
            if let Some(data) = read(at, "pnpm-workspace.yaml") {
                if let Ok(yaml) = serde_yaml_ng::from_slice::<Value>(&data) {
                    listed.extend(strings(&yaml["packages"]));
                }
            }
            let patterns = patterns(&listed);
            (!patterns.is_empty()).then_some((at.as_str(), patterns))
        })
        .collect();

    let mut found = Workspaces {
        by_name: HashMap::new(),
        by_dir: manifests.clone(),
    };
    // Always register the root package (if named) so single-package repos
    // resolve self-referencing imports and package `exports`.
    if let Some(root_manifest) = manifests.get(".") {
        if let Some(name) = root_manifest["name"].as_str() {
            found
                .by_name
                .entry(name.to_string())
                .or_default()
                .push(Package {
                    dir: ".".to_string(),
                    workspace: ".".to_string(),
                    manifest: root_manifest.clone(),
                });
        }
    }
    if workspaces.is_empty() {
        return found;
    }
    for at in &all {
        for (workspace, patterns) in &workspaces {
            let below = match *workspace {
                "." => Some(at.as_str()).filter(|&a| a != "."),
                top => at.strip_prefix(top).and_then(|r| r.strip_prefix('/')),
            };
            if !below.is_some_and(|rel| listed(patterns, rel)) {
                continue;
            }
            let Some(manifest) = manifests.get(at.as_str()).cloned().or_else(|| manifest(at))
            else {
                continue;
            };
            found
                .by_dir
                .entry(at.clone())
                .or_insert_with(|| manifest.clone());
            let Some(name) = manifest["name"].as_str() else {
                continue;
            };
            let name = name.to_string();
            found.by_name.entry(name).or_default().push(Package {
                dir: at.clone(),
                workspace: (*workspace).to_string(),
                manifest,
            });
        }
    }
    found
}

fn strings(list: &Value) -> Vec<String> {
    let items = list.as_array().into_iter().flatten();
    items
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

fn patterns(listed: &[String]) -> Vec<Pattern> {
    listed
        .iter()
        .filter(|p| p.len() <= MAX_PATTERN_BYTES)
        .flat_map(|p| {
            // `{apps,libs}/*`
            let braces = p.find('{').zip(p.find('}')).filter(|(o, c)| o < c);
            match braces {
                Some((open, close)) => p[open + 1..close]
                    .split(',')
                    .map(|choice| format!("{}{choice}{}", &p[..open], &p[close + 1..]))
                    .collect(),
                None => vec![p.clone()],
            }
        })
        .take(MAX_PATTERNS)
        .map(|p| {
            let (negated, p) = match p.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, p.as_str()),
            };
            let segments = p
                .split('/')
                .filter(|s| !s.is_empty() && *s != ".")
                .map(str::to_string)
                .collect();
            Pattern { negated, segments }
        })
        .collect()
}

/// Whether the workspace patterns select the directory `rel`.
fn listed(patterns: &[Pattern], rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    let matches = |p: &Pattern| path_matches(&p.segments, &parts);
    patterns.iter().any(|p| !p.negated && matches(p))
        && !patterns.iter().any(|p| p.negated && matches(p))
}

/// Matches segment by segment; `**` stands for any number of directories.
fn path_matches(pattern: &[String], path: &[&str]) -> bool {
    // Where the last `**` was, and how much of the path it has taken.
    let mut star: Option<(usize, usize)> = None;
    let (mut p, mut s) = (0, 0);
    while s < path.len() {
        match pattern.get(p) {
            Some(segment) if segment == "**" => {
                star = Some((p, s));
                p += 1;
            }
            Some(segment) if segment_matches(segment, path[s]) => {
                p += 1;
                s += 1;
            }
            _ => {
                let Some((at, taken)) = star else {
                    return false;
                };
                star = Some((at, taken + 1));
                (p, s) = (at + 1, taken + 1);
            }
        }
    }
    pattern[p..].iter().all(|segment| segment == "**")
}

/// `*` and `?` within one name.
fn segment_matches(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.as_bytes(), name.as_bytes());
    let mut star: Option<(usize, usize)> = None;
    let (mut p, mut s) = (0, 0);
    while s < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, s));
                p += 1;
            }
            Some(&c) if c == b'?' || c == name[s] => {
                p += 1;
                s += 1;
            }
            _ => {
                let Some((at, taken)) = star else {
                    return false;
                };
                star = Some((at, taken + 1));
                (p, s) = (at + 1, taken + 1);
            }
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

impl Workspaces {
    /// The source file that `imported`, a package name with an optional
    /// subpath or a `#subpath` package import, loads when `from` imports it.
    pub(super) fn resolve(
        &self,
        from: &str,
        imported: &str,
        files: &HashSet<&str>,
    ) -> Option<String> {
        if imported.starts_with('#') {
            return self.resolve_hash_import(from, imported, files);
        }
        let scoped = usize::from(imported.starts_with('@'));
        let end = imported.match_indices('/').nth(scoped).map(|(at, _)| at);
        let name = &imported[..end.unwrap_or(imported.len())];
        let subpath = end.map_or("", |at| &imported[at + 1..]);
        let visible: Vec<&Package> = self
            .by_name
            .get(name)?
            .iter()
            .filter(|p| {
                p.workspace == "."
                    || from
                        .strip_prefix(&p.workspace)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
            .collect();
        let nearest = super::closest(from, visible.iter().map(|p| p.dir.as_str()));
        let package = visible
            .into_iter()
            .find(|p| Some(&p.dir.as_str()) == nearest.first())?;
        entry(package, subpath, files)
    }

    /// Resolves a relative directory import (such as `require('..')`) through
    /// that directory's `package.json` `"exports"` / `"main"` entry.
    pub(super) fn resolve_dir(&self, at: &str, files: &HashSet<&str>) -> Option<String> {
        let key = clean(at);
        let manifest = self.by_dir.get(&key)?;
        entry_manifest(&key, manifest, "", files)
    }

    /// Resolves Node subpath `#imports` against the nearest ancestor `package.json`.
    fn resolve_hash_import(
        &self,
        from: &str,
        imported: &str,
        files: &HashSet<&str>,
    ) -> Option<String> {
        let mut at = dir(from);
        loop {
            if let Some(manifest) = self.by_dir.get(&at) {
                let targets = hash_import_targets(&manifest["imports"], imported);
                let mut declaration = None;
                for target in targets {
                    match source_of(&at, &target, files) {
                        Some(file) if file.ends_with(".d.ts") => {
                            declaration.get_or_insert(file);
                        }
                        Some(file) => return Some(file),
                        None => {}
                    }
                }
                if declaration.is_some() {
                    return declaration;
                }
            }
            let parent = dir(&at);
            if parent == at {
                return None;
            }
            at = parent;
        }
    }
}

/// The targets `imports` lists for a `#subpath` specifier.
fn hash_import_targets(imports: &Value, key: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let Some(map) = imports.as_object() else {
        return targets;
    };
    if let Some(value) = map.get(key) {
        conditions(value, "", 0, &mut targets);
        return targets;
    }
    let pattern = map
        .iter()
        .filter_map(|(k, value)| {
            let (prefix, suffix) = k.split_once('*')?;
            let middle = key.strip_prefix(prefix)?.strip_suffix(suffix)?;
            Some((prefix.len(), middle, value))
        })
        .max_by_key(|(length, ..)| *length);
    if let Some((_, middle, value)) = pattern {
        conditions(value, middle, 0, &mut targets);
    }
    targets
}

/// The file a package loads for `subpath` ("" for the package itself).
fn entry(package: &Package, subpath: &str, files: &HashSet<&str>) -> Option<String> {
    entry_manifest(package.dir.as_str(), &package.manifest, subpath, files)
}

fn entry_manifest(
    at: &str,
    manifest: &Value,
    subpath: &str,
    files: &HashSet<&str>,
) -> Option<String> {
    let mut targets = export_targets(&manifest["exports"], subpath);
    if subpath.is_empty() {
        let fields = ["source", "types", "typings", "module", "main"];
        targets.extend(
            fields
                .iter()
                .filter_map(|f| manifest[*f].as_str().map(str::to_string)),
        );
    }
    // A declaration file says less than the source it was made from.
    let mut declaration = None;
    for target in targets {
        match source_of(at, &target, files) {
            Some(file) if file.ends_with(".d.ts") => {
                declaration.get_or_insert(file);
            }
            Some(file) => return Some(file),
            None => {}
        }
    }
    let fallbacks = if subpath.is_empty() {
        ["src/index".to_string(), "index".to_string()]
    } else {
        [subpath.to_string(), format!("src/{subpath}")]
    };
    declaration.or_else(|| {
        fallbacks
            .iter()
            .find_map(|f| module_file(&join(&[at, f]), files))
    })
}

/// The targets `exports` lists for a subpath, the preferred condition first.
fn export_targets(exports: &Value, subpath: &str) -> Vec<String> {
    let key = if subpath.is_empty() {
        ".".to_string()
    } else {
        format!("./{subpath}")
    };
    let mut targets = Vec::new();
    match exports.as_object() {
        Some(map) if map.keys().any(|k| k.starts_with('.')) => {
            if let Some(value) = map.get(&key) {
                conditions(value, "", 0, &mut targets);
                return targets;
            }
            // "./features/*": the longest prefix wins.
            let pattern = map
                .iter()
                .filter_map(|(k, value)| {
                    let (prefix, suffix) = k.split_once('*')?;
                    let middle = key.strip_prefix(prefix)?.strip_suffix(suffix)?;
                    Some((prefix.len(), middle, value))
                })
                .max_by_key(|(length, ..)| *length);
            if let Some((_, middle, value)) = pattern {
                conditions(value, middle, 0, &mut targets);
            }
        }
        _ if subpath.is_empty() => conditions(exports, "", 0, &mut targets),
        _ => {}
    }
    targets
}

fn conditions(value: &Value, star: &str, depth: usize, out: &mut Vec<String>) {
    const PREFERRED: [&str; 5] = ["source", "types", "import", "require", "default"];
    if depth > MAX_EXPORT_DEPTH || out.len() >= MAX_EXPORT_TARGETS {
        return;
    }
    match value {
        Value::String(target) => out.push(target.replace('*', star)),
        Value::Array(list) => {
            for item in list {
                conditions(item, star, depth + 1, out);
            }
        }
        Value::Object(map) => {
            let first = PREFERRED.iter().filter_map(|k| map.get(*k));
            let others = map
                .iter()
                .filter(|(k, _)| !PREFERRED.contains(&k.as_str()))
                .map(|(_, v)| v);
            for item in first.chain(others) {
                conditions(item, star, depth + 1, out);
            }
        }
        _ => {}
    }
}

/// The indexed file for a manifest target, mapping build output such as
/// `dist/index.js` back to the source it was built from.
fn source_of(at: &str, target: &str, files: &HashSet<&str>) -> Option<String> {
    let target = clean(target.trim_start_matches('/'));
    if let Some(file) = module_file(&join(&[at, &target]), files) {
        return Some(file);
    }
    let parts: Vec<&str> = target.split('/').collect();
    if !BUILD_DIRS.contains(parts.first()?) {
        return None;
    }
    for skip in 1..parts.len().min(4) {
        if skip > 1 && !FORMAT_DIRS.contains(&parts[skip - 1]) {
            break;
        }
        let mut rest = parts[skip..].join("/");
        let extensions = [".d.ts", ".d.mts", ".d.cts"];
        let extension = extensions
            .iter()
            .chain(&EXTENSIONS)
            .find(|e| rest.ends_with(*e));
        if let Some(extension) = extension {
            rest.truncate(rest.len() - extension.len());
        }
        for candidate in [join(&[at, "src", &rest]), join(&[at, &rest])] {
            if let Some(file) = module_file(&candidate, files) {
                return Some(file);
            }
        }
    }
    None
}

/// A JavaScript or TypeScript file named with or without its extension, or the
/// index file of a directory.
fn module_file(at: &str, files: &HashSet<&str>) -> Option<String> {
    let found = |file: &str| files.contains(file).then(|| file.to_string());
    if EXTENSIONS.iter().any(|e| at.ends_with(e)) {
        if let Some(file) = found(at) {
            return Some(file);
        }
    }
    let with_extension = |stem: &str| EXTENSIONS.iter().find_map(|e| found(&format!("{stem}{e}")));
    // TypeScript's `./foo.js` for `foo.ts`.
    let remapped = [".js", ".mjs", ".cjs", ".jsx"]
        .iter()
        .find_map(|e| at.strip_suffix(e))
        .and_then(with_extension);
    remapped
        .or_else(|| with_extension(at))
        .or_else(|| with_extension(&join(&[at, "index"])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_patterns() {
        let select = |list: &[&str], rel: &str| {
            let list: Vec<String> = list.iter().map(|s| s.to_string()).collect();
            listed(&patterns(&list), rel)
        };
        assert!(select(&["packages/*"], "packages/a"));
        assert!(!select(&["packages/*"], "packages/a/src"));
        assert!(select(&["./packages/**"], "packages/a/b"));
        assert!(select(&["{apps,libs}/*"], "libs/x"));
        assert!(select(&["**/pkg-?"], "a/b/pkg-1"));
        assert!(!select(
            &["packages/*", "!packages/test-*"],
            "packages/test-a"
        ));
        assert!(!select(&["!packages/a"], "packages/b"));
        // Many `**` must not take exponential time.
        let deep = "a/".repeat(200) + "b";
        assert!(!select(&[&"**/a/".repeat(20)], &deep));
    }
}
