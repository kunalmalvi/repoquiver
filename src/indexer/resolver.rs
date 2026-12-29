//! Maps raw imports to indexed files in the project.
//!
//! Go, JS/TS, Python, Rust, Java, C/C++, and Protobuf imports name files or
//! directories, so they are resolved from the path. C#, PHP, Kotlin, Ruby, and
//! Swift imports name declarations, which are looked up in an index built from
//! the file contents (the submodules). So are the uses that need no import:
//! within a Go or JVM package, and of C functions declared by a header.

mod cargo;
mod cimpl;
mod csharp;
mod golang;
mod jvm;
mod lex;
mod manifest;
mod npm;
mod paths;
mod php;
mod ruby;
mod swift;
#[cfg(test)]
mod tests;
mod tsconfig;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use super::changes::defines;
use super::BrokenImport;
use crate::graph::Resolution;
use crate::model::FileSnapshot;
use crate::util::{base, dir, ext};
use paths::PathResolver;

/// Dependencies by file, collected from all resolvers.
type Links = HashMap<String, BTreeSet<String>>;

fn link<'a>(links: &mut Links, from: &str, targets: impl IntoIterator<Item = &'a str>) {
    for target in targets {
        if target != from {
            match links.get_mut(from) {
                Some(found) => {
                    found.insert(target.to_string());
                }
                None => {
                    links.insert(from.to_string(), BTreeSet::from([target.to_string()]));
                }
            }
        }
    }
}

/// The candidates sharing the longest directory prefix with `from`, which is
/// where a name declared more than once most likely comes from.
fn closest<'a>(from: &str, candidates: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut best = None;
    for file in candidates {
        let common = from
            .bytes()
            .zip(file.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let shared = from.as_bytes()[..common]
            .iter()
            .rposition(|&b| b == b'/')
            .map_or(0, |at| at + 1);
        if best.is_none_or(|best| shared > best) {
            found.clear();
            best = Some(shared);
        }
        if best == Some(shared) {
            found.push(file);
        }
    }
    found
}

/// What the declaration-based resolvers extracted from one file.
enum Facts {
    CSharp(csharp::Facts),
    Php(php::Facts),
    Jvm(jvm::Facts),
    Swift(swift::Facts),
    Ruby(ruby::Facts),
    Go(golang::Facts),
    C(cimpl::Facts),
}

/// Extracted facts by path, with the content hash they came from and whether
/// the parser had located its comments, so an update only analyzes the files
/// that changed.
#[derive(Default)]
pub(super) struct FactsCache(HashMap<String, (String, bool, Arc<Facts>)>);

fn analyze(file: &FileSnapshot) -> Option<Facts> {
    Some(match file.language.as_str() {
        "cs" => Facts::CSharp(csharp::analyze(&file.content)),
        "php" => Facts::Php(php::analyze(&file.path, &file.content)),
        "kt" | "java" => Facts::Jvm(jvm::analyze(&file.language, &file.content)),
        "swift" => Facts::Swift(swift::analyze(&file.path, &file.content)),
        "rb" => Facts::Ruby(ruby::analyze(&file.content)),
        "go" => Facts::Go(golang::analyze(file)),
        "c" | "cpp" => Facts::C(cimpl::analyze(file)),
        _ => return None,
    })
}

/// Facts for every file that needs them, reusing the cache and dropping entries
/// for files that are gone.
fn collect_facts<'a>(
    files: &'a [Arc<FileSnapshot>],
    cache: &mut FactsCache,
) -> Vec<(&'a FileSnapshot, Arc<Facts>)> {
    let wanted: Vec<&FileSnapshot> = files
        .iter()
        .map(Arc::as_ref)
        .filter(|f| {
            matches!(
                f.language.as_str(),
                "cs" | "php" | "kt" | "swift" | "rb" | "java" | "go" | "c" | "cpp"
            )
        })
        .collect();
    let facts = super::parallel_map(&wanted, |file| match cache.0.get(&file.path) {
        Some((hash, lexed, facts))
            if *hash == file.hash && *lexed == file.lexed && !hash.is_empty() =>
        {
            Some(facts.clone())
        }
        _ => analyze(file).map(Arc::new),
    });
    cache.0.clear();
    wanted
        .into_iter()
        .zip(facts)
        .filter_map(|(file, facts)| {
            let facts = facts?;
            let entry = (file.hash.clone(), file.lexed, facts.clone());
            cache.0.insert(file.path.clone(), entry);
            Some((file, facts))
        })
        .collect()
}

/// Whether an import is of an enclosing Python package, which the importing
/// module is already part of.
fn enclosing_package(from: &str, target: &str) -> bool {
    let package = dir(target);
    base(target) == "__init__.py"
        && (package == "."
            || from
                .strip_prefix(&package)
                .is_some_and(|rest| rest.starts_with('/')))
}

/// The resolved local dependencies of every file that has any, sorted.
pub(super) fn resolve_all(
    root: &Path,
    files: &[Arc<FileSnapshot>],
    cache: &mut FactsCache,
) -> Resolution {
    let manifests = manifest::scan(root);
    let mut paths = PathResolver::new(root, files, manifests.go_modules);
    let mut links = Links::new();
    // Dependencies that cannot be part of an import cycle: type-only imports,
    // a submodule's import of its own package, and uses without any import.
    let mut weak = Links::new();
    let mut star_sources = BTreeMap::new();
    for file in files {
        // Ruby, Kotlin and Go imports are handled with their declarations below.
        if matches!(file.language.as_str(), "rb" | "kt" | "go") {
            continue;
        }
        let from = file.path.as_str();
        let type_only: HashSet<&str> = file.type_imports.iter().map(String::as_str).collect();
        // Worked out only for a module that imports a package it is part of.
        let mut submodules_only = None;
        for imported in &file.imports {
            for target in paths.resolve_one(from, &file.language, imported) {
                let cannot_cycle = type_only.contains(imported.as_str())
                    || (file.language == "py"
                        && enclosing_package(from, &target)
                        && submodules_only
                            .get_or_insert_with(|| paths.py_submodule_packages(file))
                            .contains(imported.as_str()));
                let into = if cannot_cycle { &mut weak } else { &mut links };
                link(into, from, [target.as_str()]);
            }
        }
        if file.language == "py" {
            for imported in &file.sub_imports {
                let found = paths.py_sub_import(from, imported);
                let into = if type_only.contains(imported.as_str()) {
                    &mut weak
                } else {
                    &mut links
                };
                link(into, from, found.iter().map(String::as_str));
            }
        }
        if file.language == "rs" {
            // Paths written in full use a module without a `use` statement.
            for path in &file.sub_imports {
                let found = paths.resolve_one(from, "rs", path);
                link(&mut weak, from, found.iter().map(String::as_str));
            }
        }
        if !file.star_exports.is_empty() {
            let sources = file
                .star_exports
                .iter()
                .map(|spec| {
                    let found = paths.resolve_one(from, &file.language, spec);
                    found.into_iter().next().unwrap_or_default()
                })
                .collect();
            star_sources.insert(file.path.clone(), sources);
        }
    }

    let facts = collect_facts(files, cache);
    let mut csharp = Vec::new();
    let mut php = Vec::new();
    let mut jvm = Vec::new();
    let mut swift = Vec::new();
    let mut ruby = Vec::new();
    let mut go = Vec::new();
    let mut c = Vec::new();
    for (file, facts) in &facts {
        let path = file.path.as_str();
        match facts.as_ref() {
            Facts::CSharp(facts) => csharp.push((path, facts)),
            Facts::Php(facts) => php.push((path, facts)),
            Facts::Jvm(facts) => jvm.push((*file, facts)),
            Facts::Swift(facts) => swift.push((path, facts)),
            Facts::Ruby(facts) => ruby.push((*file, facts)),
            Facts::Go(facts) => go.push((*file, facts)),
            Facts::C(facts) => c.push((*file, facts)),
        }
    }
    csharp::link_all(&csharp, &manifests.csharp_usings, &mut links);
    php::link_all(&php, &paths.files, &mut links);
    jvm::link_all(&jvm, &mut paths, &mut links, &mut weak);
    swift::link_all(&swift, &mut links);
    ruby::link_all(&ruby, &paths.files, &mut links);
    golang::link_imports(&go, &mut paths, &mut links);
    let go: Vec<_> = go
        .iter()
        .map(|&(file, facts)| (&*file.path, facts))
        .collect();
    golang::link_all(&go, &mut weak);
    cimpl::link_all(&c, &links, &mut weak);

    // An import that also exists in a form that can cycle counts as that.
    let mut weak_positions = BTreeMap::new();
    for (from, mut targets) in weak {
        let all = links.entry(from.clone()).or_default();
        targets.retain(|t| !all.contains(t));
        all.append(&mut targets.clone());
        let positions: Vec<u32> = all
            .iter()
            .zip(0..)
            .filter(|(t, _)| targets.contains(*t))
            .map(|(_, at)| at)
            .collect();
        if !positions.is_empty() {
            weak_positions.insert(from, positions);
        }
    }

    Resolution {
        imports: links
            .into_iter()
            .map(|(from, targets)| (from, targets.into_iter().collect()))
            .collect(),
        weak: weak_positions,
        star_sources,
    }
}

/// The imports of `files` that pointed at one of `gone` and now point nowhere.
/// `before` is both together, in path order.
pub(super) fn broken_imports(
    root: &Path,
    files: &[Arc<FileSnapshot>],
    before: &[Arc<FileSnapshot>],
    gone: &[Arc<FileSnapshot>],
    cache: &mut FactsCache,
) -> Vec<BrokenImport> {
    let targets: HashSet<&str> = gone.iter().map(|f| f.path.as_str()).collect();
    let modules = manifest::scan(root).go_modules;
    let mut old = PathResolver::new(root, before, modules.clone());
    let mut new = PathResolver::new(root, files, modules);
    let mut broken = Vec::new();
    for file in files {
        let (from, language) = (file.path.as_str(), file.language.as_str());
        let mut check = |spec: &str, had: Vec<String>, has: Vec<String>| {
            let Some(target) = had.iter().find(|f| targets.contains(f.as_str())) else {
                return;
            };
            // Kotlin finds its own classes in any file of the package.
            if language == "kt" && target.ends_with(".kt") {
                return;
            }
            // A Rust path names every module along it. Other imports name one
            // thing, which the remaining files may still provide.
            if has.is_empty() || (language == "rs" && has.len() < had.len()) {
                broken.push(BrokenImport {
                    importer: from.to_string(),
                    line: import_line(&file.content, spec, target),
                    target: target.clone(),
                });
            }
        };
        for spec in &file.imports {
            let had = old.resolve_one(from, language, spec);
            check(spec, had, new.resolve_one(from, language, spec));
        }
        if language == "py" {
            for spec in &file.sub_imports {
                let had = old.py_sub_import(from, spec);
                check(spec, had, new.py_sub_import(from, spec));
            }
        }
    }

    // The others link files by the names they declare.
    let by_name = |f: &&Arc<FileSnapshot>| {
        matches!(f.language.as_str(), "cs" | "php" | "kt" | "swift" | "rb")
    };
    let declaring: Vec<&Arc<FileSnapshot>> = gone.iter().filter(by_name).collect();
    if declaring.is_empty() {
        return broken;
    }
    let links = resolve_all(root, before, cache).imports;
    for file in files {
        let found = links.get(&file.path).into_iter().flatten();
        for target in found {
            let Some(deleted) = declaring.iter().find(|f| f.path == *target) else {
                continue;
            };
            let name = base(target);
            let stem = name.strip_suffix(ext(name)).unwrap_or(name);
            // Ruby requires name files, as do some of PHP's.
            let named = file.imports.iter().find(|spec| {
                let path = file.language == "rb" || spec.ends_with(".php");
                path && spec
                    .rsplit(['/', '.'])
                    .find(|part| !matches!(*part, "rb" | "php"))
                    == Some(stem)
            });
            // Unless imported as a file, what is used may only have moved.
            let moved = deleted
                .symbols
                .iter()
                .filter(|symbol| file.content.contains(&symbol.name))
                .all(|symbol| files.iter().any(|f| defines(f, symbol)));
            if named.is_none() && moved && !deleted.symbols.is_empty() {
                continue;
            }
            let spec = named.map_or(stem, String::as_str);
            broken.push(BrokenImport {
                importer: file.path.clone(),
                line: import_line(&file.content, spec, target),
                target: target.clone(),
            });
        }
    }
    broken
}

/// The line that imports `spec`, which resolved to `target`; 0 if none is seen.
fn import_line(content: &str, spec: &str, target: &str) -> usize {
    let name = base(target);
    let stem = name.strip_suffix(ext(name)).unwrap_or(name);
    let importing = |line: &str| {
        let line = line.trim_start();
        [
            "import", "from", "use ", "pub ", "mod ", "#", "require", "export", "using",
        ]
        .iter()
        .any(|word| line.starts_with(word))
            || line.contains("require(")
            || line.contains("import(")
    };
    let find = |wanted: &dyn Fn(&str) -> bool| content.lines().position(wanted).map(|at| at + 1);
    find(&|line| importing(line) && line.contains(spec))
        .or_else(|| find(&|line| line.contains(spec)))
        .or_else(|| find(&|line| importing(line) && line.contains(stem)))
        .unwrap_or(0)
}

/// The languages whose dependencies can be determined.
pub fn language_resolved(language: &str) -> bool {
    matches!(
        language,
        "go" | "js"
            | "ts"
            | "py"
            | "rs"
            | "c"
            | "cpp"
            | "rb"
            | "java"
            | "kt"
            | "proto"
            | "cs"
            | "php"
            | "swift"
    )
}

/// Whether a file can be used without any trace that names it, so that finding
/// no dependents says nothing.
fn unnameable(file: &FileSnapshot) -> bool {
    match file.language.as_str() {
        "swift" => swift::analyze(&file.path, &file.content).only_extends(),
        "kt" => jvm::analyze("kt", &file.content).only_operators(),
        "rb" => ruby::analyze(&file.content).only_reopens_core(),
        _ => false,
    }
}

/// Whether the dependents of a file are unknown rather than none.
pub fn dependents_unknown(file: &FileSnapshot, has_dependents: bool) -> bool {
    !language_resolved(&file.language) || (!has_dependents && unnameable(file))
}

/// Explains why dependency results for a file are unavailable, or returns ""
/// when imports of its language are resolved.
pub fn dependency_note(file_path: &str) -> String {
    let slashed = crate::util::to_slash(Path::new(file_path));
    let language = super::discover::detect_language(&slashed);
    if language.is_empty() || language_resolved(language) {
        return String::new();
    }
    format!(
        "Dependency data unavailable: {} imports are not resolved, so dependents cannot be determined.",
        super::language_name(language)
    )
}

impl super::Indexer {
    /// [`dependency_note`], also explaining files whose dependents cannot be
    /// found although their language is resolved.
    pub fn file_dependency_note(&self, file_path: &str) -> String {
        let note = dependency_note(file_path);
        let Some(file) = self.get_file_info(file_path).filter(|_| note.is_empty()) else {
            return note;
        };
        let used = !self.get_related(&file.path, 1, "dependents").is_empty();
        if used || !unnameable(&file) {
            return note;
        }
        "Dependency data unavailable: this file only extends types declared elsewhere, so dependents cannot be determined."
            .to_string()
    }
}
