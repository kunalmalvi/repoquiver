//! Go files of one package use each other's top-level declarations without an
//! import, so a file depends on the siblings that declare a name it mentions.

use std::collections::{HashMap, HashSet};

use super::lex::{self, is_name};
use super::{link, Links};
use crate::model::FileSnapshot;
use crate::parser::blank_spans;
use crate::util::dir;

/// A name declared in more files than this, such as a method stub repeated per
/// platform, links only the first ones.
const MAX_DECLARING_FILES: usize = 32;

const KEYWORDS: [&str; 25] = [
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
];

#[derive(Default)]
pub(super) struct Facts {
    package: String,
    /// Top-level names, and whether each is a variable or constant.
    declared: Vec<(u64, bool)>,
    /// Names used that are not local, and whether each was only seen as the key
    /// of a composite literal, where only a variable or constant can stand.
    used: Vec<(u64, bool)>,
}

pub(super) fn analyze(file: &FileSnapshot) -> Facts {
    // Without the positions of comments and literals, any mention would count.
    if !file.lexed {
        return Facts::default();
    }
    let code = blank_spans(&file.content, &file.non_code);
    Source::new(&code).facts()
}

struct Source<'a> {
    tokens: Vec<&'a str>,
    /// For an opening bracket, the position of the one that closes it.
    closing: Vec<usize>,
}

/// What one file's declarations add up to.
#[derive(Default)]
struct Found {
    declared: Vec<(u64, bool)>,
    used: HashMap<u64, bool>,
}

impl<'a> Source<'a> {
    fn new(code: &'a str) -> Self {
        let tokens = lex::tokens(code);
        let mut closing = vec![tokens.len(); tokens.len()];
        let mut open = Vec::new();
        for (at, &token) in tokens.iter().enumerate() {
            match token {
                "(" | "[" | "{" => open.push(at),
                ")" | "]" | "}" => {
                    if let Some(from) = open.pop() {
                        closing[from] = at;
                    }
                }
                _ => {}
            }
        }
        Source { tokens, closing }
    }

    fn get(&self, at: usize) -> &'a str {
        self.tokens.get(at).copied().unwrap_or("")
    }

    /// The position of the next token that is not a line break.
    fn skip_lines(&self, mut at: usize) -> usize {
        while self.get(at) == "\n" {
            at += 1;
        }
        at
    }

    fn previous(&self, at: usize) -> &'a str {
        let before = self.tokens[..at].iter().rev();
        before.copied().find(|&t| t != "\n").unwrap_or("")
    }

    /// Where the statement starting at `at` ends: a line break or semicolon
    /// outside brackets, after a token that can end a line.
    fn end_of_statement(&self, mut at: usize, limit: usize) -> usize {
        const OPERATORS: [&str; 14] = [
            "=", "+", "-", "*", "/", "%", "&", "|", "^", "<", ">", "!", ",", ".",
        ];
        // Looking back over blank lines at each of them would be quadratic.
        let mut last = self.previous(at);
        while at < limit {
            match self.get(at) {
                "\n" if !OPERATORS.contains(&last) => break,
                "\n" => {}
                ";" => break,
                "(" | "[" | "{" => {
                    at = self.closing[at];
                    last = ")";
                }
                token => last = token,
            }
            at += 1;
        }
        at.min(limit)
    }

    fn facts(&self) -> Facts {
        let mut package = String::new();
        let mut found = Found::default();
        let mut at = 0;
        while at < self.tokens.len() {
            at = match self.get(at) {
                "package" => {
                    package = self.get(at + 1).to_string();
                    at + 2
                }
                "import" => {
                    let next = self.skip_lines(at + 1);
                    if self.get(next) == "(" {
                        self.closing[next] + 1
                    } else {
                        self.end_of_statement(next, self.tokens.len()) + 1
                    }
                }
                "func" => self.function(at, &mut found),
                "type" | "var" | "const" => self.general(at, &mut found),
                _ => at + 1,
            };
        }
        let mut used: Vec<(u64, bool)> = found.used.into_iter().collect();
        used.sort_unstable();
        found.declared.sort_unstable();
        found.declared.dedup();
        Facts {
            package,
            declared: found.declared,
            used,
        }
    }

    /// A function or method declaration; returns the position after it.
    fn function(&self, start: usize, found: &mut Found) -> usize {
        let mut at = self.skip_lines(start + 1);
        let mut locals = HashSet::new();
        let method = self.get(at) == "(";
        if method {
            let end = self.closing[at];
            let inside: Vec<&str> = self.tokens[(at + 1).min(end)..end].to_vec();
            // The type arguments of `(s *Stack[T])` are its parameters.
            let arguments = inside
                .iter()
                .position(|&t| t == "[")
                .unwrap_or(inside.len());
            locals.extend(inside[arguments..].iter().copied().filter(|t| is_name(t)));
            // `(s *Server)` names a receiver; `(Server)` does not.
            if inside[..arguments].iter().filter(|t| is_name(t)).count() > 1 {
                locals.extend(inside.iter().find(|t| is_name(t)).copied());
            }
            at = self.skip_lines(end + 1);
        }
        let name = at;
        if !method && is_name(self.get(name)) && !matches!(self.get(name), "init" | "main" | "_") {
            found.declared.push((lex::key(self.get(name)), false));
        }
        // The body is the first brace that is not part of a type.
        let mut end = name + 1;
        while end < self.tokens.len() {
            match self.get(end) {
                "(" | "[" => end = self.closing[end],
                "{" if matches!(self.previous(end), "struct" | "interface") => {
                    end = self.closing[end];
                }
                "{" => {
                    end = self.closing[end];
                    break;
                }
                "\n" | ";" => break,
                _ => {}
            }
            end += 1;
        }
        let end = end.min(self.tokens.len());
        let mut skip = HashSet::from([name]);
        if self.get(name + 1) == "[" {
            self.parameters(name + 1, &mut locals);
            let open = self.closing[name + 1] + 1;
            self.parameters(open, &mut locals);
            self.parameters(self.closing.get(open).map_or(end, |c| c + 1), &mut locals);
        } else {
            self.parameters(name + 1, &mut locals);
            let results = self.closing.get(name + 1).map_or(end, |c| c + 1);
            self.parameters(results, &mut locals);
        }
        self.inner(start + 1, end, &mut locals, &mut skip);
        self.uses(start + 1, end, &locals, &skip, found);
        end + 1
    }

    /// The names of a parameter, result, or type parameter list. Either every
    /// entry names its type or none does.
    fn parameters(&self, open: usize, locals: &mut HashSet<&'a str>) {
        if !matches!(self.get(open), "(" | "[") {
            return;
        }
        let end = self.closing[open].min(self.tokens.len());
        let mut entries = Vec::new();
        let mut from = open + 1;
        let mut at = from;
        while at <= end {
            if at == end || self.get(at) == "," {
                entries.push((self.skip_lines(from), at));
                from = at + 1;
            } else if matches!(self.get(at), "(" | "[" | "{") {
                at = self.closing[at].min(end - 1);
            }
            at += 1;
        }
        let named = |&(from, to): &(usize, usize)| {
            let first = self.get(from);
            let second = self.get(from + 1);
            // Not `pkg.Type`, `func()`, or a generic `List[T]`.
            from + 1 < to
                && is_name(first)
                && !KEYWORDS.contains(&first)
                && !matches!(second, "." | "\n")
                && (second != "[" || matches!(self.get(from + 2), "]"))
        };
        if entries.iter().any(named) {
            let firsts = entries.iter().filter(|(from, to)| from < to);
            locals.extend(
                firsts
                    .map(|&(from, _)| self.get(from))
                    .filter(|t| is_name(t)),
            );
        }
    }

    /// Collects what a declaration binds inside itself, and the positions of
    /// field and method names, which refer to nothing.
    fn inner(
        &self,
        from: usize,
        to: usize,
        locals: &mut HashSet<&'a str>,
        skip: &mut HashSet<usize>,
    ) {
        for at in from..to {
            match self.get(at) {
                ":=" => {
                    let mut back = at;
                    while back > from && is_name(self.get(back - 1)) {
                        locals.insert(self.get(back - 1));
                        if back < from + 2 || self.get(back - 2) != "," {
                            break;
                        }
                        back -= 2;
                    }
                }
                // A function literal or type.
                "func" if at > from && self.get(at + 1) == "(" => {
                    self.parameters(at + 1, locals);
                    self.parameters(self.closing[at + 1] + 1, locals);
                }
                "var" | "const" | "type" if at > from => {
                    for name in self.spec_names(at) {
                        locals.insert(self.get(name));
                    }
                }
                "struct" | "interface" if self.get(at + 1) == "{" => {
                    let interface = self.get(at) == "interface";
                    self.members(at + 1, interface, skip);
                }
                _ => {}
            }
        }
    }

    /// The positions of the field or method names between a type's braces.
    fn members(&self, open: usize, interface: bool, skip: &mut HashSet<usize>) {
        let end = self.closing[open].min(self.tokens.len());
        let mut at = open + 1;
        while at < end {
            let line = self.skip_lines(at);
            if interface {
                if is_name(self.get(line)) && self.get(line + 1) == "(" {
                    skip.insert(line);
                }
            } else {
                // `a, b int`, as opposed to an embedded `Base` or `pkg.Base`.
                let mut last = line;
                while self.get(last + 1) == "," {
                    last += 2;
                }
                let next = self.get(last + 1);
                let typed = !matches!(next, "" | "\n" | ";" | "}" | "." | "\"" | "`");
                if typed && is_name(self.get(line)) {
                    skip.extend((line..=last).step_by(2));
                }
            }
            at = self.end_of_statement(line, end) + 1;
        }
    }

    /// The positions of the names that the `type`, `var`, or `const` keyword at
    /// `at` declares.
    fn spec_names(&self, at: usize) -> Vec<usize> {
        let keyword = self.get(at);
        let mut names = Vec::new();
        let mut spec = |mut at: usize| {
            while is_name(self.get(at)) {
                names.push(at);
                if keyword == "type" || self.get(at + 1) != "," {
                    break;
                }
                at = self.skip_lines(at + 2);
            }
        };
        let next = self.skip_lines(at + 1);
        if self.get(next) != "(" {
            spec(next);
            return names;
        }
        let end = self.closing[next].min(self.tokens.len());
        let mut at = next + 1;
        while at < end {
            let line = self.skip_lines(at);
            if line >= end {
                break;
            }
            spec(line);
            at = self.end_of_statement(line, end) + 1;
        }
        names
    }

    /// A top-level `type`, `var`, or `const`; returns the position after it.
    fn general(&self, start: usize, found: &mut Found) -> usize {
        let next = self.skip_lines(start + 1);
        let end = if self.get(next) == "(" {
            self.closing[next].min(self.tokens.len())
        } else {
            self.end_of_statement(next, self.tokens.len())
        };
        let value = self.get(start) != "type";
        let mut locals = HashSet::new();
        let mut skip = HashSet::new();
        for name in self.spec_names(start) {
            if self.get(name) != "_" {
                found.declared.push((lex::key(self.get(name)), value));
            }
            skip.insert(name);
            // `type List[T any]`, unlike the array `type Block [Size]byte`.
            if !value
                && self.get(name + 1) == "["
                && is_name(self.get(name + 2))
                && self.get(name + 3) != "]"
            {
                self.parameters(name + 1, &mut locals);
            }
        }
        self.inner(start + 1, end, &mut locals, &mut skip);
        self.uses(start + 1, end, &locals, &skip, found);
        end + 1
    }

    /// Records the names mentioned in `from..to` that are neither members of
    /// something nor bound locally.
    fn uses(
        &self,
        from: usize,
        to: usize,
        locals: &HashSet<&str>,
        skip: &HashSet<usize>,
        found: &mut Found,
    ) {
        for at in from..to.min(self.tokens.len()) {
            let name = self.get(at);
            if !is_name(name) || skip.contains(&at) || self.previous(at) == "." {
                continue;
            }
            if KEYWORDS.contains(&name) || locals.contains(name) {
                continue;
            }
            let key = self.get(at + 1) == ":" && matches!(self.previous(at), "{" | ",");
            *found.used.entry(lex::key(name)).or_insert(true) &= key;
        }
    }
}

/// Links each file to the files of its package that declare what it uses. No
/// import is involved, so these links are never part of an import cycle.
pub(super) fn link_all(files: &[(&str, &Facts)], links: &mut Links) {
    let mut packages: HashMap<(String, &str), Vec<(&str, &Facts)>> = HashMap::new();
    for &(path, facts) in files {
        if !facts.package.is_empty() {
            let package = (dir(path), facts.package.as_str());
            packages.entry(package).or_default().push((path, facts));
        }
    }
    for members in packages.values() {
        let mut declared: HashMap<u64, Vec<(&str, bool)>> = HashMap::new();
        for &(path, facts) in members {
            for &(name, value) in &facts.declared {
                declared.entry(name).or_default().push((path, value));
            }
        }
        for &(from, facts) in members {
            let test = from.ends_with("_test.go");
            for &(name, key) in &facts.used {
                // A name this file declares is its own.
                if facts.declared.binary_search(&(name, false)).is_ok()
                    || facts.declared.binary_search(&(name, true)).is_ok()
                {
                    continue;
                }
                let targets = declared
                    .get(&name)
                    .into_iter()
                    .flatten()
                    .filter(|(path, value)| {
                        (*value || !key) && (test || !path.ends_with("_test.go"))
                    })
                    .map(|&(path, _)| path);
                link(links, from, targets.take(MAX_DECLARING_FILES));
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
        for unit in [
            "func ",
            "func(",
            "type (",
            "var a, ",
            "x :=\n",
            "a, x := ",
            "struct{",
            "interface{ a()\n",
            "}",
            "var x = a +\n",
            "func f(a b, c d) {}\n",
            "\n",
        ] {
            let code = unit.repeat((1 << 19) / unit.len());
            Source::new(&code).facts();
        }
        Source::new(&format!("var x = a +{}b", "\n".repeat(1 << 19))).facts();
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
    }
}
