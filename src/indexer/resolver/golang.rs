//! Go files of one package use each other's declarations without an import, so
//! a file depends on the siblings that declare a name it mentions, or alone
//! declare a method or field it selects. An import names a whole package; a file
//! depends on those of its files that declare something it selects, by qualified
//! or member name.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::lex::{self, is_name};
use super::paths::PathResolver;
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
    /// False when the file could not be read for these.
    read: bool,
    package: String,
    /// Each import, as the name given to it ("" for none) and its path.
    imports: Vec<(String, String)>,
    /// Method, field and interface method names declared, sorted.
    members: Vec<u64>,
    /// Each `a.b`, as `a` and `b`; `a` is 0 where it is not a plain name.
    selected: Vec<(u64, u64)>,
    /// Whether it runs code when its package is imported.
    init: bool,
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
    // Those positions are in the text with these line breaks.
    let content = if file.content.contains("\r\n") {
        Cow::Owned(file.content.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(file.content.as_str())
    };
    let code = blank_spans(&content, &file.non_code);
    let source = Source::new(&code);
    let mut facts = source.facts();
    facts.imports = source.imports(&code, &content);
    facts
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
    members: Vec<u64>,
    init: bool,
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

    /// The imports, whose paths are read from `raw`, the `code` with nothing
    /// blanked.
    fn imports(&self, code: &str, raw: &str) -> Vec<(String, String)> {
        let offset = |at: usize| self.tokens[at].as_ptr() as usize - code.as_ptr() as usize;
        let mut found = Vec::new();
        let mut at = 0;
        while at < self.tokens.len() {
            match self.get(at) {
                "import" => {
                    let next = self.skip_lines(at + 1);
                    let end = if self.get(next) == "(" {
                        self.closing[next].min(self.tokens.len())
                    } else {
                        self.end_of_statement(next, self.tokens.len())
                    };
                    let mut quote = next;
                    while quote < end {
                        let mark = self.get(quote);
                        if !matches!(mark, "\"" | "`") {
                            quote += 1;
                            continue;
                        }
                        let Some(close) = (quote + 1..end).find(|&c| self.get(c) == mark) else {
                            break;
                        };
                        let before = quote.checked_sub(1).map_or("", |b| self.get(b));
                        let named = before == "." || is_name(before) && before != "import";
                        let alias = if named { before } else { "" };
                        let path = raw.get(offset(quote) + 1..offset(close));
                        found.push((alias.to_string(), path.unwrap_or_default().to_string()));
                        quote = close + 1;
                    }
                    at = end.max(at + 1);
                }
                // Imports come before every declaration.
                "func" | "type" | "var" | "const" => break,
                _ => at += 1,
            }
        }
        found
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
        found.members.sort_unstable();
        found.members.dedup();
        Facts {
            read: true,
            package,
            imports: Vec::new(),
            members: found.members,
            selected: self.selected(),
            init: found.init,
            declared: found.declared,
            used,
        }
    }

    /// See [`Facts::selected`].
    fn selected(&self) -> Vec<(u64, u64)> {
        let mut selected = Vec::new();
        for at in (0..self.tokens.len()).filter(|&at| self.get(at) == ".") {
            let member = self.get(self.skip_lines(at + 1));
            if !is_name(member) {
                continue;
            }
            let before = at.checked_sub(1).map_or("", |b| self.get(b));
            let plain = is_name(before) && (at < 2 || self.get(at - 2) != ".");
            let receiver = if plain { lex::key(before) } else { 0 };
            selected.push((receiver, lex::key(member)));
        }
        selected.sort_unstable();
        selected.dedup();
        selected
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
        if method && is_name(self.get(name)) {
            found.members.push(lex::key(self.get(name)));
        }
        found.init |= !method && self.get(name) == "init";
        if !method && is_name(self.get(name)) && !matches!(self.get(name), "init" | "main" | "_") {
            found.declared.push((lex::key(self.get(name)), false));
        }
        // The body is the first brace that is not part of a type.
        let mut body = usize::MAX;
        let mut end = name + 1;
        while end < self.tokens.len() {
            match self.get(end) {
                "(" | "[" => end = self.closing[end],
                "{" if matches!(self.previous(end), "struct" | "interface") => {
                    end = self.closing[end];
                }
                "{" => {
                    body = end;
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
        // What a body declares is local to it: no other file can select it.
        let body = body.min(end);
        self.inner(start + 1, body, &mut locals, &mut skip, &mut found.members);
        self.inner(body, end, &mut locals, &mut skip, &mut Vec::new());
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
        members: &mut Vec<u64>,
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
                    self.members(at + 1, interface, skip, members);
                }
                _ => {}
            }
        }
    }

    /// The positions of the field or method names between a type's braces, and
    /// the names themselves, those of embedded fields included.
    fn members(
        &self,
        open: usize,
        interface: bool,
        skip: &mut HashSet<usize>,
        members: &mut Vec<u64>,
    ) {
        let end = self.closing[open].min(self.tokens.len());
        let mut at = open + 1;
        while at < end {
            let line = self.skip_lines(at);
            if interface {
                if is_name(self.get(line)) && self.get(line + 1) == "(" {
                    skip.insert(line);
                    members.push(lex::key(self.get(line)));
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
                    let names = (line..=last).step_by(2);
                    members.extend(names.map(|at| lex::key(self.get(at))));
                } else {
                    // `*pkg.Base[T]` is the field `Base`.
                    let mut base = line + usize::from(self.get(line) == "*");
                    while self.get(base + 1) == "." {
                        base += 2;
                    }
                    if is_name(self.get(base)) {
                        members.push(lex::key(self.get(base)));
                    }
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
        self.inner(start + 1, end, &mut locals, &mut skip, &mut found.members);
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

/// Links each file to what its imports name: of an imported package, the files
/// that declare something the importer selects or that run code on import, and
/// all of them where that cannot be told.
pub(super) fn link_imports(
    files: &[(&FileSnapshot, &Facts)],
    paths: &mut PathResolver,
    links: &mut Links,
) {
    let facts: HashMap<&str, &Facts> = files.iter().map(|&(f, x)| (&*f.path, x)).collect();
    for &(file, from) in files {
        let from_path = file.path.as_str();
        let locals = from.import_names();
        for imported in &file.imports {
            let targets = paths.resolve_one(from_path, "go", imported);
            let used = used_files(from, &locals, imported, &targets, &facts);
            link(links, from_path, used);
        }
    }
}

impl Facts {
    /// Whether it declares `name` at the top level.
    fn declares(&self, name: u64) -> bool {
        self.declared.binary_search(&(name, false)).is_ok()
            || self.declared.binary_search(&(name, true)).is_ok()
    }

    /// The names its imports go by.
    fn import_names(&self) -> HashSet<u64> {
        self.imports
            .iter()
            .map(|(alias, path)| match alias.as_str() {
                "" => lex::key(last_element(path)),
                alias => lex::key(alias),
            })
            .collect()
    }
}

/// The name a package is imported under unless it says otherwise: the last
/// element of its path, or the one before a major version.
fn last_element(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or_default();
    let version = last
        .strip_prefix('v')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    match parts.next() {
        Some(before) if version => before,
        _ => last,
    }
}

/// Which of `targets`, the files of the package imported as `path`, `from` uses.
fn used_files<'a>(
    from: &Facts,
    locals: &HashSet<u64>,
    path: &str,
    targets: &'a [String],
    facts: &HashMap<&str, &Facts>,
) -> Vec<&'a str> {
    let all = || targets.iter().map(String::as_str).collect();
    let alias = from.imports.iter().find(|(_, p)| p == path);
    // A dot import names nothing, and a blank one is for what it runs.
    let Some((alias, _)) = alias.filter(|(a, _)| !matches!(a.as_str(), "." | "_")) else {
        return all();
    };
    let names: HashSet<u64> = if alias.is_empty() {
        let found = targets.iter().filter_map(|t| facts.get(t.as_str()));
        found.map(|f| lex::key(&f.package)).collect()
    } else {
        HashSet::from([lex::key(alias)])
    };
    let (mut qualified, mut members) = (HashSet::new(), HashSet::new());
    for &(receiver, name) in &from.selected {
        let package = names.contains(&receiver);
        if package {
            qualified.insert(name);
        }
        // A local variable may bear the package's name.
        if package || !locals.contains(&receiver) {
            members.insert(name);
        }
    }
    let used: Vec<&str> = targets
        .iter()
        .filter(|target| {
            facts.get(target.as_str()).is_none_or(|f| {
                !f.read
                    || f.init
                    || qualified.iter().any(|&name| f.declares(name))
                    || members
                        .iter()
                        .any(|name| f.members.binary_search(name).is_ok())
            })
        })
        .map(String::as_str)
        .collect();
    if used.is_empty() {
        all()
    } else {
        used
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
        let mut declared_members: HashMap<u64, Vec<&str>> = HashMap::new();
        for &(path, facts) in members {
            for &(name, value) in &facts.declared {
                declared.entry(name).or_default().push((path, value));
            }
            for &name in &facts.members {
                declared_members.entry(name).or_default().push(path);
            }
        }
        for &(from, facts) in members {
            let test = from.ends_with("_test.go");
            let visible = |path: &&str| test || !path.ends_with("_test.go");
            // Without types a member name shared by several files says nothing;
            // one file's alone is that file's.
            let imports = facts.import_names();
            for &(receiver, name) in &facts.selected {
                if imports.contains(&receiver) {
                    continue;
                }
                let found = declared_members.get(&name).into_iter().flatten();
                let mut found = found.filter(|p| visible(p));
                match (found.next(), found.next()) {
                    (Some(&only), None) if only != from => link(links, from, [only]),
                    _ => {}
                }
            }
            for &(name, key) in &facts.used {
                // A name this file declares is its own.
                if facts.declares(name) {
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
