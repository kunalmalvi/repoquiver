//! Kotlin and Java. A Kotlin file name says nothing about what it declares, and
//! neither language needs a single-class import within a package or after a
//! wildcard one, so imports, same-package references, and qualified names are
//! matched against the top-level declarations of each package.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lex::{self, Dialect, References, MAX_NAME_BYTES};
use super::paths::PathResolver;
use super::{closest, link, Links};
use crate::model::FileSnapshot;
use crate::parser::is_test_path;
use crate::util::dir;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Type,
    Function,
    Property,
}

/// How far the name of a function or property is looked for after its keyword,
/// which bounds the reading of type arguments that are never closed.
const MAX_HEADER_BYTES: usize = 1024;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Declaration {
    name: String,
    kind: Kind,
    extension: bool,
    operator: bool,
}

struct Import {
    name: String,
    wildcard: bool,
    /// The name of `import a.b.C as D`.
    alias: Option<String>,
}

#[derive(Default)]
pub(super) struct Facts {
    package: String,
    imports: Vec<Import>,
    declarations: Vec<Declaration>,
    /// Types declared at any depth, which hide others of the same name.
    types: HashSet<String>,
    refs: References,
}

impl Facts {
    /// Operators are used through symbols such as `+` and `[]`.
    pub(super) fn only_operators(&self) -> bool {
        !self.declarations.is_empty() && self.declarations.iter().all(|d| d.operator)
    }
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("valid pattern")
}

/// A function's own name, which is no reference to another function.
static FUNCTION_NAME: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bfun\s+(?:<[^(){}]*>\s*)?(?:[\w<>?]+\.)*(\w+)\s*\("));
static PACKAGE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?m)^[ \t]*package[ \t]+([\w.]+)[ \t]*;?"));
static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?m)^[ \t]*import[ \t]+(?:static[ \t]+)?([\w.]*\w)(\.\*)?",
        r"(?:[ \t]+as[ \t]+(\w+))?[ \t]*;?",
    ))
});

pub(super) fn analyze(language: &str, content: &str) -> Facts {
    let dialect = if language == "kt" {
        Dialect::Kotlin
    } else {
        Dialect::Java
    };
    let code = lex::code_only(content, dialect);
    let mut facts = Facts::default();
    let mut blanked = Vec::new();
    if let Some(found) = PACKAGE.captures(&code) {
        facts.package = found[1].to_string();
        blanked.extend(found.get(0).map(|m| m.range()));
    }
    for found in IMPORT.captures_iter(&code) {
        // Looking a longer one up segment by segment would be quadratic.
        if found[1].len() <= MAX_NAME_BYTES {
            facts.imports.push(Import {
                name: found[1].to_string(),
                wildcard: found.get(2).is_some(),
                alias: found.get(3).map(|m| m.as_str().to_string()),
            });
        }
        blanked.extend(found.get(0).map(|m| m.range()));
    }
    let code = lex::blank_ranges(&code, &blanked);
    (facts.declarations, facts.types) = declarations(&code, dialect);
    // Overloads link the same files, and every use of the name reads them all.
    let mut seen = HashSet::new();
    facts.declarations.retain(|d| seen.insert(d.clone()));
    let names: Vec<_> = FUNCTION_NAME
        .captures_iter(&code)
        .filter_map(|c| c.get(1).map(|m| m.range()))
        .collect();
    facts.refs = lex::references(&lex::blank_ranges(&code, &names), dialect);
    if dialect == Dialect::Java {
        // Java can only name types here, which are capitalized; keeping every
        // local and member of a large project would cost memory.
        let capital = |name: &String| name.contains(char::is_uppercase);
        facts.refs.names.retain(capital);
        facts.refs.chains.retain(|chain| chain.iter().any(capital));
        facts.refs.members = HashSet::new();
        facts.refs.calls = HashSet::new();
        facts.refs.names.shrink_to_fit();
        facts.refs.chains.shrink_to_fit();
        facts.types.shrink_to_fit();
    }
    facts
}

/// The declarations outside all braces and parentheses, and the names of the
/// types declared anywhere.
fn declarations(code: &str, dialect: Dialect) -> (Vec<Declaration>, HashSet<String>) {
    let mut found = Vec::new();
    let mut types = HashSet::new();
    let mut depth = 0usize;
    let mut operator = false;
    let mut at = 0;
    while let Some(c) = code[at..].chars().next() {
        match c {
            '{' | '(' => depth += 1,
            '}' | ')' => depth = depth.saturating_sub(1),
            '\n' => operator = false,
            _ => {}
        }
        if !(c.is_alphanumeric() || c == '_') {
            at += c.len_utf8();
            continue;
        }
        let word = word_at(code, at);
        at += word.len();
        let kind = match (dialect, word) {
            (_, "operator") => {
                operator = true;
                continue;
            }
            (_, "class" | "interface") => Kind::Type,
            (Dialect::Kotlin, "object" | "typealias") => Kind::Type,
            (Dialect::Java, "enum" | "record") => Kind::Type,
            (Dialect::Kotlin, "fun") => Kind::Function,
            (Dialect::Kotlin, "val" | "var") => Kind::Property,
            _ => continue,
        };
        if depth > 0 && kind != Kind::Type {
            continue;
        }
        let rest = &code[at..];
        let (name, extension) = if kind == Kind::Type {
            (word_at(rest.trim_start(), 0), false)
        } else {
            let rest = rest.trim_start();
            member_name(&rest[..lex::floor_boundary(rest, MAX_HEADER_BYTES)], kind)
        };
        // "fun interface" is named by the word after "interface".
        if name.is_empty() || (kind == Kind::Function && name == "interface") {
            continue;
        }
        if kind == Kind::Type && name.len() <= MAX_NAME_BYTES {
            types.insert(name.to_string());
        }
        if depth > 0 {
            continue;
        }
        found.push(Declaration {
            name: name.to_string(),
            kind,
            extension,
            operator,
        });
    }
    (found, types)
}

fn word_at(code: &str, at: usize) -> &str {
    let rest = &code[at..];
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    &rest[..end]
}

/// The name declared after `fun`, `val`, or `var`, and whether it has a
/// receiver, as in `fun <T> List<T>.second()`.
fn member_name(rest: &str, kind: Kind) -> (&str, bool) {
    let mut head = rest.trim_start();
    let mut angles = 0usize;
    if head.starts_with('<') {
        for (at, c) in head.char_indices() {
            angles += usize::from(c == '<');
            angles = angles.saturating_sub(usize::from(c == '>'));
            if angles == 0 {
                head = head[at + 1..].trim_start();
                break;
            }
        }
    }
    let mut angles = 0usize;
    // The last '.' outside type arguments separates the receiver.
    let mut dot = None;
    let mut end = head.len();
    let stops = if kind == Kind::Function {
        "({=\n"
    } else {
        ":=({\n"
    };
    for (at, c) in head.char_indices() {
        if angles == 0 && stops.contains(c) {
            end = at;
            break;
        }
        match c {
            '<' => angles += 1,
            '>' => angles = angles.saturating_sub(1),
            '.' if angles == 0 => dot = Some(at),
            _ => {}
        }
    }
    let name = &head[dot.map_or(0, |at| at + 1)..end];
    let name = name.trim_start();
    (word_at(name, 0), dot.is_some())
}

#[derive(Clone, Copy)]
struct Entry<'a> {
    path: &'a str,
    declaration: &'a Declaration,
    test: bool,
}

/// Declarations by package, then name.
type Index<'a> = HashMap<&'a str, HashMap<&'a str, Vec<Entry<'a>>>>;

/// The declarations an import or qualified name reaches: `a.b.C` is `C` in
/// package `a.b`, or a member of `b` in package `a`.
fn qualified<'i, 'a>(index: &'i Index<'a>, name: &str) -> Option<&'i Vec<Entry<'a>>> {
    let mut end = name.len();
    loop {
        let start = name[..end].rfind('.');
        let package = start.map_or("", |at| &name[..at]);
        let found = index
            .get(package)
            .and_then(|names| names.get(&name[start.map_or(0, |at| at + 1)..end]));
        match start {
            Some(at) if found.is_none() => end = at,
            _ => return found,
        }
    }
}

/// Test files of a package are not offered to its other files.
fn offered<'a>(entries: &[Entry<'a>], test: bool) -> Vec<Entry<'a>> {
    entries
        .iter()
        .filter(|e| test || !e.test)
        .copied()
        .collect()
}

/// Imported and fully qualified names go to `links`. What a package shares
/// without any import goes to `weak`: such files use each other freely, so
/// these links are never part of an import cycle.
pub(super) fn link_all(
    files: &[(&FileSnapshot, &Facts)],
    paths: &mut PathResolver,
    links: &mut Links,
    weak: &mut Links,
) {
    let mut index = Index::new();
    for &(file, facts) in files {
        let names = index.entry(&facts.package).or_default();
        // What a script declares is local to it.
        let script = file.path.ends_with(".kts");
        for declaration in facts.declarations.iter().filter(|_| !script) {
            names.entry(&declaration.name).or_default().push(Entry {
                path: &file.path,
                declaration,
                test: is_test_path(&file.path),
            });
        }
    }

    for &(file, facts) in files {
        let from = file.path.as_str();
        let kotlin = file.language == "kt";
        let test = is_test_path(from);
        let used = |links: &mut Links, entries: &[Entry], extensions_only: bool| {
            let entries: Vec<&Entry> = entries
                .iter()
                .filter(|e| !extensions_only || e.declaration.extension)
                .collect();
            // A name declared here shadows other types of the same name.
            if entries
                .iter()
                .any(|e| e.path == from && e.declaration.kind == Kind::Type)
            {
                return;
            }
            let (types, others): (Vec<&Entry>, Vec<&Entry>) = entries
                .into_iter()
                .partition(|e| e.declaration.kind == Kind::Type);
            link(links, from, closest(from, types.iter().map(|e| e.path)));
            // Java names no Kotlin function or property by itself. Overloads
            // may be spread over several files.
            if kotlin {
                link(links, from, others.iter().map(|e| e.path));
            }
        };
        // Without an import, code cannot mean what only tests declare.
        let reachable = |entries: &[Entry]| test || entries.iter().any(|e| !e.test);

        let mut wildcards = BTreeSet::new();
        // Names that a single import binds hide those of any package.
        let mut imported = HashSet::new();
        for import in &facts.imports {
            if import.wildcard {
                if index.contains_key(import.name.as_str()) {
                    wildcards.insert(import.name.as_str());
                } else if let Some(entries) = qualified(&index, &import.name) {
                    used(links, entries, false);
                }
                continue;
            }
            let last = import.name.rsplit('.').next().unwrap_or(&import.name);
            imported.insert(import.alias.as_deref().unwrap_or(last));
            let found = qualified(&index, &import.name);
            if kotlin {
                if let Some(entries) = found {
                    used(links, entries, false);
                } else {
                    let targets = paths.jvm_import(from, &import.name);
                    link(links, from, targets.iter().map(String::as_str));
                }
            } else if let Some(entries) = found {
                if paths.jvm_import(from, &import.name).is_empty() {
                    used(links, entries, false);
                }
            }
        }
        wildcards.remove(facts.package.as_str());

        let own = index.get(facts.package.as_str());
        // Unrelated Java files all over a repository declare no package.
        let near = !kotlin && facts.package.is_empty();
        for (names, members) in [(&facts.refs.names, false), (&facts.refs.members, true)] {
            for name in names {
                if !members && (imported.contains(name.as_str()) || facts.types.contains(name)) {
                    continue;
                }
                let mine = own.and_then(|names| names.get(name.as_str()));
                let mut shadowed = false;
                if let Some(entries) = mine.filter(|e| reachable(e)) {
                    let mut entries = offered(entries, test);
                    if near {
                        entries.retain(|e| dir(e.path) == dir(from));
                    }
                    used(weak, &entries, members);
                    shadowed = entries.iter().any(|e| e.declaration.kind == Kind::Type);
                }
                // A type of the package itself wins over a wildcard import.
                if shadowed && !members {
                    continue;
                }
                for package in &wildcards {
                    let found = index.get(package).and_then(|n| n.get(name.as_str()));
                    if let Some(entries) = found.filter(|e| reachable(e)) {
                        used(links, &offered(entries, test), members);
                    }
                }
            }
        }
        for chain in &facts.refs.chains {
            for split in 1..chain.len() {
                let package = chain[..split].join(".");
                let found = index
                    .get(package.as_str())
                    .and_then(|names| names.get(chain[split].as_str()));
                if let Some(entries) = found {
                    used(links, entries, false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn hostile_files_are_analyzed_quickly() {
        let started = Instant::now();
        // Type arguments that never close were read to the end of the file.
        for line in ["val <\n", "fun <a\n", "var a<<\n"] {
            analyze("kt", &line.repeat(20_000));
        }
        // Each segment of an import was looked up in turn.
        let facts = analyze("kt", &format!("import {}a\n", "a.".repeat(100_000)));
        assert!(facts.imports.is_empty());
        // Every use of a name reads all of its declarations.
        let facts = analyze("kt", &"val a = 1\n".repeat(40_000));
        assert_eq!(facts.declarations.len(), 1);
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
    }
}
