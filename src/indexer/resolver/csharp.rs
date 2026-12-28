//! C# has no file imports: a file sees the types of its own and enclosing
//! namespaces and of the namespaces named by `using`. It depends on the files
//! declaring the types it mentions among those, and on the files whose
//! extension methods it calls.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lex::{self, Dialect, References, MAX_NAME_BYTES};
use super::{closest, link, Links};

/// How many namespaces of one file, and of a file's scope, are followed. Each is
/// paired with every extension method or `using`.
const MAX_NAMESPACES: usize = 64;
/// How far a delegate's name may be from its keyword.
const MAX_DELEGATE_BYTES: usize = 1024;
/// How far before a type's keyword `partial` is looked for.
const MAX_MODIFIER_BYTES: usize = 1024;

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
        r"|\b(?P<delegate>delegate)\s",
        r"|[{}]",
    ))
});
/// What follows `delegate`. Matched on its own over a bounded stretch: as part
/// of `DECLARATION` it would scan to the end of the file at every keyword that
/// no parameter list follows.
static DELEGATE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[\w<>\[\],.?\s]+?\s+([A-Za-z_]\w*)\s*(?:<[^<>();{}]*>)?\s*\("));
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
    let aliases = ALIAS.captures_iter(&code);
    for alias in aliases.filter(|a| a[2].len() <= MAX_NAME_BYTES) {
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
    // The open braces: the full namespace of a namespace block, or `None` for
    // any other block, which `blocks` counts.
    let mut frames: Vec<Option<String>> = Vec::new();
    let mut blocks = 0usize;
    let mut declared: Option<usize> = None;
    // The type whose body is open, with its depth.
    let mut body: Option<(usize, usize)> = None;
    // Where each stretch directly inside a type body begins and ends.
    let mut bodies: Vec<(usize, Option<usize>)> = Vec::new();
    // Past the last delegate declaration.
    let mut skip = 0;
    for found in DECLARATION.captures_iter(code) {
        let Some(whole) = found.get(0) else { continue };
        if whole.start() < skip {
            continue;
        }
        let top_level = blocks == 0;
        let namespace = || {
            let innermost = frames.iter().rev().flatten().next();
            innermost.unwrap_or(&file_namespace).clone()
        };
        if let Some(name) = found.name("namespace") {
            blanked.push(whole.range());
            let name = name.as_str();
            if &found["end"] == ";" {
                if name.len() <= MAX_NAME_BYTES {
                    file_namespace = name.to_string();
                    add_namespace(facts, &file_namespace);
                }
            } else {
                let outer = namespace();
                let full = match outer.as_str() {
                    "" => name.to_string(),
                    outer => format!("{outer}.{name}"),
                };
                let full = if full.len() > MAX_NAME_BYTES {
                    outer
                } else {
                    full
                };
                add_namespace(facts, &full);
                frames.push(Some(full));
            }
        } else if found.name("type").is_some() || found.name("delegate").is_some() {
            let name = match found.name("type") {
                Some(name) => Some(name),
                None => {
                    let to = lex::floor_boundary(code, whole.end() + MAX_DELEGATE_BYTES);
                    let head = DELEGATE.captures(&code[whole.end()..to]);
                    if let Some(found) = head.as_ref().and_then(|h| h.get(0)) {
                        skip = whole.end() + found.end();
                    }
                    head.and_then(|h| h.get(1))
                }
            };
            let Some(name) = name.filter(|n| top_level && !NOT_NAMES.contains(&n.as_str())) else {
                continue;
            };
            let from = lex::floor_boundary(code, whole.start().saturating_sub(MAX_MODIFIER_BYTES));
            let line = &code[from..whole.start()];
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
            blocks += 1;
            if let Some(owner) = declared.take() {
                body = Some((owner, frames.len()));
            }
            let inside = body.filter(|&(_, depth)| depth == frames.len());
            bodies.push((whole.end(), inside.map(|(owner, _)| owner)));
        } else {
            if let Some(None) = frames.pop() {
                blocks -= 1;
            }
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

fn add_namespace(facts: &mut Facts, namespace: &str) {
    if facts.namespaces.len() < MAX_NAMESPACES {
        facts.namespaces.insert(namespace.to_string());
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
        scope.truncate(MAX_NAMESPACES);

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
        visible.sort_unstable();
        visible.dedup();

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
        // A file may name one type through thousands of qualified names.
        let mut linked: HashSet<*const ()> = HashSet::new();
        let mut used = |links: &mut Links, declarations: &Vec<Declaration>| {
            if !linked.insert(std::ptr::from_ref(declarations).cast()) {
                return;
            }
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
                if qualifier.len() > MAX_NAME_BYTES {
                    break; // no namespace is that long
                }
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
                ns.is_empty()
                    || scope.contains(ns)
                    || visible.binary_search_by(|v| v.as_str().cmp(ns)).is_ok()
            });
            link(links, from, callable.map(|&(_, path)| path));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn hostile_files_are_analyzed_and_linked_quickly() {
        let started = Instant::now();
        let numbered =
            |count: usize, line: fn(usize) -> String| -> String { (0..count).map(line).collect() };
        for source in [
            // A full name per nested block.
            "namespace a{\n".repeat(20_000),
            format!(
                "namespace {}a;\n{}",
                "a.".repeat(100_000),
                "using b;\n".repeat(5_000)
            ),
            // No brace to stop the search for `partial`, or for a parameter list.
            "class A \n".repeat(30_000),
            "delegate class A \n".repeat(5_000),
        ] {
            analyze(&source);
        }

        // Every namespace against every extension method.
        let wide = analyze(&format!(
            "{}{}",
            numbered(3_000, |i| format!("namespace n{i} {{}}\n")),
            numbered(3_000, |i| format!("static void M{i}(this int x) {{}}\n")),
        ));
        assert_eq!(wide.namespaces.len(), MAX_NAMESPACES);
        // Every qualified name against every part of one type.
        let parts = analyze(&"namespace N { partial class A { } }\n".repeat(5_000));
        let uses = analyze(&numbered(5_000, |i| format!("N.A.x{i}();\n")));
        let mut links = Links::new();
        link_all(
            &[("w.cs", &wide), ("p.cs", &parts), ("u.cs", &uses)],
            &[],
            &mut links,
        );
        assert!(links["u.cs"].contains("p.cs"));
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn delegates_and_nested_namespaces_are_still_declared() {
        let facts = analyze(
            "namespace A { namespace B.C {\n\
             public delegate Task<int> Handler<T>(T x);\n\
             partial /* x */ class D { } } }\n\
             namespace E { }",
        );
        let declared: Vec<(&str, &str, bool)> = facts
            .types
            .iter()
            .map(|t| (t.namespace.as_str(), t.name.as_str(), t.partial))
            .collect();
        assert_eq!(
            declared,
            [("A.B.C", "Handler", false), ("A.B.C", "D", true)]
        );
        assert_eq!(
            facts.namespaces.iter().collect::<Vec<_>>(),
            ["A", "A.B.C", "E"]
        );
    }
}
