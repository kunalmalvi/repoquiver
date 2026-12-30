//! Other names that imports and exports give a symbol: `export { A as B }`,
//! `import { A as B }`, `const { A: B } = require(…)`, and Python's
//! `from m import a as b`. Uses of `B` are uses of `A`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use regex::Regex;

use super::CodeText;
use crate::indexer::parallel_map;
use crate::model::FileSnapshot;

/// How many imports may lie between an alias and the symbol's definition.
const MAX_HOPS: usize = 4;

static JS_CLAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(import|export)\s+(?:type\s+)?(?:[\w$]+\s*,\s*)?\{([^{}]*)\}")
        .expect("valid pattern")
});
static JS_REQUIRE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{([^{}]*)\}\s*=\s*(?:await\s+)?require\b").expect("valid pattern")
});
static JS_NAMESPACE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bimport\s*\*\s*as\s+([\w$]+)|\b([\w$]+)\s*=\s*require\s*\(")
        .expect("valid pattern")
});
static JS_STAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bexport\s*\*\s*from\b").expect("valid pattern"));
static PY_FROM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*from[ \t]+[.\w]+[ \t]+import\b[ \t]*(\([^()]*\)|[^\n]*)")
        .expect("valid pattern")
});
static PY_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*import[ \t]+([\w.]+)(?:[ \t]+as[ \t]+(\w+))?").expect("valid pattern")
});

/// An alias as one file uses it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Alias {
    /// What to look for: the alias, or `namespace.alias`.
    pub text: String,
    pub name: String,
}

impl Alias {
    fn plain(name: &str) -> Self {
        Alias {
            text: name.to_string(),
            name: name.to_string(),
        }
    }
}

/// One name of an import or export clause.
struct Entry<'a> {
    imported: &'a str,
    local: &'a str,
    /// An `export` clause, or an import anyone can import again.
    exported: bool,
}

fn javascript(language: &str) -> bool {
    matches!(language, "js" | "ts")
}

/// The entries of every import and export clause in a file's code.
fn entries<'a>(language: &str, code: &'a str) -> Vec<Entry<'a>> {
    let mut found = Vec::new();
    let mut add = |list: &'a str, separator: &str, exported: bool| {
        for item in list.trim_matches(['(', ')', ';', ' ']).split(',') {
            let mut words = item
                .split(|c: char| c.is_whitespace() || separator.contains(c) || c == '\\')
                .filter(|word| !word.is_empty() && *word != "type");
            let Some(imported) = words.next() else {
                continue;
            };
            let local = match (words.next(), words.next()) {
                (Some("as"), Some(local)) => local,
                (Some(local), None) if separator == ":" => local,
                _ => imported,
            };
            found.push(Entry {
                imported,
                local,
                exported,
            });
        }
    };
    if javascript(language) {
        for clause in JS_CLAUSE.captures_iter(code) {
            if let (Some(keyword), Some(list)) = (clause.get(1), clause.get(2)) {
                add(list.as_str(), "", keyword.as_str() == "export");
            }
        }
        for list in JS_REQUIRE.captures_iter(code).filter_map(|c| c.get(1)) {
            add(list.as_str(), ":", false);
        }
    } else {
        for list in PY_FROM.captures_iter(code).filter_map(|c| c.get(1)) {
            // A module's imports are its attributes, so others can import them.
            add(list.as_str(), "", true);
        }
    }
    found
}

/// The names a file knows whole modules by.
fn namespaces<'a>(language: &str, code: &'a str) -> Vec<&'a str> {
    if javascript(language) {
        return JS_NAMESPACE
            .captures_iter(code)
            .filter_map(|c| c.get(1).or(c.get(2)))
            .map(|m| m.as_str())
            .collect();
    }
    let modules = PY_IMPORT
        .captures_iter(code)
        .filter_map(|c| c.get(2).or(c.get(1)));
    modules
        .map(|m| m.as_str())
        .chain(entries(language, code).into_iter().map(|e| e.local))
        .collect()
}

/// Whether `name` is somewhere followed by what renames it: a quick look before
/// the file is read properly.
fn may_rename(file: &FileSnapshot, name: &str) -> bool {
    let requires = javascript(&file.language) && file.content.contains("require");
    (javascript(&file.language) || file.language == "py")
        && file.content.match_indices(name).any(|(at, _)| {
            let after = file.content[at + name.len()..].trim_start();
            after.starts_with("as ") || requires && after.starts_with(':')
        })
}

/// The aliases of `name` in use, by the position of the file using them.
/// `definers` are the files that define the symbol: an alias counts when its
/// imports lead to one of them. `naming` are the only files that hold the name,
/// ascending, where that is known.
pub(super) fn aliases_of(
    files: &[Arc<FileSnapshot>],
    name: &str,
    definers: &HashSet<&str>,
    naming: Option<&[usize]>,
) -> BTreeMap<usize, BTreeSet<Alias>> {
    let mut uses: BTreeMap<usize, BTreeSet<Alias>> = BTreeMap::new();
    if definers.is_empty() {
        return uses;
    }
    // The files that rename `name`, and to what.
    let positions: Vec<usize> = (0..files.len()).collect();
    let renames: Vec<Vec<(String, bool)>> = parallel_map(&positions, |&at| {
        let file = &files[at];
        if naming.is_some_and(|naming| naming.binary_search(&at).is_err())
            || !may_rename(file, name)
        {
            return Vec::new();
        }
        let text = CodeText::new(file);
        entries(&file.language, text.code())
            .into_iter()
            .filter(|e| e.imported == name && e.local != name && e.local != "default")
            .map(|e| {
                let exported = e.exported || file.exports.iter().any(|x| x == e.local);
                (e.local.to_string(), exported)
            })
            .collect()
    });
    if renames.iter().all(Vec::is_empty) {
        return uses;
    }

    let positions: HashMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(at, f)| (f.path.as_str(), at))
        .collect();
    let mut importers: Vec<Vec<usize>> = vec![Vec::new(); files.len()];
    for (at, file) in files.iter().enumerate() {
        for dependency in &file.resolved_imports {
            if let Some(&target) = positions.get(dependency.as_str()) {
                importers[target].push(at);
            }
        }
    }
    let mut near: HashSet<usize> = definers
        .iter()
        .filter_map(|path| positions.get(path).copied())
        .collect();
    let mut level: Vec<usize> = near.iter().copied().collect();
    for _ in 0..MAX_HOPS {
        level = level
            .iter()
            .flat_map(|&at| importers[at].iter().copied())
            .filter(|&at| near.insert(at))
            .collect();
    }

    // Each file that gives an alias to others, with the alias.
    let mut pending: Vec<(usize, String)> = Vec::new();
    for (at, renamed) in renames.into_iter().enumerate() {
        if !near.contains(&at) {
            continue;
        }
        for (alias, exported) in renamed {
            uses.entry(at).or_default().insert(Alias::plain(&alias));
            if exported {
                pending.push((at, alias));
            }
        }
    }
    let mut seen: HashSet<(usize, String)> = pending.iter().cloned().collect();
    while let Some((source, alias)) = pending.pop() {
        for &at in &importers[source] {
            let file = &files[at];
            let text = CodeText::new(file);
            let code = text.code();
            let mut again = Vec::new();
            let mut named = false;
            for entry in entries(&file.language, code) {
                if entry.imported != alias {
                    continue;
                }
                named = true;
                uses.entry(at)
                    .or_default()
                    .insert(Alias::plain(entry.local));
                if entry.exported || file.exports.iter().any(|x| x == entry.local) {
                    again.push(entry.local.to_string());
                }
            }
            if !named {
                if javascript(&file.language) && JS_STAR.is_match(code) {
                    again.push(alias.clone());
                }
                if file.content.contains(&alias) {
                    for module in namespaces(&file.language, code) {
                        uses.entry(at).or_default().insert(Alias {
                            text: format!("{module}.{alias}"),
                            name: alias.clone(),
                        });
                    }
                }
            }
            for next in again {
                if seen.insert((at, next.clone())) {
                    pending.push((at, next));
                }
            }
        }
    }
    uses
}
