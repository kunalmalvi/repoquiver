//! What a change takes away: imports that no longer resolve once files are
//! deleted, and code that still names definitions that are gone. Both compare
//! an earlier version of a file with the index.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use super::discover::detect_language;
use super::scan::{convert_symbols, is_binary};
use super::symbols::{find_identifier, symbols_touching_lines, CodeText};
use super::{lock, resolver, Indexer, MAX_FILE_SIZE};
use crate::git::LineRange;
use crate::model::{FileSnapshot, Symbol};
use crate::parser::is_test_path;
use crate::{parser, util};

/// Re-export chains followed from a changed file.
const MAX_REEXPORT_DEPTH: usize = 3;
/// The removed definitions looked for in each changed file.
const MAX_REMOVED: usize = 50;
/// The lines naming one removed definition that are listed. Past them, only the
/// first in each further file is, so that every such file is still known.
const MAX_LISTED_USES: usize = 1000;

/// An import of a file that has been deleted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrokenImport {
    pub importer: String,
    /// The line of the import, or 0 when it cannot be told.
    pub line: usize,
    /// The deleted file.
    pub target: String,
}

/// A definition that a change removed or renamed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemovedSymbol {
    pub name: String,
    /// Set when the bare name is also defined elsewhere, so that a use may be
    /// of that definition.
    pub ambiguous: bool,
    /// The files and lines that still name it, matched by name. Of very many,
    /// every file is here but not every line.
    pub uses: Vec<(String, usize)>,
    /// The lines left out of `uses`.
    pub more_uses: usize,
}

/// An earlier version of a file, parsed like an indexed one. `None` for a file
/// that would not be indexed.
pub fn parse_version(path: &str, content: &[u8]) -> Option<FileSnapshot> {
    let language = detect_language(path);
    if language.is_empty() || content.len() as u64 > MAX_FILE_SIZE || is_binary(content) {
        return None;
    }
    let mut file = FileSnapshot {
        path: path.to_string(),
        language: language.to_string(),
        content: String::from_utf8_lossy(content).into_owned(),
        ..FileSnapshot::default()
    };
    if let Some(parsed) = parser::parse_source(path, content) {
        file.imports = parsed.imports;
        file.exports = parsed.exports;
        file.symbols = convert_symbols(parsed.symbols);
        file.sub_imports = parsed.sub_imports;
        file.lexed = parsed.lexed;
        file.non_code = parsed.non_code;
    }
    Some(file)
}

impl Indexer {
    /// The imports left pointing at nothing by deleting `deleted`, each given
    /// as it was before. Files that still exist are ignored.
    pub fn broken_imports(&self, deleted: &[FileSnapshot]) -> Vec<BrokenImport> {
        let snapshot = self.snapshot();
        let mut seen: HashSet<&str> = snapshot.files.iter().map(|f| f.path.as_str()).collect();
        let gone: Vec<Arc<FileSnapshot>> = deleted
            .iter()
            .filter(|f| seen.insert(&f.path))
            .filter(|f| self.root.join(&f.path).symlink_metadata().is_err())
            .map(|f| Arc::new(f.clone()))
            .collect();
        if gone.is_empty() {
            return Vec::new();
        }
        let mut before = snapshot.files.clone();
        before.extend(gone.iter().cloned());
        before.sort_by(|a, b| a.path.cmp(&b.path));
        let mut broken = resolver::broken_imports(
            &self.root,
            &snapshot.files,
            &before,
            &gone,
            &mut lock(&self.facts),
        );
        broken.sort_by(|a, b| {
            (&a.target, &a.importer, a.line).cmp(&(&b.target, &b.importer, b.line))
        });
        broken.dedup_by(|a, b| a.target == b.target && a.importer == b.importer);
        broken
    }

    /// The exported definitions and functions of `before` that the `removed`
    /// lines took away: not in `now` (the file as indexed, or `None` when it
    /// was deleted), not moved, and not provided by an import there. `uses`
    /// lists the code that can see the file and still names them. `importers`
    /// adds files whose imports of it no longer resolve.
    pub fn removed_symbols(
        &self,
        before: &FileSnapshot,
        now: Option<&FileSnapshot>,
        removed: &[LineRange],
        importers: &[&str],
    ) -> Vec<RemovedSymbol> {
        let snapshot = self.snapshot();
        let kept: HashSet<String> = now
            .into_iter()
            .flat_map(|file| file.symbols.iter().map(Symbol::qualified_name))
            .collect();
        let mut listed = HashSet::new();
        let mut gone: Vec<&Symbol> = symbols_touching_lines(before, removed)
            .into_iter()
            .filter(|s| (is_public(before, s) || is_function(s)) && !is_implicit(before, s))
            .filter(|s| !kept.contains(&s.qualified_name()))
            // A removed type takes its members with it: report the type.
            .filter(|s| {
                let named = |f: &FileSnapshot| f.symbols.iter().any(|p| p.name == s.parent);
                s.parent.is_empty() || now.is_some_and(named) || !named(before)
            })
            .filter(|s| {
                !now.is_some_and(|now| {
                    still_written(before, now, s) || still_provides(now, &s.name)
                })
            })
            .filter(|s| listed.insert(s.qualified_name()))
            .collect();
        if !gone.is_empty() {
            let moved = moved_to(&snapshot.files, before, now);
            gone.retain(|s| !moved.contains(&(s.parent.as_str(), s.name.as_str())));
            gone.truncate(MAX_REMOVED);
        }
        if gone.is_empty() {
            return Vec::new();
        }

        let mut files: HashMap<&str, &FileSnapshot> = HashMap::new();
        let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
        for file in &snapshot.files {
            files.insert(&file.path, file);
            for dependency in &file.resolved_imports {
                dependents.entry(dependency).or_default().push(&file.path);
            }
        }
        if let Some(now) = now {
            files.insert(&now.path, now);
        }
        let directory = util::dir(&before.path);
        // A Go import names the package, so after a file is deleted its
        // importers are those of the files beside it.
        let beside = snapshot
            .files
            .iter()
            .filter(|f| before.language == "go" && f.language == "go")
            .filter(|f| util::dir(&f.path) == directory)
            .map(|f| f.path.as_str());
        let direct: Vec<&str> = [Some(before), now]
            .into_iter()
            .flatten()
            .map(|f| f.path.as_str())
            .chain(beside)
            .flat_map(|path| dependents.get(path).into_iter().flatten())
            .chain(importers)
            .copied()
            .collect();

        // The files to look at for each symbol, and where it can come from.
        let mut wanted: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        let mut sources = Vec::new();
        for (at, symbol) in gone.iter().enumerate() {
            let name = symbol.name.as_str();
            let public = is_public(before, symbol);
            let mut visible: HashSet<&str> = now.iter().map(|f| f.path.as_str()).collect();
            // Packages see their files without an import.
            let package = matches!(before.language.as_str(), "go" | "java" | "kt");
            // These name declarations, or link to them, from anywhere.
            let anywhere = matches!(
                before.language.as_str(),
                "cs" | "rb" | "php" | "swift" | "c" | "cpp"
            );
            if package || (anywhere && public) {
                visible.extend(
                    snapshot
                        .files
                        .iter()
                        .filter(|f| family(&f.language) == family(&before.language))
                        .filter(|f| !package || util::dir(&f.path) == directory)
                        .map(|f| f.path.as_str()),
                );
            }
            let mut modules = HashSet::from([module_name(&before.path)]);
            // Python imports "private" names too.
            if public || before.language == "py" {
                let mut followed = HashSet::new();
                let mut frontier = direct.clone();
                for _ in 0..MAX_REEXPORT_DEPTH {
                    let mut next = Vec::new();
                    for path in frontier {
                        visible.insert(path);
                        let passes_on = |f: &&FileSnapshot| reexports(f, name);
                        if followed.insert(path) && files.get(path).is_some_and(passes_on) {
                            modules.insert(module_name(path));
                            next.extend(dependents.get(path).into_iter().flatten().copied());
                        }
                    }
                    frontier = next;
                }
            }
            for path in visible {
                wanted.entry(path).or_default().push(at);
            }
            sources.push(modules);
        }

        let mut uses = vec![(Vec::new(), 0); gone.len()];
        for (path, symbols) in wanted {
            let Some(&file) = files.get(path) else {
                continue;
            };
            let named: Vec<usize> = symbols
                .into_iter()
                .filter(|&at| file.content.contains(&gone[at].name))
                .collect();
            if named.is_empty() {
                continue;
            }
            let text = CodeText::new(file);
            for at in named {
                find_uses(file, &text, before, gone[at], &sources[at], &mut uses[at]);
            }
        }
        // A C header only declares.
        let defined: HashSet<&str> = snapshot
            .files
            .iter()
            .filter(|f| !is_header(&f.path))
            .flat_map(|f| f.symbols.iter().map(|s| s.name.as_str()))
            .collect();
        gone.into_iter()
            .zip(uses)
            // Unused private functions and tests leave nothing to follow up.
            .filter(|(symbol, (uses, _))| {
                !uses.is_empty() || (is_public(before, symbol) && !is_test_path(&before.path))
            })
            .map(|(symbol, (uses, more_uses))| RemovedSymbol {
                name: symbol.qualified_name(),
                ambiguous: defined.contains(symbol.name.as_str()),
                uses,
                more_uses,
            })
            .collect()
    }
}

/// Adds the lines of `file` that name a symbol gone from `before`, which can be
/// imported from the modules in `sources`.
fn find_uses(
    file: &FileSnapshot,
    text: &CodeText,
    before: &FileSnapshot,
    symbol: &Symbol,
    sources: &HashSet<String>,
    (uses, more): &mut (Vec<(String, usize)>, usize),
) {
    let name = symbol.name.as_str();
    // A file with its own definition of the name means that one.
    let own = |d: &Symbol| d.name == name && (d.parent.is_empty() || !symbol.parent.is_empty());
    if file.symbols.iter().any(own) {
        return;
    }
    if imports_as(file, text, name) {
        return;
    }
    // Moved, with this file updated to import it from its new home.
    let from = imported_from(file, text, name);
    if !from.is_empty() && from.iter().all(|module| !sources.contains(module)) {
        return;
    }
    // Go names its own package's function "Name" and another's "pkg.Name".
    let go = file.language == "go" && symbol.parent.is_empty();
    let same_package = util::dir(&file.path) == util::dir(&before.path);
    for (index, line) in text.code().split('\n').enumerate() {
        let used = find_identifier(line, name)
            .is_some_and(|at| !go || line[..at].ends_with('.') != same_package);
        if !used {
            continue;
        }
        if uses.len() < MAX_LISTED_USES || uses.last().is_some_and(|(path, _)| *path != file.path) {
            uses.push((file.path.clone(), index + 1));
        } else {
            *more += 1;
        }
    }
}

/// Whether a Python or JavaScript file imports something else as `name`.
fn imports_as(file: &FileSnapshot, text: &CodeText, name: &str) -> bool {
    matches!(file.language.as_str(), "py" | "js" | "ts")
        && text.code().split('\n').any(|line| {
            let line = line.trim();
            // One line of an import, or an entry of one spread over several.
            let listed =
                line.starts_with("import ") || line.starts_with("from ") || line.ends_with(',');
            listed
                && find_identifier(line, name)
                    .is_some_and(|at| line[..at].trim_end().ends_with(" as"))
        })
}

/// What a module is called in an import: the file's name without its extension,
/// or the directory's for a package or directory index.
fn module_name(path: &str) -> String {
    let name = util::base(path);
    let stem = name.strip_suffix(util::ext(name)).unwrap_or(name);
    if stem == "__init__" || stem == "index" {
        util::base(&util::dir(path)).to_string()
    } else {
        stem.to_string()
    }
}

/// The modules a Python or JavaScript file imports `name` from, where the
/// import says which.
fn imported_from(file: &FileSnapshot, text: &CodeText, name: &str) -> Vec<String> {
    match file.language.as_str() {
        "py" => file
            .sub_imports
            .iter()
            .filter_map(|i| i.rsplit_once('.'))
            .filter(|&(_, imported)| imported == name)
            .map(|(module, _)| module.rsplit('.').next().unwrap_or_default().to_string())
            .filter(|module| !module.is_empty())
            .collect(),
        "js" | "ts" => js_sources(text, name)
            .into_iter()
            .map(|source| {
                let mut module = util::base(source);
                let known = [".js", ".jsx", ".mjs", ".cjs", ".ts", ".tsx", ".mts", ".cts"];
                if known.contains(&util::ext(module)) {
                    module = &module[..module.len() - util::ext(module).len()];
                }
                module.to_string()
            })
            // "." and "./index" name the directory they are in.
            .filter(|module| !matches!(module.as_str(), "." | ".." | "index" | ""))
            .collect(),
        _ => Vec::new(),
    }
}

/// The module paths of the JavaScript imports and re-exports that mention
/// `name`, including statements over several lines.
fn js_sources<'a>(text: &'a CodeText, name: &str) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut mentioned = false;
    let mut open = false;
    for (raw, code) in text.raw().split('\n').zip(text.code().split('\n')) {
        let line = code.trim_start();
        let starts = line.starts_with("import ")
            || line.starts_with("import{")
            || line.starts_with("export {")
            || line.starts_with("export{")
            || line.contains("require(");
        if starts {
            (open, mentioned) = (true, false);
        }
        if !open {
            continue;
        }
        mentioned |= find_identifier(code, name).is_some();
        if let Some(source) = raw.rsplit(['"', '\'']).nth(1) {
            if mentioned {
                found.push(source);
            }
            open = false;
        } else if code.contains(';') {
            open = false;
        }
    }
    found
}

/// Whether the line that defined a symbol is still there, as when the file no
/// longer parses.
fn still_written(before: &FileSnapshot, now: &FileSnapshot, symbol: &Symbol) -> bool {
    // Seen under another parent, it was moved there.
    if now.symbols.iter().any(|s| s.name == symbol.name) {
        return false;
    }
    // Without comments, so that commenting a definition out removes it.
    let (old, new) = (CodeText::new(before), CodeText::new(now));
    let line = symbol.location.line.saturating_sub(1);
    let Some(definition) = old.code().split('\n').nth(line) else {
        return false;
    };
    let count = |text: &CodeText| text.code().split('\n').filter(|&l| l == definition).count();
    definition.contains(&symbol.name) && count(&new) >= count(&old)
}

/// Whether a definition is run without being named, such as a constructor.
fn is_implicit(file: &FileSnapshot, symbol: &Symbol) -> bool {
    let name = symbol.name.as_str();
    if symbol.parent.is_empty() {
        return file.language == "go" && name == "init";
    }
    name == symbol.parent
        || name.starts_with("__")
        || matches!(name, "constructor" | "initialize" | "init")
}

/// Whether `file` still offers `name` without defining it: a re-export or an
/// alias.
fn still_provides(file: &FileSnapshot, name: &str) -> bool {
    let text = CodeText::new(file);
    let mut lines = text.code().split('\n');
    match file.language.as_str() {
        "py" => {
            file.sub_imports
                .iter()
                .any(|i| i.rsplit('.').next() == Some(name))
                || lines.any(|line| {
                    let assigns = line.strip_prefix(name).is_some_and(|rest| {
                        let rest = rest.trim_start();
                        rest.starts_with(':') || (rest.starts_with('=') && !rest.starts_with("=="))
                    });
                    assigns
                        || (line.starts_with("import ") && find_identifier(line, name).is_some())
                })
        }
        "js" | "ts" => {
            !js_sources(&text, name).is_empty()
                || lines.any(|line| {
                    let member = format!("exports.{name}");
                    let key = format!("{name}:");
                    find_identifier(line, name).is_some()
                        && (line.contains(&member)
                            || (line.contains("module.exports") && line.contains(&key)))
                })
        }
        "rs" => {
            let item = format!("::{name}");
            file.imports.iter().any(|i| i.ends_with(&item))
                && lines.any(|line| line.trim_start().starts_with("pub") && line.contains("use "))
        }
        _ => false,
    }
}

/// Whether importers of `file` may get `name` through it.
fn reexports(file: &FileSnapshot, name: &str) -> bool {
    let named = file.content.contains(name);
    if file.exports.iter().any(|e| e == name) || (named && still_provides(file, name)) {
        return true;
    }
    if !file.content.contains('*') {
        return false;
    }
    let text = CodeText::new(file);
    let found = text.code().split('\n').any(|line| {
        let line = line.trim();
        line.starts_with("export *")
            || (line.starts_with("from ") && line.ends_with("import *"))
            || (line.starts_with("pub use ") && line.ends_with("*;"))
    });
    found
}

/// The definitions, as parent and name, of the other files that serve the same
/// callers as `before`: where one removed from it may have moved.
fn moved_to<'a>(
    files: &'a [Arc<FileSnapshot>],
    before: &FileSnapshot,
    now: Option<&FileSnapshot>,
) -> HashSet<(&'a str, &'a str)> {
    let language = before.language.as_str();
    let package = matches!(language, "go" | "java" | "kt");
    // These find a definition by its name, wherever it is.
    let anywhere = matches!(language, "c" | "cpp" | "cs" | "rb" | "php" | "swift");
    // Elsewhere the import path names the file, so only the same module under
    // another file name serves: "m.py" turned into "m/__init__.py".
    let module = |path: &str| {
        let stem = path.strip_suffix(util::ext(path)).unwrap_or(path);
        ["/mod", "/index", "/__init__"]
            .iter()
            .find_map(|index| stem.strip_suffix(index))
            .unwrap_or(stem)
            .to_string()
    };
    let (directory, own) = (util::dir(&before.path), module(&before.path));
    files
        .iter()
        .filter(|f| {
            f.path != before.path
                && now.is_none_or(|now| now.path != f.path)
                && family(&f.language) == family(language)
                && (anywhere
                    || (package && util::dir(&f.path) == directory)
                    || module(&f.path) == own)
                && !is_header(&f.path)
        })
        .flat_map(|f| &f.symbols)
        .map(|s| (s.parent.as_str(), s.name.as_str()))
        .collect()
}

fn is_header(path: &str) -> bool {
    matches!(util::ext(path), ".h" | ".hh" | ".hpp")
}

/// Whether `file` has a definition of the same qualified name.
pub(super) fn defines(file: &FileSnapshot, symbol: &Symbol) -> bool {
    file.symbols
        .iter()
        .any(|s| s.name == symbol.name && s.parent == symbol.parent)
}

/// Whether other files can use a symbol. The PHP parser does not mark classes
/// as exported.
fn is_public(file: &FileSnapshot, symbol: &Symbol) -> bool {
    symbol.exported || (file.language == "php" && symbol.parent.is_empty())
}

/// Languages whose files can use each other's definitions.
pub(crate) fn family(language: &str) -> &str {
    match language {
        "c" | "cpp" => "c",
        "java" | "kt" => "jvm",
        "js" | "ts" => "js",
        other => other,
    }
}

fn is_function(symbol: &Symbol) -> bool {
    let kind = symbol.kind.to_lowercase();
    kind.ends_with("function") || kind.ends_with("method")
}
