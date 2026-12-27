//! Ruby files are linked by `require` and, because autoloading frameworks use
//! no `require` at all, by the constants they mention. A file depends on the
//! files that give those constants a body; modules that only wrap other
//! definitions do not count, nor do reopened core classes.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lex::{self, Dialect};
use super::{link, Links};
use crate::model::FileSnapshot;
use crate::util::{dir, join};

const CORE: [&str; 30] = [
    "Array",
    "BasicObject",
    "Class",
    "Comparable",
    "Date",
    "DateTime",
    "Dir",
    "Enumerable",
    "Exception",
    "FalseClass",
    "File",
    "Float",
    "Hash",
    "IO",
    "Integer",
    "Kernel",
    "Module",
    "NilClass",
    "Numeric",
    "Object",
    "Proc",
    "Range",
    "Regexp",
    "Set",
    "StandardError",
    "String",
    "Struct",
    "Symbol",
    "Time",
    "TrueClass",
];

/// A constant written inside the given module and class bodies.
#[derive(PartialEq, Eq, Hash)]
struct Reference {
    nesting: Vec<String>,
    /// A leading empty segment marks `::Name`.
    chain: Vec<String>,
}

#[derive(Default)]
pub(super) struct Facts {
    /// Paths from `require`; `true` when relative to the file.
    requires: Vec<(bool, String)>,
    /// Fully qualified constants this file gives a body.
    definitions: HashSet<String>,
    references: HashSet<Reference>,
    reopens_core: bool,
}

impl Facts {
    /// Methods added to core classes are used without naming this file.
    pub(super) fn only_reopens_core(&self) -> bool {
        self.definitions.is_empty() && self.reopens_core
    }

    fn define(&mut self, path: &[String]) {
        if path.len() == 1 && CORE.contains(&path[0].as_str()) {
            self.reopens_core = true;
        } else {
            self.definitions.insert(path.join("::"));
        }
    }
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("valid pattern")
}

static DECLARATION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(class|module)\s+((?:::)?[A-Z]\w*(?:::[A-Z]\w*)*)(.*)$"));
static ASSIGNMENT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^([A-Z]\w*)\s*(?:\|\|)?=(?:[^=~>]|$)"));
static REQUIRE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r##"^\s*(require_relative|require|load)\b\s*\(?\s*(?:File\.(?:join|expand_path)\s*\(\s*(?:__dir__\s*,\s*)?)?['"]([^'"#]+)['"]"##,
    )
});
static AUTOLOAD: LazyLock<Regex> =
    LazyLock::new(|| pattern(r##"^\s*autoload\s*\(?\s*:\w+\s*,\s*['"]([^'"#]+)['"]"##));

/// An open `class` or `module` body, closed by `end` at the same indentation.
struct Body {
    indent: usize,
    path: Vec<String>,
    /// Holds something besides further classes and modules.
    filled: bool,
    wraps: bool,
}

impl Body {
    /// Whether this only namespaces other definitions.
    fn is_wrapper(&self) -> bool {
        self.wraps && !self.filled
    }
}

fn record_references(facts: &mut Facts, code: &str, nesting: &[String]) {
    let found = lex::references(code, Dialect::Ruby);
    let constant = |s: &String| s.starts_with(|c: char| c.is_uppercase());
    let names = found.names.into_iter().filter(|n| constant(n));
    let chains = names.map(|n| vec![n]).chain(found.chains);
    for mut chain in chains {
        let head = usize::from(chain.first().is_some_and(String::is_empty));
        let length = chain.iter().skip(head).take_while(|s| constant(s)).count();
        chain.truncate(head + length);
        if length > 0 {
            facts.references.insert(Reference {
                nesting: nesting.to_vec(),
                chain,
            });
        }
    }
}

pub(super) fn analyze(content: &str) -> Facts {
    let code = lex::code_only(content, Dialect::Ruby);
    let mut facts = Facts::default();
    let mut bodies: Vec<Body> = Vec::new();
    for (line, source) in code.split('\n').zip(content.split('\n')) {
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if let Some(found) = REQUIRE.captures(source) {
            let relative = &found[1] == "require_relative" || source.contains("__dir__");
            facts.requires.push((relative, found[2].to_string()));
        }
        if let Some(found) = AUTOLOAD.captures(source) {
            let relative = source.contains("__dir__");
            facts.requires.push((relative, found[1].to_string()));
        }
        let nesting = bodies.last().map_or_else(Vec::new, |b| b.path.clone());
        if text == "end" || text.starts_with("end ") || text.starts_with("end;") {
            if bodies.last().is_some_and(|b| b.indent == indent) {
                if let Some(body) = bodies.pop().filter(|b| !b.is_wrapper()) {
                    facts.define(&body.path);
                }
            }
        } else if let Some(found) = DECLARATION.captures(text) {
            let name = &found[2];
            let mut path = if name.starts_with("::") {
                Vec::new()
            } else {
                nesting.clone()
            };
            path.extend(
                name.split("::")
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            );
            if let Some(outer) = bodies.last_mut() {
                outer.wraps = true;
            }
            let rest = found[3].trim();
            let superclass = rest.strip_prefix('<').filter(|r| !r.starts_with('<'));
            if let Some(superclass) = superclass {
                record_references(&mut facts, superclass, &nesting);
            }
            if rest.ends_with("end") {
                // `class Name < Base; end`
                if &found[1] == "class" || superclass.is_some() {
                    facts.define(&path);
                }
            } else {
                bodies.push(Body {
                    indent,
                    path,
                    filled: superclass.is_some(),
                    wraps: false,
                });
            }
        } else {
            if let Some(body) = bodies.last_mut() {
                body.filled |= !(REQUIRE.is_match(source) || AUTOLOAD.is_match(source));
            }
            if let Some(found) = ASSIGNMENT.captures(text) {
                let mut path = nesting.clone();
                path.push(found[1].to_string());
                facts.define(&path);
            }
            record_references(&mut facts, text, &nesting);
        }
    }
    for body in bodies.into_iter().filter(|b| !b.is_wrapper()) {
        facts.define(&body.path);
    }
    facts
}

/// The file a `require` names, if it is in the project.
fn required<'a>(
    paths: &HashSet<&'a str>,
    from: &str,
    relative: bool,
    name: &str,
) -> Option<&'a str> {
    let name = name.strip_suffix(".rb").unwrap_or(name);
    let file = format!("{name}.rb");
    let beside = dir(from);
    let find = |base: &str| paths.get(join(&[base, &file]).as_str()).copied();
    if relative {
        return find(&beside);
    }
    // Load path roots: beside the file, lib/ of it and its parents (gems in a
    // monorepo), then the usual directories at the project root.
    let parents = std::iter::successors(Some(beside.clone()), |d| (d != ".").then(|| dir(d)));
    find(&beside)
        .or_else(|| find("lib"))
        .or_else(|| parents.into_iter().find_map(|d| find(&join(&[&d, "lib"]))))
        .or_else(|| {
            ["", "app", "spec", "test"]
                .iter()
                .find_map(|base| find(base))
        })
}

pub(super) fn link_all(
    files: &[(&FileSnapshot, &Facts)],
    paths: &HashSet<&str>,
    links: &mut Links,
) {
    let mut definitions: HashMap<&str, Vec<&str>> = HashMap::new();
    for &(file, facts) in files {
        for name in &facts.definitions {
            definitions.entry(name).or_default().push(&file.path);
        }
    }
    for &(file, facts) in files {
        let from = file.path.as_str();
        for (relative, name) in &facts.requires {
            link(links, from, required(paths, from, *relative, name));
        }
        // What the parser reported beyond that.
        for name in &file.imports {
            if !facts.requires.iter().any(|(_, seen)| seen == name) {
                link(links, from, required(paths, from, false, name));
            }
        }
        for reference in &facts.references {
            let head = usize::from(reference.chain.first().is_some_and(String::is_empty));
            let chain = &reference.chain[head..];
            // Innermost enclosing scope first, as Ruby looks constants up.
            let depth = if head == 1 {
                0
            } else {
                reference.nesting.len()
            };
            let found = (0..=depth).rev().find_map(|level| {
                (1..=chain.len()).rev().find_map(|length| {
                    let mut parts = reference.nesting[..level].to_vec();
                    parts.extend_from_slice(&chain[..length]);
                    let name = parts.join("::");
                    let files = definitions.get(name.as_str())?;
                    Some((name, files))
                })
            });
            if let Some((name, declared)) = found {
                if !facts.definitions.contains(&name) {
                    link(links, from, declared.iter().copied());
                }
            }
        }
    }
}
