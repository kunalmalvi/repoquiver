//! Which indexed files an import's module path means, per language. A module
//! that may be of the project but cannot be found is [`Target::Unknown`], not
//! external: only what is certainly elsewhere rules anything out.

use super::stdlib;
use super::types::{Evaluator, Family, TypeIndex};
use crate::model::{FileSnapshot, TypeExpr, TypeFacts};
use crate::util::{base, dir};

/// Where an import leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Files(Vec<usize>),
    External,
    Unknown,
}

const JS_EXTENSIONS: [&str; 11] = [
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts", "d.ts", "vue", "svelte",
];

/// Modules Node provides itself.
const NODE_MODULES: [&str; 34] = [
    "assert",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "crypto",
    "dgram",
    "dns",
    "events",
    "fs",
    "http",
    "http2",
    "https",
    "inspector",
    "module",
    "net",
    "os",
    "path",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "stream",
    "string_decoder",
    "timers",
    "tls",
    "tty",
    "url",
    "util",
    "v8",
    "vm",
    "zlib",
];

/// The files `spec`, imported by the file at `from`, names.
pub(super) fn resolve(evaluator: &Evaluator, from: usize, spec: &str) -> Target {
    let index = evaluator.index;
    let file = &evaluator.files[from];
    match Family::of(&file.language) {
        Some(Family::Script) => script(index, file, spec),
        Some(Family::Python) => python(index, file, spec),
        Some(Family::Go) => go(index, evaluator.files, file, spec),
        Some(Family::Java) => java(index, spec),
        Some(Family::Rust) => rust(evaluator, from, spec),
        None => Target::Unknown,
    }
}

fn one(found: Option<usize>) -> Target {
    found.map_or(Target::Unknown, |at| Target::Files(vec![at]))
}

/// `dir` and a relative path, without `.` and `..` components.
fn join(dir: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn script(index: &TypeIndex, file: &FileSnapshot, spec: &str) -> Target {
    if spec.starts_with('.') {
        let Some(path) = join(&dir(&file.path), spec) else {
            return Target::Unknown;
        };
        if let Some(found) = script_file(index, &path) {
            return Target::Files(vec![found]);
        }
        // Directory imports such as `require('..')` may resolve via package.json
        // `"main"` (already computed in `file.resolved_imports`).
        let mut in_dir = file
            .resolved_imports
            .iter()
            .filter(|resolved| {
                let d = dir(resolved);
                (path.is_empty() && d == ".") || d == path
            })
            .filter_map(|resolved| index.position(resolved));
        if let (Some(first), None) = (in_dir.next(), in_dir.next()) {
            return Target::Files(vec![first]);
        }
        return Target::Unknown;
    }
    let name = spec.split('/').next().unwrap_or_default();
    if spec.starts_with("node:") || NODE_MODULES.contains(&name) {
        return Target::External;
    }
    // A workspace package: `zod/v4` for `packages/zod/src/v4/index.ts`.
    let found: Vec<usize> = file
        .resolved_imports
        .iter()
        .filter(|path| {
            let path = without_extension(path);
            let path = path.strip_suffix("/index").unwrap_or(path);
            let trimmed = path.replace("/src/", "/");
            let trimmed = trimmed.strip_suffix("/src").unwrap_or(&trimmed);
            [path, trimmed]
                .iter()
                .any(|p| *p == spec || p.ends_with(&format!("/{spec}")))
        })
        .filter_map(|path| index.position(path))
        .collect();
    if let [_] = found[..] {
        return Target::Files(found);
    }
    if let Some(found) = packaged(index, file, spec) {
        return Target::Files(vec![found]);
    }
    // An alias such as `@/x` or `~/x` is the project's own, and so may be a
    // module of the project's name.
    let scoped = name.starts_with('@') || name.starts_with(['~', '#', '$']);
    let local = name.is_empty() || scoped && spec.split('/').count() < 2;
    let segment = spec
        .split('/')
        .find(|s| !s.starts_with(['@', '~', '#', '$']))
        .unwrap_or_default();
    let ours = local
        || scoped && index.has_module(Family::Script, segment)
        || index.has_module(Family::Script, name);
    if ours {
        Target::Unknown
    } else {
        Target::External
    }
}

/// The entry of the workspace package a scoped `spec` names, among those the
/// indexer resolved the file's imports to: `@scope/name` or `@scope/name/sub`
/// is usually kept in a directory `name`.
fn packaged(index: &TypeIndex, file: &FileSnapshot, spec: &str) -> Option<usize> {
    let (scope, rest) = spec.strip_prefix('@')?.split_once('/')?;
    if scope.is_empty() || rest.is_empty() {
        return None;
    }
    let (name, subpath) = match rest.split_once('/') {
        Some((name, sub)) => (name, Some(sub)),
        None => (rest, None),
    };
    if name.is_empty() {
        return None;
    }
    if let Some(subpath) = subpath {
        // Match `@scope/name/subpath` against resolved imports like
        // `packages/name/src/subpath/index.ts` or `packages/name/src/subpath.ts`.
        let suffix = format!("/{name}/{subpath}");
        let mut found = file.resolved_imports.iter().filter(|path| {
            let path = without_extension(path);
            let path = path.strip_suffix("/index").unwrap_or(path);
            let trimmed = path.replace("/src/", "/");
            let trimmed = trimmed.strip_suffix("/src").unwrap_or(&trimmed);
            [path, trimmed]
                .iter()
                .any(|p| *p == rest || p.ends_with(&suffix))
        });
        let first = found.next()?;
        return match found.next() {
            Some(_) => None,
            None => index.position(first),
        };
    }
    // A relative import of the same name would be taken for it.
    let relative = file.imports.iter().any(|other| {
        other.starts_with('.') && other.trim_end_matches('/').rsplit('/').next() == Some(name)
    });
    if relative {
        return None;
    }
    let mut found = file.resolved_imports.iter().filter(|path| {
        let path = without_extension(path);
        let entry = path.strip_suffix("/index").unwrap_or_default();
        let package = entry.strip_suffix("/src").unwrap_or(entry);
        package == name || package.ends_with(&format!("/{name}"))
    });
    let first = found.next()?;
    match found.next() {
        Some(_) => None,
        None => index.position(first),
    }
}

/// The file a relative module path names, trying the extensions.
fn script_file(index: &TypeIndex, path: &str) -> Option<usize> {
    let exact = index.position(path);
    let stem = [".js", ".jsx", ".mjs", ".cjs"]
        .iter()
        .find_map(|e| path.strip_suffix(e));
    exact
        .or_else(|| {
            // TypeScript imports its own output's names.
            let stem = stem?;
            ["ts", "tsx", "d.ts", "mts", "cts"]
                .iter()
                .find_map(|e| index.position(&format!("{stem}.{e}")))
        })
        .or_else(|| {
            JS_EXTENSIONS
                .iter()
                .find_map(|e| index.position(&format!("{path}.{e}")))
        })
        .or_else(|| {
            let prefix = if path.is_empty() {
                String::new()
            } else {
                format!("{path}/")
            };
            JS_EXTENSIONS
                .iter()
                .find_map(|e| index.position(&format!("{prefix}index.{e}")))
        })
}

fn without_extension(path: &str) -> &str {
    let name = base(path);
    match name.find('.') {
        Some(dot) if dot > 0 => &path[..path.len() - name.len() + dot],
        _ => path,
    }
}

fn python_file(index: &TypeIndex, path: &str) -> Option<usize> {
    [".py", "/__init__.py", ".pyi", "/__init__.pyi"]
        .iter()
        .find_map(|end| index.position(&format!("{path}{end}")))
}

fn python(index: &TypeIndex, file: &FileSnapshot, spec: &str) -> Target {
    let dots = spec.len() - spec.trim_start_matches('.').len();
    let rest = spec[dots..].replace('.', "/");
    if dots > 0 {
        let mut at = dir(&file.path);
        for _ in 1..dots {
            at = dir(&at);
        }
        let at = if at == "." { String::new() } else { at };
        let path = match (at.is_empty(), rest.is_empty()) {
            (true, _) => rest,
            (_, true) => at,
            _ => format!("{at}/{rest}"),
        };
        return one(python_file(index, &path));
    }
    // An absolute import of a standard library module means it, not a module
    // of the same name inside a package: only one at the top, or beside a
    // script, is found before it.
    let module = spec.split('.').next().unwrap_or_default();
    if stdlib::python_module(module) {
        let here = dir(&file.path);
        let script = index.position(&format!("{here}/__init__.py")).is_none();
        let beside = script.then(|| format!("{here}/{rest}"));
        let found = [Some(rest.clone()), Some(format!("src/{rest}")), beside]
            .iter()
            .flatten()
            .find_map(|path| python_file(index, path.trim_start_matches("./")));
        return found.map_or(Target::External, |at| Target::Files(vec![at]));
    }
    let matches = |path: &str| {
        let module = path
            .strip_suffix("/__init__.py")
            .or_else(|| path.strip_suffix(".py"))
            .or_else(|| path.strip_suffix(".pyi"))
            .unwrap_or(path);
        module == rest || module.ends_with(&format!("/{rest}"))
    };
    let resolved: Vec<usize> = file
        .resolved_imports
        .iter()
        .filter(|path| matches(path))
        .filter_map(|path| index.position(path))
        .collect();
    if !resolved.is_empty() {
        return Target::Files(resolved);
    }
    // Beside the file, at the root, or under `src`.
    let here = dir(&file.path);
    let found = [
        format!("{here}/{rest}"),
        rest.clone(),
        format!("src/{rest}"),
    ]
    .iter()
    .find_map(|path| python_file(index, path.trim_start_matches("./")));
    if found.is_some() {
        return one(found);
    }
    let first = spec.split('.').next().unwrap_or_default();
    if index.has_module(Family::Python, first) {
        Target::Unknown
    } else {
        Target::External
    }
}

fn go(
    index: &TypeIndex,
    files: &[std::sync::Arc<FileSnapshot>],
    file: &FileSnapshot,
    spec: &str,
) -> Target {
    // Only the standard library's paths do not start with a domain.
    let standard = !spec.split('/').next().unwrap_or_default().contains('.');
    // The directories of the project's files this file imports.
    let mut found: Option<&str> = None;
    for path in &file.resolved_imports {
        let Some(at) = index.position(path) else {
            continue;
        };
        let directory = index.directory(at);
        let named = if directory.is_empty() {
            // The module's root package, `host/owner/name[/v2]`.
            !standard && spec.split('/').count() <= 4
        } else {
            spec == directory || spec.ends_with(&format!("/{directory}"))
        };
        if named && found.is_none_or(|d| d.len() < directory.len()) {
            found = Some(directory);
        }
    }
    if let Some(directory) = found {
        return Target::Files(
            index
                .in_directory(Family::Go, directory)
                .iter()
                .copied()
                .filter(|&at| !files[at].path.ends_with("_test.go"))
                .collect(),
        );
    }
    if standard || !index.has_module(Family::Go, base(spec)) {
        Target::External
    } else {
        Target::Unknown
    }
}

fn java(index: &TypeIndex, spec: &str) -> Target {
    let found = index.in_package(spec);
    if !found.is_empty() {
        return Target::Files(found.to_vec());
    }
    let platform = ["java.", "javax.", "jdk.", "sun."]
        .iter()
        .any(|root| spec.starts_with(root));
    if platform || !index.has_package_prefix(spec) {
        Target::External
    } else {
        Target::Unknown
    }
}

/// Where a crate named in a path is.
pub(super) enum CrateRoot {
    /// The source directory of one of the project's crates.
    Found(String),
    External,
    Unknown,
}

/// The crate a file calls `name`. A package's name need not be its
/// directory's (`grep-matcher` in `crates/matcher`), so the crates the file's
/// imports resolved to are asked first.
pub(super) fn rust_crate(
    index: &TypeIndex,
    files: &[std::sync::Arc<FileSnapshot>],
    file: &FileSnapshot,
    facts: &TypeFacts,
    name: &str,
) -> CrateRoot {
    let matches = |directory: &str| matches_crate(directory, name);
    let own = crate_root(index, &file.path);
    // If Cargo's manifest resolver already linked an import of `name::...` to
    // a file inside a local crate root (for example, `src/main.rs`, `src/cli.rs`,
    // or `tests/*.rs` importing the package's own `src/lib.rs`, or a renamed
    // workspace dependency), return that crate root directly.
    if let Some(found) = resolved_rust_crate(index, files, file, own.as_deref(), name) {
        return CrateRoot::Found(found);
    }
    // The first segments the file's imports are written with.
    let written: Vec<&str> = facts
        .exprs
        .iter()
        .filter_map(|e| match e {
            TypeExpr::Import(spec, _) => spec.split("::").next(),
            _ => None,
        })
        .chain(facts.stars.iter().filter_map(|s| s.split("::").next()))
        .collect();
    let mut renamed = false;
    for path in &file.resolved_imports {
        let Some(directory) = crate_root(index, path) else {
            continue;
        };
        if Some(&directory) == own.as_ref() {
            continue;
        }
        if matches(&directory) {
            return CrateRoot::Found(directory);
        }
        renamed |= !written.iter().any(|w| matches_crate(&directory, w));
    }
    // Perhaps a crate of the project that is imported under another name.
    if renamed {
        return CrateRoot::Unknown;
    }
    // `grep_cli` in a workspace with the crates `grep` and `cli`.
    let named = index.rust_crates().find(|directory| {
        name.split_once('_').is_some_and(|(prefix, rest)| {
            matches_crate(directory, rest) && index.rust_crates().any(|d| matches_crate(d, prefix))
        })
    });
    if let Some(directory) = named {
        return CrateRoot::Found(directory.to_string());
    }
    // The resolver reads the manifests: what it did not link is elsewhere.
    let asked = file
        .imports
        .iter()
        .any(|i| i.split("::").next() == Some(name));
    if !asked && index.rust_crates().any(matches) {
        CrateRoot::Unknown
    } else {
        CrateRoot::External
    }
}

/// Checks whether `file.resolved_imports` already proves which local crate root
/// `name` refers to, based on `name::<segment>` imports in `file.imports`.
fn resolved_rust_crate(
    index: &TypeIndex,
    files: &[std::sync::Arc<FileSnapshot>],
    file: &FileSnapshot,
    own: Option<&str>,
    name: &str,
) -> Option<String> {
    if matches!(name, "crate" | "self" | "super" | "std" | "core" | "alloc") {
        return None;
    }
    let prefix = format!("{name}::");
    let mut segments: Vec<&str> = Vec::new();
    let mut local_segments: Vec<&str> = Vec::new();
    for import in &file.imports {
        if let Some(rest) = import.strip_prefix(&prefix) {
            if let Some(seg) = rest
                .split("::")
                .next()
                .filter(|s| !s.is_empty() && *s != "*")
            {
                if !segments.contains(&seg) {
                    segments.push(seg);
                }
            }
        } else if let Some(rest) = import
            .strip_prefix("crate::")
            .or_else(|| import.strip_prefix("super::"))
            .or_else(|| import.strip_prefix("self::"))
            .or_else(|| import.strip_prefix("mod:"))
        {
            if let Some(seg) = rest.split("::").next().filter(|s| !s.is_empty()) {
                if !local_segments.contains(&seg) {
                    local_segments.push(seg);
                }
            }
        }
    }
    if segments.is_empty() {
        return None;
    }
    for path in &file.resolved_imports {
        let Some(directory) = crate_root(index, path) else {
            continue;
        };
        let is_own = own == Some(directory.as_str());
        let mod_path = module_of(path);
        for &seg in &segments {
            if is_own && local_segments.contains(&seg) {
                continue;
            }
            let expected = if directory.is_empty() {
                seg.to_string()
            } else {
                format!("{directory}/{seg}")
            };
            if mod_path == expected || mod_path.starts_with(&format!("{expected}/")) {
                return Some(directory);
            }
        }
        // Root-level exports from `lib.rs` (e.g. `use my_crate::RootItem;`),
        // verified against `lib.rs`'s actual exports/symbols so external crates
        // can never match an unrelated workspace library.
        if (path == "lib.rs" || path.ends_with("/lib.rs")) && path != &file.path {
            if let Some(at) = index.position(path) {
                let target = &files[at];
                let exports_seg = segments.iter().any(|&seg| {
                    !(is_own && local_segments.contains(&seg))
                        && (target.exports.iter().any(|e| e == seg)
                            || target
                                .symbols
                                .iter()
                                .any(|s| s.exported && s.parent.is_empty() && s.name == seg))
                });
                if exports_seg {
                    return Some(directory);
                }
            }
        }
    }
    None
}

/// Whether the crate with sources in `directory` may be called `name`.
fn matches_crate(directory: &str, name: &str) -> bool {
    let package = directory.strip_suffix("/src").unwrap_or(directory);
    let last = base(package).replace('-', "_");
    name == last || name.ends_with(&format!("_{last}"))
}

/// The module a Rust file is: `a/b.rs` and `a/b/mod.rs` are `a/b`, and
/// `src/lib.rs` is `src`.
fn module_of(path: &str) -> String {
    let name = base(path);
    let parent = dir(path);
    let parent = if parent == "." { String::new() } else { parent };
    if matches!(name, "mod.rs" | "lib.rs" | "main.rs") {
        return parent;
    }
    let stem = name.strip_suffix(".rs").unwrap_or(name);
    if parent.is_empty() {
        stem.to_string()
    } else {
        format!("{parent}/{stem}")
    }
}

/// The file of the module at `path`.
pub(super) fn rust_module(index: &TypeIndex, path: &str) -> Option<usize> {
    let prefix = if path.is_empty() {
        String::new()
    } else {
        format!("{path}/")
    };
    [
        format!("{path}.rs"),
        format!("{prefix}mod.rs"),
        format!("{prefix}lib.rs"),
        format!("{prefix}main.rs"),
    ]
    .iter()
    .find_map(|p| index.position(p))
}

/// The directory of the crate root around a file.
fn crate_root(index: &TypeIndex, path: &str) -> Option<String> {
    let mut at = dir(path);
    loop {
        let prefix = if at == "." {
            String::new()
        } else {
            format!("{at}/")
        };
        let root = ["lib.rs", "main.rs"]
            .iter()
            .any(|name| index.position(&format!("{prefix}{name}")).is_some());
        if root {
            return Some(if at == "." { String::new() } else { at });
        }
        if at == "." {
            return None;
        }
        at = dir(&at);
    }
}

fn rust(evaluator: &Evaluator, from: usize, spec: &str) -> Target {
    let index = evaluator.index;
    let file = &evaluator.files[from];
    let mut segments = spec.split("::").filter(|s| !s.is_empty()).peekable();
    let Some(&first) = segments.peek() else {
        return Target::Unknown;
    };
    let base_module = match first {
        "std" | "core" | "alloc" => return Target::External,
        "crate" => {
            segments.next();
            crate_root(index, &file.path)
        }
        "self" => {
            segments.next();
            Some(module_of(&file.path))
        }
        "super" => {
            let mut at = module_of(&file.path);
            while segments.peek() == Some(&"super") {
                segments.next();
                at = dir(&at);
                if at == "." {
                    at.clear();
                }
            }
            Some(at)
        }
        _ => {
            segments.next();
            let own = module_of(&file.path);
            let below = if own.is_empty() {
                first.to_string()
            } else {
                format!("{own}/{first}")
            };
            if rust_module(index, &below).is_some() {
                Some(below)
            } else {
                match rust_crate(index, evaluator.files, file, evaluator.facts(from), first) {
                    CrateRoot::Found(root) => Some(root),
                    CrateRoot::Unknown => None,
                    CrateRoot::External => return Target::External,
                }
            }
        }
    };
    let Some(mut path) = base_module else {
        return Target::Unknown;
    };
    for segment in segments {
        path = if path.is_empty() {
            segment.to_string()
        } else {
            format!("{path}/{segment}")
        };
    }
    if let Some(found) = rust_module(index, &path) {
        return Target::Files(vec![found]);
    }
    // `mod name { … }` in the file of the module above.
    let (above, name) = path.rsplit_once('/').unwrap_or(("", &path));
    one(rust_module(index, above).filter(|&at| {
        let names = &evaluator.facts(at).names;
        names.iter().any(|(n, _)| n == name)
    }))
}
