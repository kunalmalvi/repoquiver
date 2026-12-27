//! C# has no file imports: a file sees the types of its own and enclosing
//! namespaces and of the namespaces named by `using`. It depends on the files
//! declaring the types it mentions among those, and on the files whose
//! extension methods it calls.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lex::{self, Dialect, References};
use super::{closest, link, Links};

struct TypeDecl {
    namespace: String,
    name: String,
    partial: bool,
    members: HashSet<String>,
}

#[derive(Default)]
pub(super) struct Facts {
    namespaces: BTreeSet<String>,
    /// Top-level types; nested ones are only reachable through them.
    types: Vec<TypeDecl>,
    extensions: HashSet<String>,
    usings: BTreeSet<String>,
    global_usings: BTreeSet<String>,
    aliases: HashMap<String, String>,
    attributes: HashSet<String>,
    refs: References,
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("valid pattern")
}

static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\bnamespace\s+(?P<namespace>[A-Za-z_][\w.]*)\s*(?P<end>[;{])",
        r"|\b(?:class|struct|interface|enum|record)\s+(?:(?:class|struct)\s+)?(?P<type>[A-Za-z_]\w*)",
        r"|\bdelegate\s+[\w<>\[\],.?\s]+?\s+(?P<delegate>[A-Za-z_]\w*)\s*(?:<[^<>();{}]*>)?\s*\(",
        r"|[{}]",
    ))
});
static MEMBER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"[\w>\]?]\s+([A-Za-z_]\w*)\s*(?:<[^<>(){};]*>)?\s*(?:\(|\{|;|=)"));
static EXTENSION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"([A-Za-z_]\w*)\s*(?:<[^(){};]*>)?\s*\(\s*this\s+[A-Za-z_(]"));
static USING: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?m)^[ \t]*(global[ \t]+)?using[ \t]+([A-Za-z_][\w.]*)[ \t]*;"));
static ALIAS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?m)^[ \t]*(?:global[ \t]+)?using[ \t]+(\w+)[ \t]*=[ \t]*([A-Za-z_][\w.]*)")
});
static ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"[\[,]\s*(?:[a-z]+\s*:\s*)?([A-Za-z_][\w.]*)"));
static PREPROCESSOR: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?m)^[ \t]*#.*$"));

/// Words that can follow "record" without declaring anything.
const NOT_NAMES: [&str; 5] = ["in", "where", "is", "as", "switch"];

pub(super) fn analyze(content: &str) -> Facts {
    let code = lex::code_only(content, Dialect::CSharp).replace("global::", "        ");
    let directives: Vec<_> = PREPROCESSOR.find_iter(&code).map(|m| m.range()).collect();
    let mut code = lex::blank_ranges(&code, &directives);
    let mut facts = Facts::default();

    let mut blanked = Vec::new();
    for using in USING.captures_iter(&code) {
        let namespace = using[2].to_string();
        if using.get(1).is_some() {
            facts.global_usings.insert(namespace);
        } else {
            facts.usings.insert(namespace);
        }
        blanked.extend(using.get(0).map(|m| m.range()));
    }
    for alias in ALIAS.captures_iter(&code) {
        facts
            .aliases
            .insert(alias[1].to_string(), alias[2].to_string());
    }
    facts.attributes = ATTRIBUTE
        .captures_iter(&code)
        .filter_map(|c| c[1].rsplit('.').next().map(str::to_string))
        .collect();
    facts.extensions = EXTENSION
        .captures_iter(&code)
        .map(|c| c[1].to_string())
        .collect();

    scan(&code, &mut facts, &mut blanked);
    code = lex::blank_ranges(&code, &blanked);
    facts.refs = lex::references(&code, Dialect::CSharp);
    facts
}

/// Finds namespaces, top-level types, and their members by following braces.
fn scan(code: &str, facts: &mut Facts, blanked: &mut Vec<std::ops::Range<usize>>) {
    let mut file_namespace = String::new();
    // The open braces: a namespace name, or `None` for any other block.
    let mut frames: Vec<Option<String>> = Vec::new();
    let mut declared: Option<usize> = None;
    // The type whose body is open, with its depth.
    let mut body: Option<(usize, usize)> = None;
    // Where each stretch directly inside a type body begins and ends.
    let mut bodies: Vec<(usize, Option<usize>)> = Vec::new();
    for found in DECLARATION.captures_iter(code) {
        let Some(whole) = found.get(0) else { continue };
        let top_level = frames.iter().all(Option::is_some);
        let namespace = || {
            std::iter::once(file_namespace.as_str())
                .chain(frames.iter().flatten().map(String::as_str))
                .filter(|n| !n.is_empty())
                .collect::<Vec<_>>()
                .join(".")
        };
        if let Some(name) = found.name("namespace") {
            blanked.push(whole.range());
            if &found["end"] == ";" {
                file_namespace = name.as_str().to_string();
                facts.namespaces.insert(file_namespace.clone());
            } else {
                frames.push(Some(name.as_str().to_string()));
                let full = std::iter::once(file_namespace.as_str())
                    .chain(frames.iter().flatten().map(String::as_str))
                    .filter(|n| !n.is_empty())
                    .collect::<Vec<_>>()
                    .join(".");
                facts.namespaces.insert(full);
            }
        } else if let Some(name) = found.name("type").or_else(|| found.name("delegate")) {
            if !top_level || NOT_NAMES.contains(&name.as_str()) {
                continue;
            }
            let line = &code[..whole.start()];
            let line = &line[line.rfind([';', '{', '}']).map_or(0, |at| at + 1)..];
            declared = found.name("type").map(|_| facts.types.len());
            facts.types.push(TypeDecl {
                namespace: namespace(),
                name: name.as_str().to_string(),
                partial: line.split_whitespace().any(|w| w == "partial"),
                members: HashSet::new(),
            });
        } else if whole.as_str() == "{" {
            frames.push(None);
            if let Some(owner) = declared.take() {
                body = Some((owner, frames.len()));
            }
            let inside = body.filter(|&(_, depth)| depth == frames.len());
            bodies.push((whole.end(), inside.map(|(owner, _)| owner)));
        } else {
            frames.pop();
            if body.is_some_and(|(_, depth)| depth > frames.len()) {
                body = None;
            }
            let inside = body.filter(|&(_, depth)| depth == frames.len());
            bodies.push((whole.end(), inside.map(|(owner, _)| owner)));
        }
    }
    for member in MEMBER.captures_iter(code) {
        let Some(name) = member.get(1) else { continue };
        let at = bodies.partition_point(|&(from, _)| from <= name.start());
        if let Some(owner) = at.checked_sub(1).and_then(|at| bodies[at].1) {
            // A constructor carries the type's name, which every part uses.
            let owner = &mut facts.types[owner];
            if name.as_str() != owner.name {
                owner.members.insert(name.as_str().to_string());
            }
        }
    }
    if facts.namespaces.is_empty() {
        facts.namespaces.insert(String::new());
    }
}

struct Declaration<'a> {
    path: &'a str,
    decl: &'a TypeDecl,
}

#[derive(Default)]
struct Index<'a> {
    /// Types by namespace, then name.
    types: HashMap<&'a str, HashMap<&'a str, Vec<Declaration<'a>>>>,
    /// Every declared namespace and its parents.
    namespaces: HashSet<&'a str>,
    /// Extension methods by name, with their namespace and file.
    extensions: HashMap<&'a str, Vec<(&'a str, &'a str)>>,
}

/// A namespace followed by the namespaces that enclose it.
fn enclosing(namespace: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(namespace), |n| n.rfind('.').map(|at| &n[..at]))
        .filter(|n| !n.is_empty())
}

pub(super) fn link_all(files: &[(&str, &Facts)], project_usings: &[String], links: &mut Links) {
    let mut index = Index::default();
    let mut global_usings: BTreeSet<&str> = project_usings.iter().map(String::as_str).collect();
    for &(path, facts) in files {
        global_usings.extend(facts.global_usings.iter().map(String::as_str));
        for namespace in &facts.namespaces {
            index.namespaces.extend(enclosing(namespace));
            for method in &facts.extensions {
                let entry = index.extensions.entry(method).or_default();
                entry.push((namespace, path));
            }
        }
        for decl in &facts.types {
            let names = index.types.entry(&decl.namespace).or_default();
            let entry = names.entry(&decl.name).or_default();
            entry.push(Declaration { path, decl });
        }
    }

    for &(from, facts) in files {
        // Innermost first, as the compiler looks names up.
        let mut scope: Vec<&str> = facts.namespaces.iter().flat_map(|n| enclosing(n)).collect();
        scope.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        scope.dedup();

        let usings = facts.usings.iter().map(String::as_str);
        let mut visible: Vec<String> = Vec::new();
        for using in usings.chain(global_usings.iter().copied()) {
            if index.namespaces.contains(using) {
                visible.push(using.to_string());
            } else {
                // Inside a namespace, a using may be written relative to it.
                let relative = scope.iter().map(|outer| format!("{outer}.{using}"));
                visible.extend(relative.filter(|n| index.namespaces.contains(n.as_str())));
            }
        }

        let find = |namespace: &str, name: &str| index.types.get(namespace)?.get(name);
        let lookup = |name: &str| -> Vec<&Vec<Declaration>> {
            if let Some(found) = scope.iter().find_map(|ns| find(ns, name)) {
                return vec![found];
            }
            std::iter::once("")
                .chain(visible.iter().map(String::as_str))
                .filter_map(|ns| find(ns, name))
                .collect()
        };
        let used = |links: &mut Links, declarations: &Vec<Declaration>| {
            if declarations.iter().any(|d| d.path == from) {
                // Another part of a type declared here is needed only for the
                // members this file refers to.
                let parts = declarations.iter().filter(|d| {
                    d.decl.partial
                        && d.decl
                            .members
                            .iter()
                            .any(|m| facts.refs.names.contains(m) || facts.refs.members.contains(m))
                });
                link(links, from, parts.map(|d| d.path));
            } else if declarations.iter().any(|d| d.decl.partial) {
                link(links, from, declarations.iter().map(|d| d.path));
            } else {
                link(
                    links,
                    from,
                    closest(from, declarations.iter().map(|d| d.path)),
                );
            }
        };

        for name in &facts.refs.names {
            lookup(name).into_iter().for_each(|d| used(links, d));
            if facts.attributes.contains(name) {
                let attribute = format!("{name}Attribute");
                lookup(&attribute).into_iter().for_each(|d| used(links, d));
            }
        }
        for chain in &facts.refs.chains {
            for split in 1..chain.len() {
                let mut qualifier = chain[..split].join(".");
                if let Some(target) = facts.aliases.get(&chain[0]) {
                    qualifier.replace_range(..chain[0].len(), target);
                }
                let name = chain[split].as_str();
                let relative = scope.iter().map(|outer| format!("{outer}.{qualifier}"));
                let found = std::iter::once(qualifier.clone())
                    .chain(relative)
                    .find_map(|ns| find(&ns, name));
                if let Some(declarations) = found {
                    used(links, declarations);
                }
            }
        }
        for method in &facts.refs.members {
            let Some(found) = index.extensions.get(method.as_str()) else {
                continue;
            };
            let callable = found.iter().filter(|(ns, _)| {
                ns.is_empty() || scope.contains(ns) || visible.iter().any(|v| v == ns)
            });
            link(links, from, callable.map(|&(_, path)| path));
        }
    }
}
