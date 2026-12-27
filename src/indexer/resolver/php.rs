//! PHP names classes and functions by namespace: through `use` imports, as
//! qualified names, or relative to the current namespace. Those lookups are
//! matched against the declarations found in the project, which covers PSR-4,
//! classmap, and unconventional layouts alike. `require` paths that are
//! literal or relative to `__DIR__` are followed too.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lex::{self, Dialect, References};
use super::{closest, link, Links};
use crate::util::{dir, join};

/// One name brought in by a `use` statement, in lower case.
struct Import {
    function: bool,
    fqn: String,
    alias: String,
}

enum Include {
    /// Relative to the file's directory or one of its parents.
    FromDir { up: usize, path: String },
    /// Relative to the project root (Laravel's `base_path`).
    FromRoot(String),
    /// A bare literal, looked up beside the file and then at the root.
    Literal(String),
}

#[derive(Default)]
pub(super) struct Facts {
    namespace: String,
    /// Fully qualified, in lower case, as PHP compares these names.
    classes: Vec<String>,
    functions: Vec<String>,
    imports: Vec<Import>,
    includes: Vec<Include>,
    refs: References,
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("valid pattern")
}

static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)\bnamespace\s+(?P<namespace>[A-Za-z_][\w\\]*)\s*(?P<end>[;{])",
        r"|(?P<global>\bnamespace\s*\{)",
        r"|(?P<anonymous>\bnew\s+class\b)",
        r"|\b(?:class|interface|trait|enum)\s+(?P<class>[A-Za-z_]\w*)",
        r"|\bfunction\s+&?\s*(?P<function>[A-Za-z_]\w*)\s*\(",
        r"|(?P<use>\buse\b)",
        r"|[{}]",
    ))
});
static DIR_PATH: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?:__DIR__|dirname\(\s*__FILE__\s*\)|(?P<parent>dirname\(\s*__DIR__\s*(?:,\s*(?P<levels>\d)\s*)?\)))\s*\.\s*['"](?P<path>[^'"\n$]+\.php)['"]"#,
    )
});
static REQUIRE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"\b(?:require|include)(?:_once)?\b\s*\(?\s*(?P<base>base_path\(\s*)?['"](?P<path>[^'"\n$]+)['"]"#,
    )
});

#[derive(Clone, Copy, PartialEq)]
enum Frame {
    Namespace,
    Class,
    Block,
}

pub(super) fn analyze(path: &str, content: &str) -> Facts {
    let dialect = if path.ends_with(".blade.php") {
        Dialect::PhpTemplate
    } else {
        Dialect::Php
    };
    let code = lex::code_only(content, dialect);
    let mut facts = Facts::default();
    let blanked = scan(&code, &mut facts);

    // Matches inside comments were blanked in `code`.
    let live = |at: usize| code.as_bytes().get(at) == content.as_bytes().get(at);
    for found in DIR_PATH.captures_iter(content) {
        if found.get(0).is_some_and(|m| live(m.start())) {
            let levels = found.name("levels").and_then(|l| l.as_str().parse().ok());
            let up = found.name("parent").map_or(0, |_| levels.unwrap_or(1));
            let path = found["path"].to_string();
            facts.includes.push(Include::FromDir { up, path });
        }
    }
    for found in REQUIRE_PATH.captures_iter(content) {
        if found.get(0).is_some_and(|m| live(m.start())) {
            let path = found["path"].to_string();
            facts.includes.push(match found.name("base") {
                Some(_) => Include::FromRoot(path),
                None => Include::Literal(path),
            });
        }
    }
    facts.refs = lex::references(&lex::blank_ranges(&code, &blanked), dialect);
    facts
}

/// Records declarations and imports, and returns the statements that must not
/// count as references.
fn scan(code: &str, facts: &mut Facts) -> Vec<std::ops::Range<usize>> {
    let mut blanked = Vec::new();
    let mut frames: Vec<Frame> = Vec::new();
    let mut opening = None;
    let mut at = 0;
    while let Some(found) = DECLARATION.captures_at(code, at) {
        let Some(whole) = found.get(0) else { break };
        at = whole.end();
        // `Foo::class`, `$x->use`, and `$class` are not declarations.
        let before = &code[..whole.start()];
        let accessed = before.ends_with("::") || before.ends_with("->") || before.ends_with('$');
        let top_level = frames.iter().all(|&f| f == Frame::Namespace);
        let qualified = |name: &str| {
            let name = name.to_lowercase();
            if facts.namespace.is_empty() {
                name
            } else {
                format!("{}\\{name}", facts.namespace)
            }
        };
        if let Some(name) = found.name("namespace") {
            facts.namespace = name.as_str().to_lowercase();
            if &found["end"] == "{" {
                frames.push(Frame::Namespace);
            }
            blanked.push(whole.range());
        } else if found.name("global").is_some() {
            facts.namespace.clear();
            frames.push(Frame::Namespace);
        } else if found.name("anonymous").is_some() {
            opening = Some(Frame::Class);
        } else if let Some(name) = found.name("class") {
            if !accessed && !matches!(name.as_str(), "extends" | "implements") {
                facts.classes.push(qualified(name.as_str()));
                opening = Some(Frame::Class);
            }
        } else if let Some(name) = found.name("function") {
            // A function declared outside a class is global even when a guard
            // such as `if (!function_exists(...))` surrounds it.
            if !accessed && !frames.contains(&Frame::Class) {
                facts.functions.push(qualified(name.as_str()));
            }
            // A declaration is not a call of a function with the same name.
            blanked.push(name.range());
        } else if found.name("use").is_some() {
            // Inside a class `use` mixes in a trait; after `function (...)` it
            // captures variables.
            if top_level && !accessed && !code[at..].trim_start().starts_with('(') {
                let end = code[at..].find(';').map_or(code.len(), |n| at + n + 1);
                parse_use(&code[at..end], &mut facts.imports);
                blanked.push(whole.start()..end);
                at = end;
            }
        } else if whole.as_str() == "{" {
            frames.push(opening.take().unwrap_or(Frame::Block));
        } else {
            frames.pop();
        }
    }
    blanked
}

/// Parses what follows `use`: `A\B as C, D;` or `A\{B, function c};`.
fn parse_use(statement: &str, imports: &mut Vec<Import>) {
    let statement = statement.trim().trim_end_matches(';');
    let mut add = |prefix: &str, item: &str, mut function: bool| {
        let mut words: Vec<&str> = item.split_whitespace().collect();
        if words
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case("function"))
        {
            function = true;
            words.remove(0);
        }
        // Constants are not tracked.
        let Some(&name) = words.first().filter(|w| !w.eq_ignore_ascii_case("const")) else {
            return;
        };
        let fqn = format!("{prefix}{}", name.trim_start_matches('\\')).to_lowercase();
        let alias = match words.get(2) {
            Some(alias) => alias.to_lowercase(),
            None => fqn.rsplit('\\').next().unwrap_or(&fqn).to_string(),
        };
        imports.push(Import {
            function,
            fqn,
            alias,
        });
    };
    let (function, statement) = match statement.split_once(char::is_whitespace) {
        Some((word, rest)) if word.eq_ignore_ascii_case("function") => (true, rest),
        Some((word, _)) if word.eq_ignore_ascii_case("const") => return,
        _ => (false, statement),
    };
    match statement.split_once('{') {
        Some((prefix, group)) => {
            let prefix = prefix.trim().trim_start_matches('\\');
            for item in group.trim_end().trim_end_matches('}').split(',') {
                add(prefix, item, function);
            }
        }
        None => statement
            .split(',')
            .for_each(|item| add("", item, function)),
    }
}

pub(super) fn link_all(files: &[(&str, &Facts)], paths: &HashSet<&str>, links: &mut Links) {
    let mut classes: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut functions: HashMap<&str, Vec<&str>> = HashMap::new();
    for &(path, facts) in files {
        for class in &facts.classes {
            classes.entry(class).or_default().push(path);
        }
        for function in &facts.functions {
            functions.entry(function).or_default().push(path);
        }
    }

    for &(from, facts) in files {
        let aliases = |function: bool| -> HashMap<&str, &str> {
            facts
                .imports
                .iter()
                .filter(|i| i.function == function)
                .map(|i| (i.alias.as_str(), i.fqn.as_str()))
                .collect()
        };
        let (class_aliases, function_aliases) = (aliases(false), aliases(true));
        let relative = |name: &str| {
            if facts.namespace.is_empty() {
                name.to_string()
            } else {
                format!("{}\\{name}", facts.namespace)
            }
        };
        let mut depend = |index: &HashMap<&str, Vec<&str>>, fqn: &str| {
            let Some(declared) = index.get(fqn) else {
                return false;
            };
            if !declared.contains(&from) {
                link(links, from, closest(from, declared.iter().copied()));
            }
            true
        };

        for import in &facts.imports {
            let index = if import.function {
                &functions
            } else {
                &classes
            };
            depend(index, &import.fqn);
        }
        for name in &facts.refs.names {
            let lower = name.to_lowercase();
            match class_aliases.get(lower.as_str()) {
                Some(fqn) => depend(&classes, fqn),
                None => depend(&classes, &relative(&lower)),
            };
            if facts.refs.calls.contains(name) {
                // Unlike classes, functions fall back to the global namespace.
                let found = match function_aliases.get(lower.as_str()) {
                    Some(fqn) => depend(&functions, fqn),
                    None => depend(&functions, &relative(&lower)),
                };
                if !found {
                    depend(&functions, &lower);
                }
            }
        }
        for chain in &facts.refs.chains {
            let lower: Vec<String> = chain.iter().map(|s| s.to_lowercase()).collect();
            let fqn = match lower.split_first() {
                Some((head, rest)) if head.is_empty() => rest.join("\\"),
                Some((head, rest)) => match class_aliases.get(head.as_str()) {
                    Some(target) => format!("{target}\\{}", rest.join("\\")),
                    None => relative(&lower.join("\\")),
                },
                None => continue,
            };
            depend(&classes, &fqn);
            depend(&functions, &fqn);
        }
        for include in &facts.includes {
            let candidates = match include {
                Include::FromDir { up, path } => {
                    let base = (0..*up).fold(dir(from), |base, _| dir(&base));
                    vec![join(&[&base, path.trim_start_matches('/')])]
                }
                Include::FromRoot(path) => vec![join(&[path.trim_start_matches('/')])],
                Include::Literal(path) => vec![join(&[&dir(from), path]), join(&[path])],
            };
            let found = candidates.iter().find_map(|c| paths.get(c.as_str()));
            link(links, from, found.copied());
        }
    }
}
