//! Nothing includes a C or C++ implementation file. A file that includes a
//! header and uses a name which that header declares depends on the file that
//! defines it.

use std::collections::{HashMap, HashSet, VecDeque};

use rayon::prelude::*;

use super::lex::{self, is_name};
use super::{closest, link, Links};
use crate::model::FileSnapshot;
use crate::parser::{blank_spans, is_test_path};
use crate::util::{base, ext};

/// Headers followed from one file, nearest first.
const MAX_HEADERS: usize = 512;
/// A name defined in more files than this says nothing about which is meant.
const MAX_DEFINITIONS: usize = 1024;
/// Files one name links to at most, and headers considered to declare it.
const MAX_TARGETS: usize = 32;

#[derive(Default)]
pub(super) struct Facts {
    /// Names that are not members of something, sorted.
    names: Vec<u64>,
    /// Names after `.` or `->`, sorted.
    members: Vec<u64>,
    /// Variables an implementation file defines at file scope, or a header
    /// declares `extern`.
    globals: Vec<u64>,
}

fn is_header(path: &str) -> bool {
    let extension = ext(path);
    [".h", ".hh", ".hpp", ".hxx"]
        .iter()
        .any(|e| extension.eq_ignore_ascii_case(e))
}

pub(super) fn analyze(file: &FileSnapshot) -> Facts {
    // Without the positions of comments and literals, any mention would count.
    if !file.lexed {
        return Facts::default();
    }
    let code = blank_spans(&file.content, &file.non_code);
    // `<list.h>` and the like are no names, and directives no statements.
    let mut used = String::with_capacity(code.len());
    let mut statements = String::with_capacity(code.len());
    let mut continued = false;
    for line in code.split_inclusive('\n') {
        let directive = line.trim_start().strip_prefix('#');
        let include = directive.is_some_and(|d| d.trim_start().starts_with("include"));
        let hidden = continued || directive.is_some();
        continued = hidden && line.trim_end().ends_with('\\');
        used.push_str(if include { "\n" } else { line });
        statements.push_str(if hidden { "\n" } else { line });
    }

    let mut facts = Facts::default();
    let mut previous = "";
    for token in lex::tokens(&used) {
        if token == "\n" {
            continue;
        }
        if is_name(token) {
            let list = if matches!(previous, "." | "->") {
                &mut facts.members
            } else {
                &mut facts.names
            };
            list.push(lex::key(token));
        }
        previous = token;
    }
    facts.globals = globals(&lex::tokens(&statements), is_header(&file.path));
    for list in [&mut facts.names, &mut facts.members, &mut facts.globals] {
        list.sort_unstable();
        list.dedup();
        list.shrink_to_fit();
    }
    facts
}

/// The variables declared by the statements outside all blocks, other than
/// those of namespaces and `extern "C"`.
fn globals(tokens: &[&str], header: bool) -> Vec<u64> {
    let mut found = Vec::new();
    let mut statement: Vec<&str> = Vec::new();
    let mut depth = 0usize;
    // The bracket that opened the block being skipped, and its partner.
    let mut skipping: Option<(&str, &str)> = None;
    for &token in tokens {
        if let Some((open, close)) = skipping {
            if token == open {
                depth += 1;
            } else if token == close {
                depth -= 1;
                if depth == 0 {
                    skipping = None;
                    // A function body ends its statement.
                    if open == "{" && statement.contains(&"(") && !statement.contains(&"=") {
                        statement.clear();
                    }
                }
            }
            continue;
        }
        match token {
            "\n" => {}
            ";" => {
                declared(&statement, header, &mut found);
                statement.clear();
            }
            "}" => statement.clear(),
            "{" => {
                let transparent = statement.first() == Some(&"namespace")
                    || (statement.first() == Some(&"extern") && statement.get(1) == Some(&"\""));
                if transparent {
                    statement.clear();
                } else {
                    (skipping, depth) = (Some(("{", "}")), 1);
                }
            }
            "(" | "[" => {
                statement.push(token);
                let pair = if token == "(" { ("(", ")") } else { ("[", "]") };
                (skipping, depth) = (Some(pair), 1);
            }
            _ => statement.push(token),
        }
    }
    found
}

/// The names of `type a, *b = 1;`, or in a header of `extern type a;`.
fn declared(statement: &[&str], header: bool, found: &mut Vec<u64>) {
    let Some(&first) = statement.first() else {
        return;
    };
    let wanted = if header {
        first == "extern" && !statement.contains(&"(")
    } else {
        let other = [
            "typedef", "extern", "static", "using", "friend", "template", "return",
        ];
        let call = statement
            .iter()
            .take_while(|&&t| t != "=")
            .any(|&t| t == "(");
        !other.contains(&first) && !call
    };
    if !wanted {
        return;
    }
    for (at, part) in statement.split(|&t| t == ",").enumerate() {
        let declarator = part.split(|&t| t == "=" || t == "[").next().unwrap_or(part);
        // A lone name is no declaration.
        if at == 0 && declarator.len() < 2 {
            return;
        }
        if let Some(name) = declarator.iter().rev().find(|t| is_name(t)) {
            found.push(lex::key(name));
        }
    }
}

/// What the implementation files define, by name.
#[derive(Default)]
struct Definitions {
    /// Functions and global variables.
    free: HashMap<u64, Vec<usize>>,
    /// Methods, by class.
    classes: HashMap<u64, Vec<usize>>,
    /// Method names, with their class; `None` when several classes share one.
    methods: HashMap<u64, Option<(u64, Vec<usize>)>>,
}

impl Definitions {
    fn names(&self, name: u64) -> bool {
        self.free.contains_key(&name)
            || self.classes.contains_key(&name)
            || self.methods.contains_key(&name)
    }
}

/// Files are visited in order, so a repeat is always the last entry.
fn add(list: &mut Vec<usize>, file: usize) {
    if list.last() != Some(&file) {
        list.push(file);
    }
}

/// `links` holds the includes. What this adds goes to `weak`: a use is not an
/// include, so it cannot make an include cycle.
pub(super) fn link_all(files: &[(&FileSnapshot, &Facts)], links: &Links, weak: &mut Links) {
    let indexes: HashMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(at, (file, _))| (file.path.as_str(), at))
        .collect();
    let headers: Vec<bool> = files.iter().map(|(f, _)| is_header(&f.path)).collect();
    let tests: Vec<bool> = files.iter().map(|(f, _)| is_test_path(&f.path)).collect();
    let includes: Vec<Vec<usize>> = files
        .iter()
        .map(|(file, _)| {
            let targets = links.get(&file.path).into_iter().flatten();
            targets
                .filter_map(|t| indexes.get(t.as_str()).copied())
                .filter(|&t| headers[t])
                .collect()
        })
        .collect();

    let externs: HashSet<u64> = files
        .iter()
        .zip(&headers)
        .filter(|(_, &header)| header)
        .flat_map(|((_, facts), _)| facts.globals.iter().copied())
        .collect();
    // `void a::f() {}` defines a method only if `a` is a class, not a namespace.
    let types: HashSet<&str> = files
        .iter()
        .flat_map(|(file, _)| &file.symbols)
        .filter(|s| matches!(s.kind.as_str(), "class" | "struct"))
        .map(|s| s.name.as_str())
        .collect();
    let mut definitions = Definitions::default();
    for (at, (file, facts)) in files.iter().enumerate() {
        if headers[at] {
            continue;
        }
        for &global in facts.globals.iter().filter(|g| externs.contains(g)) {
            add(definitions.free.entry(global).or_default(), at);
        }
        for symbol in file.symbols.iter().filter(|s| s.exported) {
            let name = lex::key(&symbol.name);
            match symbol.kind.as_str() {
                "method" if types.contains(symbol.parent.as_str()) => {
                    let class = lex::key(&symbol.parent);
                    add(definitions.classes.entry(class).or_default(), at);
                    let entry = definitions
                        .methods
                        .entry(name)
                        .or_insert_with(|| Some((class, Vec::new())));
                    match entry {
                        Some((known, list)) if *known == class => add(list, at),
                        _ => *entry = None,
                    }
                }
                "function" | "method" if symbol.name != "main" => {
                    add(definitions.free.entry(name).or_default(), at);
                }
                _ => {}
            }
        }
    }

    // The headers that mention each defined name.
    let mut mentions: HashMap<u64, HashSet<usize>> = HashMap::new();
    for (at, (_, facts)) in files.iter().enumerate() {
        if !headers[at] {
            continue;
        }
        for &name in facts.names.iter().chain(&facts.members) {
            if definitions.names(name) {
                mentions.entry(name).or_default().insert(at);
            }
        }
    }

    let program = Program {
        files,
        headers,
        tests,
        includes,
        definitions,
        mentions,
    };
    // Each file's targets depend on no other's, so they are found in parallel.
    let found: Vec<HashSet<&str>> = (0..files.len())
        .into_par_iter()
        .map(|at| program.used_by(at))
        .collect();
    for ((file, _), targets) in files.iter().zip(found) {
        link(weak, &file.path, targets);
    }
}

/// What is known about all the C and C++ files.
struct Program<'a> {
    files: &'a [(&'a FileSnapshot, &'a Facts)],
    headers: Vec<bool>,
    tests: Vec<bool>,
    /// The headers each file includes.
    includes: Vec<Vec<usize>>,
    definitions: Definitions,
    /// The headers that mention each defined name.
    mentions: HashMap<u64, HashSet<usize>>,
}

impl<'a> Program<'a> {
    /// The implementation files that the file at `at` uses.
    fn used_by(&self, at: usize) -> HashSet<&'a str> {
        let mut targets = HashSet::new();
        if self.headers[at] {
            return targets;
        }
        let mut visible = HashSet::new();
        let mut queue = VecDeque::from([at]);
        while let Some(next) = queue.pop_front() {
            for &header in &self.includes[next] {
                if visible.len() < MAX_HEADERS && visible.insert(header) {
                    queue.push_back(header);
                }
            }
        }
        if visible.is_empty() {
            return targets;
        }
        let (file, facts) = self.files[at];
        // A file's own function, `static` ones included, hides any other.
        let own: HashSet<u64> = file
            .symbols
            .iter()
            .filter(|s| s.kind == "function")
            .map(|s| lex::key(&s.name))
            .collect();
        let defines =
            |list: Option<&Vec<usize>>| list.is_some_and(|l| l.binary_search(&at).is_ok());

        let definitions = &self.definitions;
        for &name in &facts.names {
            if let Some(list) = definitions.free.get(&name) {
                if !own.contains(&name) && !defines(Some(list)) {
                    self.use_of(at, name, list, &visible, &mut targets);
                }
            }
            if let Some(list) = definitions.classes.get(&name) {
                if !defines(Some(list)) {
                    self.use_of(at, name, list, &visible, &mut targets);
                }
            }
        }
        for &name in facts.names.iter().chain(&facts.members) {
            if let Some(Some((class, list))) = definitions.methods.get(&name) {
                if !defines(definitions.classes.get(class)) {
                    self.use_of(at, name, list, &visible, &mut targets);
                }
            }
        }
        targets
    }

    /// Adds the definitions of `name` that a header visible to `at` declares.
    fn use_of(
        &self,
        at: usize,
        name: u64,
        defined_in: &[usize],
        visible: &HashSet<usize>,
        targets: &mut HashSet<&'a str>,
    ) {
        if defined_in.len() > MAX_DEFINITIONS {
            return;
        }
        let Some(mentioning) = self.mentions.get(&name) else {
            return;
        };
        let (small, large) = if mentioning.len() < visible.len() {
            (mentioning, visible)
        } else {
            (visible, mentioning)
        };
        let mut declaring: Vec<usize> = small
            .iter()
            .copied()
            .filter(|h| large.contains(h))
            .collect();
        if declaring.is_empty() {
            return;
        }
        declaring.sort_unstable();
        declaring.truncate(MAX_TARGETS);
        let candidates: Vec<usize> = defined_in
            .iter()
            .copied()
            .filter(|&d| d != at && (self.tests[at] || !self.tests[d]))
            .collect();
        let path = |file: usize| self.files[file].0.path.as_str();
        // Prefer the file that goes with the header, list.c for list.h, then
        // one that includes it.
        let named_alike = |&d: &usize| declaring.iter().any(|&h| stem(path(d)) == stem(path(h)));
        let including = |&d: &usize| declaring.iter().any(|h| self.includes[d].contains(h));
        let mut chosen: Vec<usize> = candidates.iter().copied().filter(named_alike).collect();
        if chosen.is_empty() {
            chosen = candidates.iter().copied().filter(including).collect();
        }
        if chosen.is_empty() {
            chosen = candidates;
        }
        let near = closest(path(at), chosen.iter().map(|&d| path(d)));
        targets.extend(near.into_iter().take(MAX_TARGETS));
    }
}

fn stem(path: &str) -> &str {
    let name = base(path);
    name.strip_suffix(ext(name)).unwrap_or(name)
}
