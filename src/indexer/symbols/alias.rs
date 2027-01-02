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

/// `import X from "…"` and `X = require("…")`: what a file calls a module's
/// default export, and the module as written.
static JS_DEFAULT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?m)\bimport\s+([\w$]+)\s*(?:,\s*(?:\{[^{}]*\}|\*\s*as\s+[\w$]+)\s*)?from\s*['"]([^'"\n]+)['"]"#,
        r#"|\b(?:const|let|var)\s+([\w$]+)\s*=\s*require\s*\(\s*['"]([^'"\n]+)['"]\s*\)\s*(?:;|$)"#,
    ))
    .expect("valid pattern")
});

/// An alias as one file uses it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Alias {
    /// What to look for: the alias, or `namespace.alias`.
    pub text: String,
    pub name: String,
    /// The file imports the module's default export under this name, so it
    /// means the symbol and nothing else.
    pub imported: bool,
}

impl Alias {
    fn plain(name: &str) -> Self {
        Alias {
            text: name.to_string(),
            name: name.to_string(),
            imported: false,
        }
    }
}

/// One name of an import or export clause.
struct Entry<'a> {
    imported: &'a str,
    local: &'a str,
    /// An `export` clause, or an import anyone can import again.
    exported: bool,
    /// Whether the file itself can use `local`: what it only exports under
    /// that name it cannot.
    bound: bool,
}

fn javascript(language: &str) -> bool {
    matches!(language, "js" | "ts")
}

/// The entries of every import and export clause in a file's code.
fn entries<'a>(language: &str, code: &'a str) -> Vec<Entry<'a>> {
    let mut found = Vec::new();
    let mut add = |list: &'a str, separator: &str, exported: bool, bound: bool| {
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
                bound,
            });
        }
    };
    if javascript(language) {
        for clause in JS_CLAUSE.captures_iter(code) {
            if let (Some(keyword), Some(list)) = (clause.get(1), clause.get(2)) {
                let export = keyword.as_str() == "export";
                add(list.as_str(), "", export, !export);
            }
        }
        for list in JS_REQUIRE.captures_iter(code).filter_map(|c| c.get(1)) {
            add(list.as_str(), ":", false, true);
        }
    } else {
        for list in PY_FROM.captures_iter(code).filter_map(|c| c.get(1)) {
            // A module's imports are its attributes, so others can import them.
            add(list.as_str(), "", true, true);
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

/// The names bound to `name` as a value, as in `const bigint = Big.create;`
/// (`value` being "Big.create"), in one of the files that define it.
pub(super) fn value_aliases(file: &FileSnapshot, value: &str) -> Vec<(String, usize)> {
    let script = javascript(&file.language);
    if !(script || file.language == "py") || !file.content.contains(value) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (at, line) in file.content.lines().enumerate() {
        // At the top level only: an indented one is a local.
        if line.starts_with([' ', '\t']) || !line.contains('=') {
            continue;
        }
        let line = line.trim_end().trim_end_matches(';');
        let line = line.strip_prefix("export ").unwrap_or(line);
        let declared = ["const ", "let ", "var "]
            .iter()
            .find_map(|keyword| line.strip_prefix(keyword));
        if script && declared.is_none() {
            continue;
        }
        let Some((name, bound)) = declared.unwrap_or(line).split_once('=') else {
            continue;
        };
        let name = if script {
            name.split_once(':').map_or(name, |(n, _)| n)
        } else {
            name
        }
        .trim();
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
        if bound.trim() == value && !name.is_empty() && name.chars().all(word) && name != value {
            found.push((name.to_string(), at + 1));
        }
    }
    found
}

/// Whether the file's default export is what it declares as `name`.
fn exports_by_default(file: &FileSnapshot, name: &str) -> bool {
    if !javascript(&file.language) || !file.content.contains(name) {
        return false;
    }
    file.content.lines().any(|line| {
        let line = line.trim();
        let Some(rest) = line
            .strip_prefix("export default ")
            .or_else(|| line.strip_prefix("module.exports = "))
            .or_else(|| line.strip_prefix("exports = module.exports = "))
        else {
            return false;
        };
        let rest = rest.strip_prefix("async ").unwrap_or(rest);
        let declaration = ["function* ", "function ", "class "]
            .iter()
            .find_map(|keyword| rest.strip_prefix(keyword));
        match declaration.unwrap_or(rest).strip_prefix(name) {
            Some(after) if declaration.is_some() => !after.starts_with(word_byte),
            Some(after) => matches!(after.trim_end_matches(';').trim(), ""),
            None => false,
        }
    })
}

fn word_byte(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

/// Whether the module written `specifier` can be the file at `path`.
fn names_module(specifier: &str, path: &str) -> bool {
    let stem = |path: &str| {
        let name = path.rsplit('/').next().unwrap_or(path);
        name.split('.').next().unwrap_or(name).to_string()
    };
    let mut parts = path.rsplit('/');
    let file = stem(parts.next().unwrap_or_default());
    let last = specifier.trim_end_matches('/');
    let last = last.rsplit('/').next().unwrap_or(last);
    let written = last
        .rsplit_once('.')
        .filter(|(_, ext)| matches!(*ext, "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs"))
        .map_or(last, |(stem, _)| stem);
    written == file
        || file == "index" && (matches!(written, "." | "..") || parts.next() == Some(written))
}

/// The aliases of `name` in use, by the position of the file using them.
/// `definers` are the files that define the symbol: an alias counts when its
/// imports lead to one of them. `naming` are the only files that hold the name,
/// ascending, where that is known.
#[allow(clippy::too_many_arguments)]
pub(super) fn aliases_of(
    files: &[Arc<FileSnapshot>],
    type_index: &super::types::TypeIndex,
    dependents: &HashMap<String, Vec<usize>>,
    search_cache: Option<&super::super::search::SearchCache>,
    name_bloom: &super::super::search::BloomQuery,
    name: &str,
    definers: &HashSet<&str>,
    naming: Option<&[usize]>,
) -> BTreeMap<usize, BTreeSet<Alias>> {
    type RenameHit = (String, bool, bool);
    let mut uses: BTreeMap<usize, BTreeSet<Alias>> = BTreeMap::new();
    if definers.is_empty() {
        return uses;
    }
    // The files that rename `name`, and to what.
    let extract = |at: usize| -> Option<(usize, Vec<RenameHit>)> {
        let file = &files[at];
        if !may_rename(file, name) {
            return None;
        }
        let text = CodeText::new(file);
        let found: Vec<RenameHit> = entries(&file.language, text.code())
            .into_iter()
            .filter(|e| e.imported == name && e.local != name && e.local != "default")
            .map(|e| {
                let exported = e.exported || file.exports.iter().any(|x| x == e.local);
                (e.local.to_string(), exported, e.bound)
            })
            .collect();
        (!found.is_empty()).then_some((at, found))
    };
    let renames: Vec<(usize, Vec<RenameHit>)> = match naming {
        Some(naming) => parallel_map(naming, |&at| extract(at))
            .into_iter()
            .flatten()
            .collect(),
        None => {
            let positions: Vec<usize> = match search_cache {
                Some(cache) if cache.files().len() == files.len() => cache
                    .files()
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.matches_bloom(name_bloom))
                    .map(|(at, _)| at)
                    .collect(),
                _ => (0..files.len()).collect(),
            };
            parallel_map(&positions, |&at| extract(at))
                .into_iter()
                .flatten()
                .collect()
        }
    };
    // The files whose default export it is, which others may call anything.
    let defaults: Vec<&str> = definers
        .iter()
        .filter_map(|&path| {
            let at = type_index.position(path)?;
            exports_by_default(&files[at], name).then_some(files[at].path.as_str())
        })
        .collect();
    if renames.is_empty() && defaults.is_empty() {
        return uses;
    }

    let importers_of = |at: usize| -> &[usize] {
        dependents
            .get(files[at].path.as_str())
            .map_or(&[], Vec::as_slice)
    };
    let mut near: HashSet<usize> = definers
        .iter()
        .filter_map(|path| type_index.position(path))
        .collect();
    let mut level: Vec<usize> = near.iter().copied().collect();
    for _ in 0..MAX_HOPS {
        level = level
            .iter()
            .flat_map(|&at| importers_of(at).iter().copied())
            .filter(|&at| near.insert(at))
            .collect();
    }

    // Each file that gives an alias to others, with the alias.
    let mut pending: Vec<(usize, String)> = Vec::new();
    for definer in &defaults {
        let Some(source) = type_index.position(definer) else {
            continue;
        };
        for &at in importers_of(source) {
            let file = &files[at];
            for found in JS_DEFAULT.captures_iter(&file.content) {
                let (Some(local), Some(module)) =
                    (found.get(1).or(found.get(3)), found.get(2).or(found.get(4)))
                else {
                    continue;
                };
                let local = local.as_str();
                // Two modules of one file name cannot be told apart here.
                let alike = file
                    .resolved_imports
                    .iter()
                    .filter(|path| names_module(module.as_str(), path));
                if local == name || !names_module(module.as_str(), definer) || alike.count() != 1 {
                    continue;
                }
                uses.entry(at).or_default().insert(Alias {
                    imported: true,
                    ..Alias::plain(local)
                });
                if file.exports.iter().any(|x| x == local) {
                    pending.push((at, local.to_string()));
                }
            }
        }
    }
    for (at, renamed) in renames {
        if !near.contains(&at) {
            continue;
        }
        for (alias, exported, bound) in renamed {
            if bound {
                uses.entry(at).or_default().insert(Alias::plain(&alias));
            }
            if exported {
                pending.push((at, alias));
            }
        }
    }
    let mut seen: HashSet<(usize, String)> = pending.iter().cloned().collect();
    while let Some((source, alias)) = pending.pop() {
        for &at in importers_of(source) {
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
                if entry.bound {
                    uses.entry(at)
                        .or_default()
                        .insert(Alias::plain(entry.local));
                }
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
                            imported: false,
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
