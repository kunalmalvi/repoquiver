//! Swift files see every declaration of their own module without importing
//! anything, and those of imported modules. A module is a Swift Package Manager
//! target (`Sources/<name>`, `Tests/<name>`); all other files are taken as one.
//! A file depends on the files declaring the names it mentions.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lex::{self, Dialect, References, MAX_NAME_BYTES};
use super::{link, Links};

/// Member names so common that using one says nothing about which is meant.
const COMMON_MEMBERS: [&str; 12] = [
    "body",
    "description",
    "debugDescription",
    "hash",
    "id",
    "init",
    "encode",
    "decode",
    "count",
    "value",
    "name",
    "shared",
];

struct Import {
    module: String,
    exported: bool,
}

#[derive(Default)]
pub(super) struct Facts {
    imports: Vec<Import>,
    /// Top-level types, functions, and variables.
    declarations: HashSet<String>,
    /// Members added by extensions, by extended type.
    extensions: HashMap<String, HashSet<String>>,
    refs: References,
}

impl Facts {
    /// Conformances, operators, and members of inferred types leave no name
    /// behind where they are used.
    pub(super) fn only_extends(&self) -> bool {
        self.declarations.is_empty() && !self.extensions.is_empty()
    }
}

static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^[ \t]*(?P<attributes>(?:@\w+[ \t]+)*)(?:public[ \t]+)?import[ \t]+(?:(?:class|struct|enum|protocol|func|var|let|typealias)[ \t]+)?(?P<module>\w+)[\w.]*",
    )
    .expect("valid pattern")
});

/// A function's own name, which is no reference to another function.
static FUNCTION_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bfunc\s+(\w+)").expect("valid pattern"));

pub(super) fn analyze(path: &str, content: &str) -> Facts {
    let code = lex::code_only(content, Dialect::Swift);
    let mut facts = Facts::default();
    let mut blanked = Vec::new();
    for found in IMPORT.captures_iter(&code) {
        facts.imports.push(Import {
            module: found["module"].to_string(),
            exported: found["attributes"].contains("@_exported"),
        });
        blanked.extend(found.get(0).map(|m| m.range()));
    }
    let code = lex::blank_ranges(&code, &blanked);
    // A package manifest is configuration, not part of any module.
    if crate::util::base(path) != "Package.swift" {
        declarations(&code, &mut facts);
    }
    let names: Vec<_> = FUNCTION_NAME
        .captures_iter(&code)
        .filter_map(|c| c.get(1).map(|m| m.range()))
        .collect();
    facts.refs = lex::references(&lex::blank_ranges(&code, &names), Dialect::Swift);
    facts
}

/// Collects top-level names, and the members of top-level extensions.
fn declarations(code: &str, facts: &mut Facts) {
    let mut depth = 0usize;
    let mut extending: Option<String> = None;
    let mut keyword = "";
    for token in code.split_inclusive(|c: char| !(c.is_alphanumeric() || c == '_')) {
        let word = token.trim_end_matches(|c: char| !(c.is_alphanumeric() || c == '_'));
        let separator = token[word.len()..].chars().next();
        if !word.is_empty() {
            match word {
                "class" | "struct" | "enum" | "protocol" | "actor" | "func" | "let" | "var"
                | "typealias" | "extension"
                    if depth == 0 || (depth == 1 && extending.is_some()) =>
                {
                    keyword = word;
                }
                _ if keyword.is_empty() => {}
                "extension" => {}
                _ => {
                    // A longer word is no name, and each member of an
                    // extension looks up the name of the extended type.
                    let named = word.len() <= MAX_NAME_BYTES;
                    if keyword == "extension" {
                        extending = named.then(|| word.to_string());
                        if named {
                            facts.extensions.entry(word.to_string()).or_default();
                        }
                    } else if named && depth == 0 {
                        facts.declarations.insert(word.to_string());
                    } else if let Some(members) =
                        extending.as_ref().and_then(|t| facts.extensions.get_mut(t))
                    {
                        members.insert(word.to_string());
                    }
                    keyword = "";
                }
            }
        }
        match separator {
            Some('{' | '(') => {
                keyword = "";
                depth += 1;
            }
            Some('}' | ')') => {
                depth = depth.saturating_sub(1);
                if depth == 0 && separator == Some('}') {
                    extending = None;
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Module<'a> {
    /// The package directory.
    root: &'a str,
    /// The target, or "" for sources directly under `Sources` or outside one.
    name: &'a str,
}

fn module_of(path: &str) -> Module<'_> {
    let parts: Vec<&str> = path.split('/').collect();
    let Some(at) = parts[..parts.len() - 1]
        .iter()
        .rposition(|&p| p == "Sources" || p == "Tests")
    else {
        return Module { root: "", name: "" };
    };
    let length: usize = parts[..at].iter().map(|p| p.len() + 1).sum();
    Module {
        root: &path[..length],
        name: if at + 2 < parts.len() {
            parts[at + 1]
        } else {
            ""
        },
    }
}

struct Declared<'a> {
    module: Module<'a>,
    path: &'a str,
}

struct Extension<'a> {
    module: Module<'a>,
    path: &'a str,
    members: &'a HashSet<String>,
}

pub(super) fn link_all(files: &[(&str, &Facts)], links: &mut Links) {
    let mut declarations: HashMap<&str, Vec<Declared>> = HashMap::new();
    let mut extensions: HashMap<&str, Vec<Extension>> = HashMap::new();
    let mut members: HashMap<&str, Vec<(&str, Extension)>> = HashMap::new();
    let mut modules: HashSet<&str> = HashSet::new();
    let mut reexports: HashMap<&str, Vec<&str>> = HashMap::new();
    for &(path, facts) in files {
        let module = module_of(path);
        modules.insert(module.name);
        for import in facts.imports.iter().filter(|i| i.exported) {
            let exported = reexports.entry(module.name).or_default();
            exported.push(&import.module);
        }
        for name in &facts.declarations {
            let entry = declarations.entry(name).or_default();
            entry.push(Declared { module, path });
        }
        for (extended, added) in &facts.extensions {
            let extension = || Extension {
                module,
                path,
                members: added,
            };
            extensions.entry(extended).or_default().push(extension());
            for member in added {
                let entry = members.entry(member).or_default();
                entry.push((extended, extension()));
            }
        }
    }

    for &(from, facts) in files {
        let own = module_of(from);
        let mut imported: HashSet<&str> = HashSet::new();
        let mut pending: Vec<&str> = facts.imports.iter().map(|i| i.module.as_str()).collect();
        while let Some(module) = pending.pop() {
            if imported.insert(module) {
                pending.extend(reexports.get(module).into_iter().flatten());
            }
        }
        // A package with sources directly under `Sources` is imported by the
        // package's name, which no path shows.
        let unknown_import = imported.iter().any(|m| !modules.contains(m));
        let visible = |module: Module| {
            module == own
                || (!module.name.is_empty() && imported.contains(module.name))
                || (module.name.is_empty() && module.root == own.root && unknown_import)
        };
        let refers =
            |name: &String| facts.refs.names.contains(name) || facts.refs.members.contains(name);

        for name in &facts.refs.names {
            let name = name.as_str();
            let local = facts.declarations.contains(name);
            let declared = declarations.get(name);
            if !local {
                let found = declared.into_iter().flatten().filter(|d| visible(d.module));
                link(links, from, found.map(|d| d.path));
            }
            // Extensions of a type of the project come with its name. The file
            // declaring the type needs only those whose members it uses.
            if declared.is_some() {
                let found = extensions
                    .get(name)
                    .into_iter()
                    .flatten()
                    .filter(|e| visible(e.module) && (!local || e.members.iter().any(refers)));
                link(links, from, found.map(|e| e.path));
            }
        }
        for chain in &facts.refs.chains {
            if let [module, name, ..] = chain.as_slice() {
                if modules.contains(module.as_str()) {
                    let found = declarations.get(name.as_str()).into_iter().flatten();
                    let found = found.filter(|d| d.module.name == module);
                    link(links, from, found.map(|d| d.path));
                }
            }
        }
        for member in &facts.refs.members {
            if COMMON_MEMBERS.contains(&member.as_str()) {
                continue;
            }
            let found: Vec<&(&str, Extension)> = members
                .get(member.as_str())
                .into_iter()
                .flatten()
                .filter(|(_, e)| visible(e.module))
                .collect();
            // The type of the receiver is unknown. A member of a type declared
            // elsewhere (String, View) could only come from these files; one
            // of a project type only when a single file could provide it.
            let single = found.windows(2).all(|w| w[0].1.path == w[1].1.path);
            let usable = found
                .iter()
                .filter(|(extended, _)| single || !declarations.contains_key(extended));
            link(links, from, usable.map(|(_, e)| e.path));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// The extended type's name was hashed once for every member.
    #[test]
    fn a_huge_extension_name_is_not_looked_up_per_member() {
        let members: String = (0..30_000).map(|i| format!("func f{i}\n")).collect();
        let source = format!("extension {} {{\n{members}}}\n", "A".repeat(400_000));
        let started = Instant::now();
        let facts = analyze("a.swift", &source);
        assert!(facts.extensions.is_empty() && facts.declarations.is_empty());
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }
}
