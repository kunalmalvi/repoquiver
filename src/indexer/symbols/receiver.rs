//! Whose member a `receiver.name` occurrence is, as far as the text of one file
//! shows. There is no type inference: only what the text makes certain rules an
//! occurrence out, and anything else stays, matched by name only.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::visibility::{chain_root, code_before, FileContext};
use super::{find_identifier, line_span};
use crate::model::{Around, FileSnapshot, Symbol};

/// How many lines above an occurrence are searched for its receiver's type.
const MAX_LOOKBACK_LINES: usize = 300;

/// Objects every JavaScript program has.
const JS_GLOBALS: [&str; 16] = [
    "Array",
    "Atomics",
    "Buffer",
    "Date",
    "Intl",
    "JSON",
    "Math",
    "Number",
    "Object",
    "Promise",
    "Reflect",
    "String",
    "Symbol",
    "console",
    "performance",
    "process",
];

/// Java's `java.lang` classes that nothing needs to import.
const JAVA_LANG: [&str; 20] = [
    "Boolean",
    "Byte",
    "Character",
    "Class",
    "Double",
    "Enum",
    "Float",
    "Integer",
    "Iterable",
    "Long",
    "Math",
    "Number",
    "Short",
    "String",
    "StringBuffer",
    "StringBuilder",
    "System",
    "Thread",
    "Throwable",
    "Void",
];

/// Platform classes that nothing extends.
const JAVA_FINAL: [&str; 10] = [
    "Boolean",
    "Byte",
    "Character",
    "Double",
    "Float",
    "Integer",
    "Long",
    "Short",
    "String",
    "StringBuilder",
];

/// What each Java type of the project extends and implements.
#[derive(Default)]
pub(super) struct Hierarchy {
    supers: HashMap<Box<str>, Vec<Box<str>>>,
    /// Types whose signature was cut before their supertypes ended.
    cut: HashSet<Box<str>>,
}

impl Hierarchy {
    pub(super) fn collect(files: &[Arc<FileSnapshot>]) -> Self {
        let mut found = Hierarchy::default();
        for file in files.iter().filter(|f| f.language == "java") {
            for symbol in file.symbols.iter().filter(|s| is_type(s)) {
                let supers = found
                    .supers
                    .entry(Box::from(symbol.name.as_str()))
                    .or_default();
                supers.extend(supertypes(&symbol.signature).into_iter().map(Box::from));
                if symbol.signature.ends_with('…') {
                    found.cut.insert(Box::from(symbol.name.as_str()));
                }
            }
        }
        found
    }

    /// Whether the project declares a type of this name.
    pub(super) fn declares(&self, name: &str) -> bool {
        self.supers.contains_key(name)
    }

    /// Every ancestor of a type, and whether the project cannot see them all.
    fn lineage<'s>(&'s self, name: &'s str) -> (HashSet<&'s str>, bool) {
        let mut found = HashSet::new();
        let mut open = false;
        let mut pending = vec![name];
        while let Some(at) = pending.pop() {
            open |= self.cut.contains(at);
            match self.supers.get(at) {
                Some(supers) => {
                    pending.extend(supers.iter().map(Box::as_ref).filter(|&s| found.insert(s)));
                }
                None => open |= at != "Object",
            }
        }
        (found, open)
    }

    /// Whether a value declared as `declared` may run a member of `parent`.
    fn may_be(&self, parent: &str, declared: &str) -> bool {
        let (above, open) = self.lineage(parent);
        parent == declared
            || above.contains(declared)
            || self.lineage(declared).0.contains(parent)
            // An unseen ancestor of `parent` may descend from it.
            || open && !self.declares(declared) && !JAVA_FINAL.contains(&declared)
    }

    /// Whether a line is inside `parent` or a type related to it, where a call
    /// by name alone can run `parent`'s method.
    pub(super) fn inside(&self, file: &FileSnapshot, line: usize, parent: &str) -> bool {
        file.symbols
            .iter()
            .filter(|s| is_type(s))
            .filter(|s| {
                let (start, end) = line_span(s);
                (start..=end).contains(&line)
            })
            .any(|s| {
                s.name == parent
                    || self.lineage(&s.name).0.contains(parent)
                    || self.lineage(parent).0.contains(s.name.as_str())
            })
    }
}

/// The names after `extends` and `implements` in a type's signature.
fn supertypes(signature: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut depth = 0usize;
    let mut listed = false;
    let mut start = None;
    let end = signature.len();
    for (at, c) in signature.char_indices().chain([(end, ' ')]) {
        let word = c.is_alphanumeric() || c == '_' || c == '.' || c == '$';
        if let Some(from) = start.filter(|_| !word) {
            let text: &str = &signature[from..at];
            start = None;
            match text {
                "extends" | "implements" if depth == 0 => listed = true,
                "permits" => listed = false,
                _ if listed && depth == 0 => {
                    found.push(text.rsplit('.').next().unwrap_or(text));
                }
                _ => {}
            }
        }
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth = depth.saturating_sub(1),
            '{' => break,
            _ => {}
        }
        if word && start.is_none() {
            start = Some(at);
        }
    }
    found
}

/// Whose member an occurrence is, for a `Type.name` query. Ordered by how much
/// it says for listing the occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Receiver {
    /// Certainly another type's.
    Other,
    Unknown,
    /// The type asked for.
    Target,
}

/// What a `Type.name` query is about.
pub(super) struct Member<'a> {
    parent: &'a str,
    /// The types declaring a member of the name, and whether each is concrete:
    /// not an interface, trait, or protocol.
    owners: HashMap<&'a str, bool>,
    /// Whether `parent` names a type, rather than a package or module.
    pub parent_is_type: bool,
}

impl<'a> Member<'a> {
    pub(super) fn collect(files: &'a [Arc<FileSnapshot>], parent: &'a str, name: &str) -> Self {
        let mut owners = HashMap::new();
        let mut parent_is_type = false;
        let mut abstract_types = HashSet::new();
        // Owners in JavaScript that may only be a variable, as in
        // `res.send = function () {}`, and the names of the types.
        let (mut objects, mut types) = (HashSet::new(), HashSet::new());
        for (file, symbol) in files
            .iter()
            .flat_map(|f| f.symbols.iter().map(move |s| (f, s)))
        {
            if symbol.name == name && !symbol.parent.is_empty() {
                owners.insert(symbol.parent.as_str(), true);
                if matches!(file.language.as_str(), "js" | "ts") {
                    objects.insert(symbol.parent.as_str());
                }
            }
            if is_type(symbol) {
                types.insert(symbol.name.as_str());
            }
            if matches!(symbol.kind.as_str(), "interface" | "trait" | "protocol") {
                abstract_types.insert(symbol.name.as_str());
            }
            parent_is_type |= symbol.name == parent && is_type(symbol);
        }
        for (owner, concrete) in &mut owners {
            // A variable of the same name elsewhere may hold anything.
            let object = objects.contains(owner) && !types.contains(owner);
            *concrete = !abstract_types.contains(owner) && !object;
        }
        parent_is_type |= owners.contains_key(parent);
        Member {
            parent,
            owners,
            parent_is_type,
        }
    }

    /// The type asked for.
    pub(super) fn parent(&self) -> &str {
        self.parent
    }

    /// Whether any type declares a member of the name. Without one there is no
    /// receiver to tell apart.
    pub(super) fn is_member(&self) -> bool {
        !self.owners.is_empty()
    }

    /// Classifies the occurrence at byte `column` of `lines[index]`; `lines`
    /// are the file's, with comments and literals blanked.
    pub(super) fn classify(
        &self,
        file: &FileSnapshot,
        context: &FileContext,
        lines: &[&str],
        index: usize,
        column: usize,
    ) -> Receiver {
        let before = code_before(lines, index, column);
        let before = before.as_ref();
        let language = file.language.as_str();
        let receiver = ["?.", "->", "::", "."]
            .iter()
            .find_map(|separator| before.strip_suffix(separator));
        let Some(receiver) = receiver else {
            // `name()` inside a class means `this.name()` in some languages.
            let implicit = matches!(language, "java" | "cs" | "cpp" | "kt" | "swift" | "rb");
            return if implicit && enclosing_type(file, index + 1) == Some(self.parent) {
                Receiver::Target
            } else {
                Receiver::Unknown
            };
        };
        let receiver = receiver.trim_end().trim_end_matches(['?', '!']).trim_end();
        if language == "rs" && before.ends_with("::") && self.is_other_path(receiver) {
            return Receiver::Other;
        }
        match receiver.as_bytes().last() {
            Some(b')') => self.after_parentheses(language, context, receiver),
            Some(b'}') => literal_type(receiver)
                .filter(|t| self.knows(t))
                .map_or(Receiver::Unknown, |t| {
                    self.judge(language, context, t, true)
                }),
            Some(&byte) if is_word(byte) => {
                self.after_name(file, context, lines, index, column, receiver)
            }
            _ => Receiver::Unknown,
        }
    }

    /// Whether a Rust `path::name` is another type's item or a module's
    /// function: not the type asked for, not one of its traits' implementors,
    /// and not a generic parameter.
    fn is_other_path(&self, receiver: &str) -> bool {
        let last = trailing_word(receiver);
        last.len() > 1
            && last != "Self"
            && !self.knows(last)
            // A trait's methods are called on whatever implements it.
            && self.owners.get(self.parent) != Some(&false)
    }

    fn knows(&self, name: &str) -> bool {
        name == self.parent || self.owners.contains_key(name)
    }

    /// The verdict on a receiver of type `found`; `exact` when it cannot be a
    /// subtype or implementation of it.
    fn judge(&self, language: &str, context: &FileContext, found: &str, exact: bool) -> Receiver {
        // Java's types say which they can stand for.
        let unrelated = || {
            language == "java"
                && context
                    .visibility
                    .types
                    .is_some_and(|t| !t.may_be(self.parent, found))
        };
        if found == self.parent {
            Receiver::Target
        } else if exact && self.owners.get(found) == Some(&true) || unrelated() {
            Receiver::Other
        } else {
            Receiver::Unknown
        }
    }

    /// `(&T{}).name`, `new T().name`, `T().name`, or `T::new().name`.
    fn after_parentheses(&self, language: &str, context: &FileContext, receiver: &str) -> Receiver {
        let Some(open) = opening(receiver, b'(', b')') else {
            return Receiver::Unknown;
        };
        let head = receiver[..open].trim_end();
        let callee = trailing_word(head);
        let found = if callee.is_empty() {
            constructed_type(&receiver[open + 1..receiver.len() - 1])
        } else {
            let rest = &head[..head.len() - callee.len()];
            if follows_new(rest) || constructs_by_call(language) && self.knows(callee) {
                Some(callee)
            } else if language == "rs" && matches!(callee, "new" | "default") {
                rest.strip_suffix("::").map(trailing_word)
            } else {
                None
            }
        };
        found.map_or(Receiver::Unknown, |t| {
            self.judge(language, context, t, true)
        })
    }

    /// `this.name`, `Type.name`, or `variable.name`.
    fn after_name(
        &self,
        file: &FileSnapshot,
        context: &FileContext,
        lines: &[&str],
        index: usize,
        column: usize,
        receiver: &str,
    ) -> Receiver {
        let language = file.language.as_str();
        let word = trailing_word(receiver);
        let prior = receiver[..receiver.len() - word.len()].trim_end();
        if matches!(word, "self" | "this" | "Self" | "static") {
            // A subclass may override the method, so no other type is certain.
            return if enclosing_type(file, index + 1) == Some(self.parent) {
                Receiver::Target
            } else {
                Receiver::Unknown
            };
        }
        // A `$name` is a variable, even when a type is named like it.
        if !prior.ends_with('$') {
            if word == self.parent {
                return Receiver::Target;
            }
            // A static call, or an embedded field named after its type.
            if self.owners.contains_key(word) {
                return self.judge(language, context, word, true);
            }
        }
        if self.is_elsewhere(language, context, receiver, word) {
            return Receiver::Other;
        }
        // `this.field` in Java.
        let field = language == "java" && prior.ends_with("this.");
        // A field of something else.
        if !field && (prior.ends_with(['.', ':']) || prior.ends_with("->")) {
            return Receiver::Unknown;
        }
        match self.binding(file, context, lines, index, column, word, field) {
            Some((found, exact)) => self.judge(language, context, found, exact),
            None => Receiver::Unknown,
        }
    }

    /// Whether the receiver is something outside the project: another package,
    /// an external module, or a platform class.
    fn is_elsewhere(
        &self,
        language: &str,
        context: &FileContext,
        receiver: &str,
        word: &str,
    ) -> bool {
        let root = chain_root(receiver);
        if root.is_empty() || root == self.parent || self.knows(root) {
            return false;
        }
        let imports = context.imports();
        match language {
            // A package's functions are not methods.
            "go" => {
                root == word && receiver.len() == word.len() && imports.names.contains_key(root)
            }
            "py" => imports.external(root),
            "js" | "ts" => {
                imports.external(root)
                    || JS_GLOBALS.contains(&root) && !imports.names.contains_key(root)
            }
            "java" => {
                root == word
                    && word.starts_with(char::is_uppercase)
                    && !context.visibility.types.is_some_and(|t| t.declares(word))
                    && (imports.external(word) || JAVA_LANG.contains(&word))
            }
            _ => false,
        }
    }

    /// The one type every declaration and assignment of `variable` above the
    /// occurrence gives it, and whether that type is exact. In Java a variable
    /// the function does not declare, or `this.variable`, is a field of the
    /// class.
    #[allow(clippy::too_many_arguments)]
    fn binding<'l>(
        &self,
        file: &FileSnapshot,
        context: &FileContext,
        lines: &[&'l str],
        index: usize,
        column: usize,
        variable: &str,
        field: bool,
    ) -> Option<(&'l str, bool)> {
        // The outermost function, so that a closure sees what it captures.
        let function_start = file
            .symbols
            .iter()
            .filter(|s| is_function(s))
            .map(line_span)
            .filter(|(start, end)| (*start..=*end).contains(&(index + 1)))
            .map(|(start, _)| start - 1)
            .min();
        let first = function_start
            .unwrap_or(0)
            .max(index.saturating_sub(MAX_LOOKBACK_LINES));
        // Go and Rust structs have no subtypes, so a declared type is exact.
        let sealed = matches!(file.language.as_str(), "go" | "rs");
        let mut found: Option<(&'l str, bool)> = None;
        // Whether a line leaves the variable's type unknown.
        let read = |found: &mut Option<(&'l str, bool)>, line: &'l str| {
            let mut from = 0;
            while let Some(position) = line.get(from..).and_then(|l| find_identifier(l, variable)) {
                let start = from + position;
                from = start + variable.len();
                let (before, after) = (&line[..start], &line[from..]);
                match self.bound_by(&file.language, context, before, after) {
                    Binding::None => {}
                    Binding::Untyped => return false,
                    Binding::Typed(name, exact) => {
                        let exact = exact || sealed && self.owners.get(name) == Some(&true);
                        if found.is_some_and(|(other, _)| other != name) {
                            return false;
                        }
                        let exact = exact && found.is_none_or(|(_, before)| before);
                        *found = Some((name, exact));
                    }
                }
            }
            true
        };
        if !field {
            for (at, &line) in lines.iter().enumerate().take(index + 1).skip(first) {
                let line = if at == index { &line[..column] } else { line };
                if !read(&mut found, line) {
                    return None;
                }
            }
            if found.is_some() || file.language != "java" {
                return found;
            }
        }
        let class = file
            .symbols
            .iter()
            .filter(|s| is_type(s))
            .map(line_span)
            .filter(|(start, end)| (*start..=*end).contains(&(index + 1)))
            .min_by_key(|(start, end)| end - start);
        let fields = class.map(|(start, end)| context.field_lines(start, end));
        for &at in fields.iter().flat_map(|found| found.iter()) {
            if !lines.get(at).is_none_or(|line| read(&mut found, line)) {
                return None;
            }
        }
        found
    }

    /// What one occurrence of a variable says about its type.
    fn bound_by<'l>(
        &self,
        language: &str,
        context: &FileContext,
        before: &'l str,
        after: &'l str,
    ) -> Binding<'l> {
        // A member of something else that happens to share the name.
        if before.ends_with('.') || before.ends_with("->") || before.ends_with("::") {
            return Binding::None;
        }
        let before = before.trim_end();
        let after = after.trim_start();
        let previous = trailing_word(before);
        if matches!(previous, "for" | "as") || before.ends_with('|') {
            return Binding::Untyped;
        }
        // A closure parameter.
        let arrow = matches!(language, "java" | "kt") && after.starts_with("->");
        if arrow || after.starts_with("=>") || after.starts_with(')') && after.contains("=>") {
            return Binding::Untyped;
        }
        let in_list = before.ends_with(['(', ',']);
        if language == "go" && (in_list || previous == "var") {
            let declared = after.trim_start_matches('*');
            let path = leading_path(declared);
            if !path.is_empty() && !after.starts_with('.') {
                return self.typed(language, context, last_segment(path), false);
            }
        }
        if let Some(annotation) = after
            .strip_prefix(':')
            .filter(|rest| !rest.starts_with([':', '=']))
        {
            let mut declared = annotation.trim_start().trim_start_matches(['&', '*']);
            declared = declared.strip_prefix("mut ").unwrap_or(declared);
            let path = leading_path(declared);
            if declared[path.len()..].trim_start().starts_with('|') {
                return Binding::Untyped;
            }
            return self.typed(language, context, last_segment(path), false);
        }
        // `Type name`, `Type *name`, `Type& name`.
        let declarator = matches!(language, "java" | "cs" | "c" | "cpp")
            && (after.is_empty() || after.starts_with(['=', ';', ',', ')', ':', '{']))
            && !after.starts_with("==");
        let declared = if declarator {
            let mut stripped = before.trim_end_matches(['*', '&', ' ']);
            // Java's `List<T> name` declares a `List`.
            if language == "java" && stripped.ends_with('>') && !stripped.ends_with("->") {
                stripped = opening(stripped, b'<', b'>').map_or(stripped, |at| &stripped[..at]);
            }
            if stripped.ends_with(['>', ']']) {
                return Binding::Untyped;
            }
            let word = trailing_word(stripped);
            let keyword = matches!(
                word,
                "" | "return" | "throw" | "case" | "await" | "yield" | "new" | "delete"
            );
            (!keyword).then_some(word)
        } else {
            None
        };
        let value = after.strip_prefix(":=").or_else(|| {
            after
                .strip_prefix('=')
                .filter(|v| !v.starts_with(['=', '>']))
        });
        if let Some(value) = value {
            let value = value.trim_start();
            // A declared Java type says more than the value given.
            if let Some(found) = self
                .value_type(language, value)
                .filter(|_| declared.is_none())
            {
                return self.typed(language, context, found, true);
            }
        }
        if let Some(declared) = declared {
            return self.typed(language, context, declared, false);
        }
        // Assigned something whose type the text does not show, unpacked, or
        // declared as a parameter without a type.
        let unpacked = after.starts_with([',', '}', ']'])
            && (after.contains(":=") || after.contains(" = ") || after.contains(" in "));
        let parameter = in_list
            && after.starts_with([',', ')', '='])
            && ["def ", "function", "func ", "fn "]
                .iter()
                .any(|keyword| before.contains(keyword));
        if value.is_some() || unpacked || parameter {
            Binding::Untyped
        } else {
            Binding::None
        }
    }

    /// A type the project knows; any other is as good as none, except in Java,
    /// where it says what the value cannot be.
    fn typed<'l>(
        &self,
        language: &str,
        context: &FileContext,
        name: &'l str,
        exact: bool,
    ) -> Binding<'l> {
        let java = language == "java"
            && (context.visibility.types.is_some_and(|t| t.declares(name))
                || context.imports().external(name)
                || JAVA_LANG.contains(&name));
        if self.knows(name) || java {
            Binding::Typed(name, exact)
        } else {
            Binding::Untyped
        }
    }

    /// The type of the value starting `text`, when it names it.
    fn value_type<'l>(&self, language: &str, text: &'l str) -> Option<&'l str> {
        let text = text.trim_start_matches('&').trim_start();
        if let Some(rest) = text.strip_prefix("new ") {
            let path = leading_path(rest.trim_start());
            return Some(last_segment(path)).filter(|t| !t.is_empty());
        }
        let path = leading_path(text);
        let rest = text[path.len()..].trim_start();
        if rest.starts_with('{') && matches!(language, "go" | "rs") {
            return Some(last_segment(path));
        }
        if !rest.starts_with('(') {
            return None;
        }
        if language == "rs" {
            let (owner, function) = path.rsplit_once("::")?;
            return matches!(function, "new" | "default").then(|| last_segment(owner));
        }
        let name = last_segment(path);
        (constructs_by_call(language) && self.knows(name)).then_some(name)
    }
}

enum Binding<'l> {
    /// The occurrence only uses the variable.
    None,
    /// It gives it a value or declaration of unknown type.
    Untyped,
    Typed(&'l str, bool),
}

/// Languages where `T()` builds a `T`.
fn constructs_by_call(language: &str) -> bool {
    matches!(language, "py" | "kt" | "swift")
}

/// The type built by `&T{}`, `T{}`, or `new T()`, or named by Go's `(*T)`.
fn constructed_type(text: &str) -> Option<&str> {
    let text = text.trim();
    let text = text.strip_prefix('&').unwrap_or(text).trim_start();
    if let Some(rest) = text.strip_prefix("new ") {
        let path = leading_path(rest.trim_start());
        return Some(last_segment(path)).filter(|t| !t.is_empty());
    }
    if let Some(rest) = text.strip_prefix('*') {
        let path = leading_path(rest);
        return (path.len() == rest.len()).then(|| last_segment(path));
    }
    text.ends_with('}').then(|| literal_type(text)).flatten()
}

/// The `T` of a composite literal `T{…}` that ends `text`.
fn literal_type(text: &str) -> Option<&str> {
    let open = opening(text, b'{', b'}')?;
    let mut head = text[..open].trim_end();
    if head.ends_with(']') {
        head = &head[..opening(head, b'[', b']')?];
    }
    Some(trailing_word(head)).filter(|t| !t.is_empty())
}

/// Where the bracket closing `text` opens.
fn opening(text: &str, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (at, byte) in text.bytes().enumerate().rev() {
        if byte == close {
            depth += 1;
        } else if byte == open {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(at);
            }
        }
    }
    None
}

/// Whether `new`, perhaps with a package path after it, ends `text`.
fn follows_new(text: &str) -> bool {
    let text = text.trim_end_matches(|c: char| !c.is_ascii() || is_path_char(c as u8));
    trailing_word(text.trim_end()) == "new"
}

/// A byte of a name. Every non-ASCII byte counts, so words are never cut inside
/// a character.
fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

fn is_path_char(byte: u8) -> bool {
    is_word(byte) || matches!(byte, b'.' | b':' | b'\\')
}

fn trailing_word(text: &str) -> &str {
    let start = text
        .bytes()
        .rposition(|b| !is_word(b))
        .map_or(0, |at| at + 1);
    &text[start..]
}

/// The `a.b::c` path that starts `text`.
fn leading_path(text: &str) -> &str {
    let end = text
        .bytes()
        .position(|b| !(is_word(b) || b == b'.' || b == b':'))
        .unwrap_or(text.len());
    text[..end].trim_end_matches(['.', ':'])
}

fn last_segment(path: &str) -> &str {
    path.rsplit(['.', ':']).next().unwrap_or(path)
}

fn is_type(symbol: &Symbol) -> bool {
    matches!(
        symbol.kind.as_str(),
        "class"
            | "struct"
            | "interface"
            | "type"
            | "enum"
            | "trait"
            | "record"
            | "protocol"
            | "object"
            | "actor"
    )
}

fn is_function(symbol: &Symbol) -> bool {
    matches!(
        symbol.kind.as_str(),
        "function" | "method" | "async_function" | "async_method" | "export"
    )
}

/// The type whose member holds a 1-based line.
fn enclosing_type(file: &FileSnapshot, line: usize) -> Option<&str> {
    file.tightest(Around::Member, line, |s| !s.parent.is_empty())
        .map(|s| s.parent.as_str())
}
