//! Receiver type inference across files, from the facts each parse recorded.
//!
//! Every conclusion that rules a use out has to follow from the code: a value
//! whose type cannot be established stays [`Value::Unknown`], and its uses are
//! listed as matched by name only.

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use super::modules::{self, CrateRoot, Target};
use super::receiver::Receiver;
use super::stdlib::{self, GoMember};
use crate::model::{FileSnapshot, TypeDecl, TypeExpr, TypeFacts};
use crate::parser::is_test_path;
use crate::util::{base, dir};

/// How far an expression is followed across files.
const MAX_DEPTH: u8 = 16;
/// The types of one lineage looked at.
const MAX_LINEAGE: usize = 64;
/// The descendants of the types of one name looked at.
const MAX_DESCENDANTS: usize = 2000;

/// Languages that can name each other's types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Family {
    Java,
    Go,
    Rust,
    Script,
    Python,
}

impl Family {
    pub(super) fn of(language: &str) -> Option<Family> {
        Some(match language {
            "java" => Family::Java,
            "go" => Family::Go,
            "rs" => Family::Rust,
            "js" | "ts" => Family::Script,
            "py" => Family::Python,
            _ => return None,
        })
    }
}

/// Names a language provides without an import.
fn is_builtin(family: Family, name: &str) -> bool {
    let list: &[&str] = match family {
        Family::Java => &[
            "Boolean",
            "Byte",
            "Character",
            "Class",
            "Double",
            "Enum",
            "Exception",
            "Float",
            "IllegalArgumentException",
            "IllegalStateException",
            "Integer",
            "Iterable",
            "Long",
            "Math",
            "Number",
            "Object",
            "Runnable",
            "RuntimeException",
            "Short",
            "String",
            "StringBuffer",
            "StringBuilder",
            "System",
            "Thread",
            "Throwable",
            "Void",
        ],
        Family::Go => &[
            "any", "append", "bool", "byte", "cap", "close", "complex", "copy", "delete", "error",
            "float32", "float64", "imag", "int", "int16", "int32", "int64", "int8", "len", "make",
            "max", "min", "new", "panic", "print", "println", "real", "recover", "rune", "string",
            "uint", "uint16", "uint32", "uint64", "uint8", "uintptr",
        ],
        Family::Rust => &[
            "Box", "Default", "Err", "HashMap", "HashSet", "None", "Ok", "Option", "Result",
            "Some", "String", "Vec", "bool", "char", "f32", "f64", "i128", "i16", "i32", "i64",
            "i8", "isize", "str", "u128", "u16", "u32", "u64", "u8", "usize",
        ],
        Family::Script => &[
            "AbortController",
            "AbortSignal",
            "Array",
            "ArrayBuffer",
            "Blob",
            "Boolean",
            "Buffer",
            "Crypto",
            "CustomEvent",
            "Date",
            "Error",
            "Event",
            "EventTarget",
            "File",
            "FormData",
            "Function",
            "Headers",
            "Intl",
            "JSON",
            "Map",
            "Math",
            "Number",
            "Object",
            "Promise",
            "ReadableStream",
            "Reflect",
            "RegExp",
            "Request",
            "Response",
            "Set",
            "String",
            "Symbol",
            "TextDecoder",
            "TextEncoder",
            "TransformStream",
            "TypeError",
            "URL",
            "URLSearchParams",
            "Uint8Array",
            "WeakMap",
            "WeakSet",
            "WebSocket",
            "WritableStream",
            "clearInterval",
            "clearTimeout",
            "console",
            "crypto",
            "document",
            "fetch",
            "globalThis",
            "navigator",
            "performance",
            "process",
            "setInterval",
            "setTimeout",
            "window",
        ],
        Family::Python => &[
            "BaseException",
            "Exception",
            "abs",
            "all",
            "any",
            "bool",
            "bytes",
            "callable",
            "chr",
            "dict",
            "dir",
            "enumerate",
            "filter",
            "float",
            "format",
            "frozenset",
            "getattr",
            "hasattr",
            "hash",
            "id",
            "input",
            "int",
            "isinstance",
            "issubclass",
            "iter",
            "len",
            "list",
            "map",
            "max",
            "min",
            "next",
            "object",
            "open",
            "ord",
            "print",
            "property",
            "range",
            "repr",
            "reversed",
            "set",
            "setattr",
            "sorted",
            "str",
            "sum",
            "super",
            "tuple",
            "type",
            "vars",
            "zip",
        ],
    };
    list.contains(&name)
}

/// A type, or an object with members assigned to it: the file declaring it and
/// its name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct TypeId {
    pub file: usize,
    pub name: Arc<str>,
}

/// What an expression gives.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Unknown,
    /// A value of the type, of exactly it when `true`.
    Instance(TypeId, bool),
    /// The type itself.
    Class(TypeId),
    /// A module or package of the project.
    Module(Arc<Vec<usize>>),
    /// A function and, in its file, the expression of what it returns.
    Function(usize, u32),
    Method(TypeId, Arc<str>),
    /// A module outside the project, or something in one.
    Outside,
    /// A value of a library type, of exactly it when `true`.
    External(Arc<str>, bool),
    /// A standard library package or module of Go or Python, by its path.
    StdPackage(Family, Arc<str>),
    /// A listed type of Go's standard library itself.
    GoType(&'static str),
    /// A value of it.
    Go(&'static str),
    /// A function of Go's standard library that gives one.
    GoFunc(&'static str),
    /// A listed class of Python's standard library itself.
    PyClass(Arc<str>),
    /// A collection or wrapper of the library, and its element.
    Container(Arc<str>, Box<Value>),
    /// A library method giving the value, such as `unwrap`.
    Yields(Box<Value>),
}

/// Where a name in a module is defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Defined(usize),
    Outside,
    Unknown,
}

/// The members named `name` along a type's lineage.
#[derive(Default)]
pub(super) struct Found {
    /// The nearest types declaring it, with the file and value of each
    /// declaration.
    pub declarers: Vec<(TypeId, usize, u32)>,
    /// Some ancestor is not of the project.
    pub external: bool,
    /// Some ancestor could not be told.
    pub unknown: bool,
}

/// Files by a name, ascending.
type ByName = HashMap<Box<str>, Vec<u32>>;

/// Where to look for things by name, built once per index generation from the
/// symbols. What a file says is unpacked from its facts only when a search
/// reads it.
#[derive(Default)]
pub(crate) struct TypeIndex {
    /// Files declaring any symbol of the exact name (across all languages).
    symbols: ByName,
    /// Files declaring a type of the name.
    types: ByName,
    /// Files declaring a member of an owner of the name.
    owners: ByName,
    /// Files with a type whose declaration mentions the name, such as after
    /// `extends`.
    mentions: ByName,
    /// Files with a type whose declaration was cut short, or with a Rust
    /// `impl` for every type.
    cut: Vec<u32>,
    blanket: Vec<u32>,
    directories: HashMap<(Family, String), Vec<usize>>,
    /// Each file's directory, "" for the root.
    parents: Vec<String>,
    /// Each file's Go or Java package clause.
    clauses: Vec<Box<str>>,
    /// Java's packages, and `package.Type` for each of their types.
    packages: HashMap<String, Vec<usize>>,
    modules: HashSet<(Family, String)>,
    /// Every directory and file stem (for Python module visibility checks).
    module_stems: HashSet<Box<str>>,
    /// Java type hierarchy, collected once per generation.
    java_hierarchy: Arc<super::receiver::Hierarchy>,
    /// The source directory of each Rust library.
    crates: Vec<String>,
    paths: HashMap<String, usize>,
}

impl TypeIndex {
    /// Sequential: it is built under a lock, where work handed to the thread
    /// pool could come back for that lock.
    pub(super) fn build(files: &[Arc<FileSnapshot>]) -> TypeIndex {
        let mut index = TypeIndex::default();
        let mut has_java = false;
        for (at, file) in files.iter().enumerate() {
            has_java |= file.language == "java";
            index.clauses.push(package_clause(file));
            index.add(at, file, has_blanket_impl(file));
        }
        if has_java {
            index.java_hierarchy = Arc::new(super::receiver::Hierarchy::collect(files));
        }
        index
    }

    /// The file positions declaring any symbol named `name`, ascending.
    pub(super) fn files_declaring(&self, name: &str) -> &[u32] {
        files_of(&self.symbols, name)
    }

    /// Every directory and file stem across indexed files.
    pub(super) fn module_stems(&self) -> &HashSet<Box<str>> {
        &self.module_stems
    }

    /// Cached Java class/interface hierarchy for this snapshot generation.
    pub(super) fn java_hierarchy(&self) -> &Arc<super::receiver::Hierarchy> {
        &self.java_hierarchy
    }

    fn add(&mut self, at: usize, file: &FileSnapshot, blanket: bool) {
        self.paths.insert(file.path.clone(), at);
        let number = u32::try_from(at).unwrap_or(u32::MAX);
        for part in file.path.split('/') {
            let stem = part.split_once('.').map_or(part, |(stem, _)| stem);
            if !self.module_stems.contains(stem) {
                self.module_stems.insert(Box::from(stem));
            }
        }
        for symbol in &file.symbols {
            if !symbol.name.is_empty() {
                add(&mut self.symbols, &symbol.name, number);
            }
        }
        let directory = dir(&file.path);
        let directory = if directory == "." {
            String::new()
        } else {
            directory
        };
        self.parents.push(directory.clone());
        let Some(family) = Family::of(&file.language) else {
            return;
        };
        for part in file.path.split('/') {
            // `vitest.config.ts` is no module `vitest`.
            let stem = match family {
                Family::Script => part
                    .rsplit_once('.')
                    .map_or(part, |(stem, _)| stem.strip_suffix(".d").unwrap_or(stem)),
                _ => part.split_once('.').map_or(part, |(stem, _)| stem),
            };
            if !self.modules.contains(&(family, stem.to_string())) {
                self.modules.insert((family, stem.to_string()));
            }
        }
        if family == Family::Rust && base(&file.path) == "lib.rs" {
            self.crates.push(directory.clone());
        }
        self.directories
            .entry((family, directory))
            .or_default()
            .push(at);
        if blanket {
            self.blanket.push(number);
        }
        let package = (family == Family::Java).then(|| self.clauses[at].clone());
        if let Some(package) = &package {
            self.packages
                .entry(package.to_string())
                .or_default()
                .push(at);
        }
        let mut cut = false;
        for symbol in &file.symbols {
            if !symbol.parent.is_empty() {
                add(&mut self.owners, &symbol.parent, number);
            }
            if !is_type_kind(&symbol.kind) {
                continue;
            }
            add(&mut self.types, &symbol.name, number);
            if let Some(package) = &package {
                let name = format!("{package}.{}", symbol.name);
                self.packages.entry(name).or_default().push(at);
            }
            cut |= symbol.signature.ends_with('…');
            let words = symbol
                .signature
                .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'));
            for word in words.filter(|w| !w.is_empty() && *w != symbol.name) {
                add(&mut self.mentions, word, number);
            }
        }
        if cut {
            self.cut.push(number);
        }
        match family {
            Family::Rust => {
                for line in file.content.lines() {
                    let trimmed = line.trim_start();
                    let Some(rest) = trimmed
                        .strip_prefix("impl")
                        .or_else(|| trimmed.strip_prefix("unsafe impl"))
                    else {
                        continue;
                    };
                    if !rest.starts_with([' ', '\t', '<']) {
                        continue;
                    }
                    let header = rest.split('{').next().unwrap_or(rest);
                    let Some((before_for, _)) = header.split_once(" for ") else {
                        continue;
                    };
                    // Skip leading `impl<...>` generic parameters.
                    let after_gen = skip_leading_angles(before_for.trim_start());
                    let trait_part = after_gen
                        .trim()
                        .trim_start_matches('!')
                        .split('<')
                        .next()
                        .unwrap_or_default()
                        .trim();
                    let trait_name = trait_part.rsplit("::").next().unwrap_or(trait_part).trim();
                    if !trait_name.is_empty()
                        && trait_name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        add(&mut self.mentions, trait_name, number);
                    }
                }
            }
            Family::Go => {
                let lines: Vec<&str> = file.content.lines().collect();
                for symbol in file
                    .symbols
                    .iter()
                    .filter(|s| matches!(s.kind.as_str(), "struct" | "interface"))
                {
                    let start = symbol.location.line;
                    let end = symbol.location.end_line.min(lines.len());
                    for raw in lines.get(start..end).into_iter().flatten() {
                        let line = raw
                            .split("//")
                            .next()
                            .unwrap_or_default()
                            .split('`')
                            .next()
                            .unwrap_or_default()
                            .trim();
                        if line.is_empty()
                            || line == "}"
                            || line.contains(['(', ')', '{', '}', ';'])
                        {
                            continue;
                        }
                        // An embedded type has a single token (possibly `*pkg.Type[T]`).
                        let mut parts = line.split_whitespace();
                        let Some(first) = parts.next() else {
                            continue;
                        };
                        if parts.next().is_some() {
                            continue;
                        }
                        let clean = first
                            .trim_start_matches('*')
                            .split('[')
                            .next()
                            .unwrap_or_default();
                        let name = clean.rsplit('.').next().unwrap_or(clean);
                        if !name.is_empty()
                            && name != symbol.name
                            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        {
                            add(&mut self.mentions, name, number);
                        }
                    }
                }
            }
            Family::Java if file.content.contains("new ") && file.content.contains('{') => {
                let bytes = file.content.as_bytes();
                for (at, _) in file.content.match_indices("new ") {
                    if at > 0
                        && (bytes[at - 1].is_ascii_alphanumeric()
                            || bytes[at - 1] == b'_'
                            || bytes[at - 1] == b'$')
                    {
                        continue;
                    }
                    let rest = file.content[at + 4..].trim_start();
                    // Read possibly qualified type name `pkg.Outer.Type`.
                    let name_end = rest
                        .bytes()
                        .position(|b| {
                            !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'.'))
                        })
                        .unwrap_or(rest.len());
                    let raw_type = &rest[..name_end];
                    let simple = raw_type.rsplit('.').next().unwrap_or(raw_type);
                    if simple.is_empty() || !simple.starts_with(char::is_uppercase) {
                        continue;
                    }
                    let after_name = rest[name_end..].trim_start();
                    let after_gen = skip_leading_angles(after_name).trim_start();
                    if !after_gen.starts_with('(') {
                        continue;
                    }
                    // Look for matching `)` followed by `{` within a short span.
                    let window = &after_gen[..after_gen.len().min(256)];
                    let mut depth = 0usize;
                    let mut close = None;
                    for (i, b) in window.bytes().enumerate() {
                        match b {
                            b'(' => depth += 1,
                            b')' => {
                                depth = depth.saturating_sub(1);
                                if depth == 0 {
                                    close = Some(i + 1);
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(after_args) = close.and_then(|c| window.get(c..)) {
                        if after_args.trim_start().starts_with('{') {
                            add(&mut self.mentions, simple, number);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn position(&self, path: &str) -> Option<usize> {
        self.paths.get(path).copied()
    }

    pub(super) fn directory(&self, at: usize) -> &str {
        self.parents.get(at).map_or("", String::as_str)
    }

    pub(super) fn in_directory(&self, family: Family, directory: &str) -> &[usize] {
        self.directories
            .get(&(family, directory.to_string()))
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn in_package(&self, name: &str) -> &[usize] {
        self.packages.get(name).map_or(&[], Vec::as_slice)
    }

    pub(super) fn has_package_prefix(&self, spec: &str) -> bool {
        let mut prefix = spec;
        while let Some((before, _)) = prefix.rsplit_once('.') {
            if self.packages.contains_key(before) {
                return true;
            }
            prefix = before;
        }
        false
    }

    pub(super) fn has_module(&self, family: Family, name: &str) -> bool {
        self.modules.contains(&(family, name.to_string()))
    }

    /// The source directories of the project's Rust libraries.
    pub(super) fn rust_crates(&self) -> impl Iterator<Item = &str> {
        self.crates.iter().map(String::as_str)
    }

    /// Whether `file` declares members of something called `owner`.
    fn has_members(&self, file: usize, owner: &str) -> bool {
        let file = u32::try_from(file).unwrap_or(u32::MAX);
        files_of(&self.owners, owner).binary_search(&file).is_ok()
    }

    /// The files that may declare a type or its members: its own, those with
    /// methods of an owner of its name, and for Rust those with blanket impls.
    fn around(&self, id: &TypeId) -> Vec<usize> {
        let mut found: Vec<usize> = std::iter::once(id.file)
            .chain(files_of(&self.owners, &id.name).iter().map(|&f| f as usize))
            .chain(self.blanket.iter().map(|&f| f as usize))
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }
}

fn add(map: &mut ByName, name: &str, file: u32) {
    match map.get_mut(name) {
        Some(files) => {
            if files.last() != Some(&file) {
                files.push(file);
            }
        }
        None => {
            map.insert(name.into(), vec![file]);
        }
    }
}

fn files_of<'a>(map: &'a ByName, name: &str) -> &'a [u32] {
    map.get(name).map_or(&[], Vec::as_slice)
}

fn is_type_kind(kind: &str) -> bool {
    matches!(
        kind,
        "class" | "struct" | "interface" | "type" | "enum" | "trait" | "record" | "object"
    )
}

/// The `package` clause of a Go or Java file.
fn package_clause(file: &FileSnapshot) -> Box<str> {
    if !matches!(file.language.as_str(), "go" | "java") {
        return Box::default();
    }
    file.content
        .lines()
        .find_map(|line| line.strip_prefix("package "))
        .map(|name| name.trim().trim_end_matches(';').trim_end())
        .unwrap_or_default()
        .into()
}

/// Whether a Rust file implements something for every type.
fn has_blanket_impl(file: &FileSnapshot) -> bool {
    file.language == "rs"
        && file.content.match_indices("impl<").any(|(at, _)| {
            let header = file.content[at + 5..].split('{').next().unwrap_or_default();
            let parameter: String = header
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let target = header.rsplit_once(" for ").map(|(_, t)| t.trim_start());
            !parameter.is_empty()
                && target.is_some_and(|t| {
                    let rest = t.strip_prefix(parameter.as_str());
                    rest.is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
                })
        })
}

/// The last segment of the name a supertype expression mentions.
fn written_name(exprs: &[TypeExpr], id: u32) -> Option<&str> {
    let name = match exprs.get(id as usize)? {
        TypeExpr::Named(name) | TypeExpr::Name(name) | TypeExpr::New(name) => name,
        TypeExpr::Member(_, name) | TypeExpr::Import(_, name) => name,
        _ => return None,
    };
    Some(name.rsplit(['.', ':']).next().unwrap_or(name))
}

/// Skips a leading balanced `<...>` generic parameter/argument list if present.
fn skip_leading_angles(text: &str) -> &str {
    if !text.starts_with('<') {
        return text;
    }
    let mut depth = 0usize;
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'<' => depth += 1,
            b'>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return &text[i + 1..];
                }
            }
            _ => {}
        }
    }
    text
}

/// What a type extends, and whether some of it is outside the project or
/// cannot be told.
pub(super) struct Supers {
    pub types: Vec<TypeId>,
    pub external: bool,
    pub unknown: bool,
}

/// A type's own members by name: the file and value of each declaration.
#[derive(Default)]
pub(super) struct Members {
    declared: HashMap<String, (usize, u32)>,
    /// The methods of names a field has too, which Java keeps apart: the call
    /// is of the method, whichever is declared first.
    called: HashMap<String, (usize, u32)>,
    /// Fields only assigned, which an ancestor may declare.
    assigned: HashMap<String, (usize, u32)>,
    /// Those of the type itself, not of its values.
    statics: HashSet<String>,
}

/// A type and all its ancestors.
pub(super) struct Lineage {
    pub types: HashSet<TypeId>,
    /// Some ancestor is outside the project or cannot be told.
    pub open: bool,
}

/// The names of the members a type and its ancestors declare.
pub(super) struct Shape {
    pub names: HashSet<String>,
    /// Ancestors outside the project may bring more.
    pub open: bool,
}

/// A name as one file means it.
type FileName = (usize, Box<str>);
/// A member name of a type.
type MemberKey = (TypeId, Box<str>);

/// Target-independent type-inference caches reused across all searches of one
/// snapshot generation.
pub(crate) struct TypeCache {
    facts: Vec<OnceLock<Box<TypeFacts>>>,
    supers: RwLock<HashMap<TypeId, Arc<Supers>>>,
    owners: RwLock<HashMap<FileName, Option<TypeId>>>,
    members: RwLock<HashMap<TypeId, Arc<Members>>>,
    lineages: RwLock<HashMap<TypeId, Arc<Lineage>>>,
    shapes: RwLock<HashMap<TypeId, Arc<Shape>>>,
    found: RwLock<HashMap<MemberKey, Arc<Found>>>,
}

impl TypeCache {
    pub(crate) fn new(files: usize) -> TypeCache {
        TypeCache {
            facts: std::iter::repeat_with(OnceLock::new).take(files).collect(),
            supers: RwLock::default(),
            owners: RwLock::default(),
            members: RwLock::default(),
            lineages: RwLock::default(),
            shapes: RwLock::default(),
            found: RwLock::default(),
        }
    }
}

/// What one search has worked out, sharing generation-scoped [`TypeCache`]
/// across searches while keeping per-target receiver verdicts isolated.
pub(super) struct Shared {
    cache: Arc<TypeCache>,
    /// The verdicts on `value.name` for a value of a type.
    pub verdicts: RwLock<HashMap<(TypeId, bool, bool), Receiver>>,
}

impl Shared {
    pub(super) fn new(cache: Arc<TypeCache>) -> Shared {
        Shared {
            cache,
            verdicts: RwLock::default(),
        }
    }
}

impl std::ops::Deref for Shared {
    type Target = TypeCache;

    fn deref(&self) -> &TypeCache {
        &self.cache
    }
}

/// Evaluates expressions for one search; cheap to make for each file.
pub(super) struct Evaluator<'a> {
    pub files: &'a [Arc<FileSnapshot>],
    pub index: &'a TypeIndex,
    pub shared: &'a Shared,
    /// The file being scanned and its facts, which only its scan reads: kept
    /// here so that they are freed with it.
    scanned: Option<(usize, Box<TypeFacts>)>,
    memo: RefCell<HashMap<(usize, u32), Value>>,
    /// Expressions being evaluated, to stop cycles.
    active: RefCell<HashSet<(usize, u32)>>,
    names: RefCell<HashSet<(usize, String)>>,
    /// What modules pass on, and where from.
    passed: RefCell<HashMap<(usize, String), Value>>,
    origins: RefCell<HashMap<(usize, String), Origin>>,
}

impl<'a> Evaluator<'a> {
    pub(super) fn new(
        files: &'a [Arc<FileSnapshot>],
        index: &'a TypeIndex,
        shared: &'a Shared,
    ) -> Self {
        Evaluator {
            files,
            index,
            shared,
            scanned: None,
            memo: RefCell::default(),
            active: RefCell::default(),
            names: RefCell::default(),
            passed: RefCell::default(),
            origins: RefCell::default(),
        }
    }

    /// An evaluator for the scan of one file.
    pub(super) fn scanning(mut self, file: usize) -> Self {
        let known = self.shared.facts[file].get();
        if known.is_none() {
            self.scanned = Some((file, Box::new(self.files[file].facts.unpack())));
        }
        self
    }

    /// The facts of a file, unpacked the first time a search needs them.
    pub(super) fn facts(&self, file: usize) -> &TypeFacts {
        match &self.scanned {
            Some((at, facts)) if *at == file => facts,
            _ => self.shared.facts[file].get_or_init(|| Box::new(self.files[file].facts.unpack())),
        }
    }

    fn family(&self, file: usize) -> Option<Family> {
        Family::of(&self.files[file].language)
    }

    /// What expression `id` of `file` gives.
    pub(super) fn eval(&self, file: usize, id: u32) -> Value {
        self.eval_at(file, id, 0)
    }

    fn eval_at(&self, file: usize, id: u32, depth: u8) -> Value {
        if let Some(value) = self.memo.borrow().get(&(file, id)) {
            return value.clone();
        }
        if depth >= MAX_DEPTH || !self.active.borrow_mut().insert((file, id)) {
            return Value::Unknown;
        }
        let value = self.compute(file, id, depth + 1);
        self.active.borrow_mut().remove(&(file, id));
        self.memo.borrow_mut().insert((file, id), value.clone());
        value
    }

    fn compute(&self, file: usize, id: u32, depth: u8) -> Value {
        let Some(expr) = self.facts(file).exprs.get(id as usize) else {
            return Value::Unknown;
        };
        match expr {
            TypeExpr::Local | TypeExpr::NotAName | TypeExpr::Declaration => Value::Unknown,
            TypeExpr::Named(name) => self.written(file, name, false, depth),
            TypeExpr::New(name) => self.written(file, name, true, depth),
            TypeExpr::Name(name) => self.name(file, name, depth),
            TypeExpr::Import(spec, name) => self.import(file, spec, name, depth),
            TypeExpr::Member(base, name) => {
                // Under multiple inheritance (e.g. Python mixins), check every
                // supertype in order for the first one declaring `name`.
                if let Some(TypeExpr::Super(class)) = self.facts(file).exprs.get(*base as usize) {
                    if let Some(owner) = self.own(file, class) {
                        for parent in &self.supertypes(&owner).types {
                            let val =
                                self.member(&Value::Instance(parent.clone(), true), name, depth);
                            if val != Value::Unknown {
                                return val;
                            }
                        }
                    }
                }
                let base = self.receiver(file, *base, name);
                let base = self.eval_at(file, base, depth);
                self.member(&base, name, depth)
            }
            // Without the method's name, only the innermost class is known.
            TypeExpr::Implicit(class, _) => self
                .own(file, class)
                .map_or(Value::Unknown, |t| Value::Instance(t, false)),
            TypeExpr::Call(function) => {
                let function = self
                    .method_called(file, *function, depth)
                    .unwrap_or_else(|| self.eval_at(file, *function, depth));
                self.call(&function, depth)
            }
            TypeExpr::Item(collection) => {
                let collection = self.eval_at(file, *collection, depth);
                self.item(&collection, depth)
            }
            TypeExpr::Container(kind, element) => {
                let element = self.eval_at(file, *element, depth);
                Value::Container(kind.as_str().into(), Box::new(element))
            }
            TypeExpr::Function(result) => Value::Function(file, *result),
            TypeExpr::Construct(class) => match self.eval_at(file, *class, depth) {
                // A new object of a library's class.
                Value::Outside => Value::External("object".into(), true),
                value => self.call(&value, depth),
            },
            TypeExpr::SelfType(class) => self
                .own(file, class)
                .map_or(Value::Unknown, |t| Value::Instance(t, false)),
            TypeExpr::SelfClass(class) => {
                self.own(file, class).map_or(Value::Unknown, Value::Class)
            }
            TypeExpr::Super(class) => {
                let Some(class) = self.own(file, class) else {
                    return Value::Unknown;
                };
                let supers = self.supertypes(&class);
                let parent = supers.types.iter().find(|s| !self.is_interface(s));
                parent.map_or(Value::Unknown, |p| Value::Instance(p.clone(), true))
            }
            TypeExpr::Builtin(name) => Value::External(name.as_str().into(), true),
            TypeExpr::Field(class, name) => {
                if let Some(class) = self.own(file, class) {
                    let found = self.lookup(&class, name);
                    if let Some(&(_, at, value)) = found.declarers.first() {
                        return self.eval_at(at, value, depth);
                    }
                    if found.external || found.unknown {
                        return Value::Unknown;
                    }
                }
                self.name(file, name, depth)
            }
            TypeExpr::Fixture(name) => self.fixture(file, name, depth),
        }
    }

    /// What a Java `value.name()` calls, where a field has the method's name.
    fn method_called(&self, file: usize, function: u32, depth: u8) -> Option<Value> {
        let Some(TypeExpr::Member(base, name)) = self.facts(file).exprs.get(function as usize)
        else {
            return None;
        };
        if self.family(file) != Some(Family::Java) {
            return None;
        }
        let base = self.receiver(file, *base, name);
        match self.eval_at(file, base, depth) {
            Value::Instance(id, _) | Value::Class(id) => {
                let found = self.lookup(&id, name);
                let (owner, ..) = found.declarers.first()?;
                let shared = self.own_members(owner).called.contains_key(name);
                shared.then(|| Value::Method(owner.clone(), name.as_str().into()))
            }
            _ => None,
        }
    }

    /// The expression a call of `name` on expression `id` is made on: for a
    /// Java call without a receiver, the class that has the method.
    pub(super) fn receiver(&self, file: usize, mut id: u32, name: &str) -> u32 {
        for _ in 0..MAX_DEPTH {
            let Some(TypeExpr::Implicit(class, outer)) = self.facts(file).exprs.get(id as usize)
            else {
                break;
            };
            let Some(class) = self.own(file, class) else {
                break;
            };
            let found = self.lookup(&class, name);
            if !found.declarers.is_empty() || found.external || found.unknown {
                break;
            }
            id = *outer;
        }
        id
    }

    /// The type a class scope of `file` names: one it declares, or for an
    /// `impl` block or assigned members, the type the name means there.
    pub(super) fn own(&self, file: usize, name: &str) -> Option<TypeId> {
        if self.declared(file, name) {
            return Some(TypeId {
                file,
                name: name.into(),
            });
        }
        let key = (file, Box::from(name));
        let known = self.shared.owners.read();
        if let Some(found) = known.unwrap_or_else(PoisonError::into_inner).get(&key) {
            return found.clone();
        }
        let found = match self.name(file, name, 0) {
            Value::Class(id) => Some(id),
            _ => self.index.has_members(file, name).then(|| TypeId {
                file,
                name: name.into(),
            }),
        };
        self.shared
            .owners
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, found.clone());
        found
    }

    fn declared(&self, file: usize, name: &str) -> bool {
        self.declaration(file, name).is_some()
    }

    /// The declaration of `name` in `file`. A file that never says the name is
    /// not unpacked to find out.
    fn declaration(&self, file: usize, name: &str) -> Option<&TypeDecl> {
        // Anonymous classes are named after their position.
        if !name.contains('$') && !self.files[file].content.contains(name) {
            return None;
        }
        self.facts(file)
            .types_named(name)
            .iter()
            .find(|d| !d.extension)
    }

    /// What `name` means at the top of `file`.
    pub(super) fn name(&self, file: usize, name: &str, depth: u8) -> Value {
        let class = |file| {
            Value::Class(TypeId {
                file,
                name: name.into(),
            })
        };
        if self.declared(file, name) {
            return class(file);
        }
        if depth >= MAX_DEPTH || !self.names.borrow_mut().insert((file, name.to_string())) {
            return Value::Unknown;
        }
        let value = self.resolve_name(file, name, depth + 1);
        self.names.borrow_mut().remove(&(file, name.to_string()));
        value
    }

    fn resolve_name(&self, file: usize, name: &str, depth: u8) -> Value {
        let snapshot = &self.files[file];
        let facts = self.facts(file);
        let bound: Vec<u32> = facts.bound(name).iter().map(|&(_, id)| id).collect();
        if !bound.is_empty() {
            let value = self.agreed(file, &bound, depth);
            // An object members are assigned to, such as `const app = {}`.
            if value == Value::Unknown && self.index.has_members(file, name) {
                return Value::Class(TypeId {
                    file,
                    name: name.into(),
                });
            }
            return value;
        }
        let Some(family) = self.family(file) else {
            return Value::Unknown;
        };
        let mut outside_crate = false;
        if family == Family::Rust {
            if matches!(name, "std" | "core" | "alloc") {
                return Value::Outside;
            }
            if let Some(found) = self.submodule(file, name) {
                return Value::Module(Arc::new(vec![found]));
            }
            match modules::rust_crate(self.index, self.files, snapshot, facts, name) {
                CrateRoot::Found(root) => {
                    if let Some(at) = modules::rust_module(self.index, &root) {
                        return Value::Module(Arc::new(vec![at]));
                    }
                }
                CrateRoot::External => outside_crate = true,
                CrateRoot::Unknown => {}
            }
        }
        if let Some(value) = self.package_name(file, name, family, depth) {
            return value;
        }
        for star in &facts.stars {
            if let Target::Files(found) = modules::resolve(self, file, star) {
                let value = self.module_member(&found, name, depth);
                if value != Value::Unknown {
                    return value;
                }
            }
        }
        if self.index.has_members(file, name) {
            return Value::Class(TypeId {
                file,
                name: name.into(),
            });
        }
        if self.unseen_star(file) {
            return Value::Unknown;
        }
        // In Rust a type that nothing brings into scope is the prelude's, and
        // a path that starts with no module of the file names a crate.
        let prelude = family == Family::Rust && name.starts_with(char::is_uppercase);
        if is_builtin(family, name) || prelude {
            Value::External(name.into(), false)
        } else if outside_crate {
            Value::Outside
        } else {
            Value::Unknown
        }
    }

    /// Whether a wildcard import of something that cannot be seen may bring
    /// names into `file`.
    fn unseen_star(&self, file: usize) -> bool {
        self.facts(file).stars.iter().any(|star| {
            // `use Enum::*` brings only variants.
            let variants = self.family(file) == Some(Family::Rust)
                && star
                    .rsplit("::")
                    .next()
                    .is_some_and(|s| s.starts_with(char::is_uppercase));
            !variants && modules::resolve(self, file, star) == Target::Unknown
        })
    }

    /// The value the bindings of a name agree on.
    fn agreed(&self, file: usize, ids: &[u32], depth: u8) -> Value {
        let mut found: Option<Value> = None;
        for &id in ids.iter().take(4) {
            let value = self.eval_at(file, id, depth);
            if value == Value::Unknown || found.as_ref().is_some_and(|f| *f != value) {
                return Value::Unknown;
            }
            found = Some(value);
        }
        found.unwrap_or(Value::Unknown)
    }

    /// A name from another file of the same Go or Java package.
    fn package_name(&self, file: usize, name: &str, family: Family, depth: u8) -> Option<Value> {
        let siblings: Vec<usize> = match family {
            Family::Go => {
                let package = &self.index.clauses[file];
                self.index
                    .in_directory(Family::Go, self.index.directory(file))
                    .iter()
                    .copied()
                    .filter(|&f| f != file && self.index.clauses[f] == *package)
                    .collect()
            }
            Family::Java => {
                let package = &self.index.clauses[file];
                let qualified = format!("{package}.{name}");
                self.index.in_package(&qualified).to_vec()
            }
            _ => return None,
        };
        let declaring: Vec<usize> = siblings
            .iter()
            .copied()
            .filter(|&f| self.declared(f, name))
            .collect();
        if let Some(&first) = declaring.first() {
            // The same package of another source root declares it too.
            let first = self.nearest(file, &declaring).unwrap_or(first);
            return Some(Value::Class(TypeId {
                file: first,
                name: name.into(),
            }));
        }
        if family == Family::Go {
            for &sibling in &siblings {
                // Only a file that says the name is worth unpacking.
                if !self.files[sibling].content.contains(name) {
                    continue;
                }
                let facts = self.facts(sibling);
                let bound: Vec<u32> = facts
                    .bound(name)
                    .iter()
                    .filter(|(_, id)| {
                        !matches!(facts.exprs.get(*id as usize), Some(TypeExpr::Import(..)))
                    })
                    .map(|&(_, id)| id)
                    .collect();
                if !bound.is_empty() {
                    return Some(self.agreed(sibling, &bound, depth));
                }
            }
        }
        None
    }

    /// The candidate sharing the longest path with `file`.
    fn nearest(&self, file: usize, candidates: &[usize]) -> Option<usize> {
        let from = self.files[file].path.as_bytes();
        candidates.iter().copied().max_by_key(|&c| {
            let path = self.files[c].path.as_bytes();
            from.iter().zip(path).take_while(|(a, b)| a == b).count()
        })
    }

    /// The type a written name means: an instance of it.
    fn written(&self, file: usize, name: &str, exact: bool, depth: u8) -> Value {
        let pointer = name.starts_with('*');
        let name = name.trim_start_matches('*');
        let value = match name.rsplit_once('.') {
            Some((head, last)) => {
                let mut parts = head.split('.');
                let mut base = self.name(file, parts.next().unwrap_or_default(), depth);
                for part in parts {
                    base = self.member(&base, part, depth);
                }
                match self.member(&base, last, depth) {
                    // A fully qualified Java name.
                    Value::Unknown if self.family(file) == Some(Family::Java) => {
                        match modules::resolve(self, file, name) {
                            Target::Files(found) => self.module_member(&found, last, depth),
                            Target::External => Value::Outside,
                            Target::Unknown => Value::Unknown,
                        }
                    }
                    other => other,
                }
            }
            None => self.name(file, name, depth),
        };
        match value {
            Value::Class(id) => {
                let sealed = matches!(self.family(file), Some(Family::Go | Family::Rust))
                    && !self.is_interface(&id);
                Value::Instance(id, exact || sealed)
            }
            Value::GoType(kind) => Value::Go(kind),
            Value::PyClass(name) => Value::External(name, exact),
            Value::Outside | Value::External(..) => {
                let last = name.rsplit('.').next().unwrap_or(name);
                Value::External(last.into(), exact || pointer)
            }
            // A type alias of a function type.
            Value::Function(..) => value,
            _ => Value::Unknown,
        }
    }

    fn import(&self, file: usize, spec: &str, name: &str, depth: u8) -> Value {
        match modules::resolve(self, file, spec) {
            found @ (Target::External | Target::Unknown) => {
                // `from namespace import module`, where no `__init__.py` is.
                if self.family(file) == Some(Family::Python) && !name.is_empty() {
                    let separator = if spec.ends_with('.') { "" } else { "." };
                    let joined = format!("{spec}{separator}{name}");
                    if let Target::Files(found) = modules::resolve(self, file, &joined) {
                        return Value::Module(Arc::new(found));
                    }
                }
                if found == Target::External {
                    self.outside(file, spec, name)
                } else {
                    Value::Unknown
                }
            }
            Target::Files(found) => {
                // `require('./x')` and `import x from './x'` of a module that
                // exports a class are that class.
                if matches!(name, "" | "default") && self.family(file) == Some(Family::Script) {
                    if let Some(class) = self.exported_class(&found, depth) {
                        return class;
                    }
                }
                if name.is_empty() {
                    return Value::Module(Arc::new(found));
                }
                let value = self.module_member(&found, name, depth);
                if value != Value::Unknown {
                    return value;
                }
                // Java `import static pkg.Class.member;`: `spec` resolved to the
                // file declaring `Class`, and `name` is a static member of it.
                if self.family(file) == Some(Family::Java) {
                    let class_name = spec.rsplit('.').next().unwrap_or(spec);
                    if let Some(&class_file) = found.iter().find(|&&f| self.declared(f, class_name))
                    {
                        let class = Value::Class(TypeId {
                            file: class_file,
                            name: class_name.into(),
                        });
                        let member = self.member(&class, name, depth + 1);
                        if member != Value::Unknown {
                            return member;
                        }
                    }
                }
                // `from package import module`, `use a::module`.
                let separator = match self.family(file) {
                    Some(Family::Python) => ".",
                    Some(Family::Rust) => "::",
                    _ => return value,
                };
                let joined = if spec.ends_with(separator) {
                    format!("{spec}{name}")
                } else {
                    format!("{spec}{separator}{name}")
                };
                match modules::resolve(self, file, &joined) {
                    Target::Files(found) => Value::Module(Arc::new(found)),
                    _ => Value::Unknown,
                }
            }
        }
    }

    /// The class that is `module.exports` of the one file of a module.
    fn exported_class(&self, files: &[usize], depth: u8) -> Option<Value> {
        let &[file] = files else {
            return None;
        };
        if !self.binds(file, "module.exports") {
            return None;
        }
        let exported = self.name(file, "module.exports", depth + 1);
        matches!(exported, Value::Class(_)).then_some(exported)
    }

    /// What `name`, or with "" the module itself, is in a module from outside
    /// the project.
    fn outside(&self, file: usize, spec: &str, name: &str) -> Value {
        match self.family(file) {
            // Only the standard library's paths do not start with a domain.
            Some(Family::Go) if !spec.split('/').next().is_some_and(|s| s.contains('.')) => {
                Value::StdPackage(Family::Go, spec.into())
            }
            Some(Family::Python) if stdlib::python_module(spec) => {
                if name.is_empty() {
                    Value::StdPackage(Family::Python, spec.into())
                } else if stdlib::python_class(spec, name) {
                    Value::PyClass(name.into())
                } else {
                    Value::Outside
                }
            }
            _ => Value::Outside,
        }
    }

    /// `name` in a module made of `files`.
    pub(super) fn module_member(&self, files: &[usize], name: &str, depth: u8) -> Value {
        if depth >= MAX_DEPTH {
            return Value::Unknown;
        }
        for &file in files {
            if self.declared(file, name) {
                return Value::Class(TypeId {
                    file,
                    name: name.into(),
                });
            }
            if self.binds(file, name) {
                return self.name(file, name, depth + 1);
            }
            let family = self.family(file);
            if family == Some(Family::Rust) || family == Some(Family::Python) {
                if let Some(found) = self.submodule(file, name) {
                    return Value::Module(Arc::new(vec![found]));
                }
            }
        }
        files
            .iter()
            .map(|&file| self.reexported(file, name, depth))
            .find(|value| *value != Value::Unknown)
            .unwrap_or(Value::Unknown)
    }

    /// `name` as `file` passes it on: by a wildcard or `module.exports`.
    /// Remembered, which also stops cycles of modules.
    fn reexported(&self, file: usize, name: &str, depth: u8) -> Value {
        let key = (file, name.to_string());
        if let Some(value) = self.passed.borrow().get(&key) {
            return value.clone();
        }
        self.passed.borrow_mut().insert(key.clone(), Value::Unknown);
        let mut value = Value::Unknown;
        let facts = self.facts(file);
        for star in &facts.stars {
            if let Target::Files(found) = modules::resolve(self, file, star) {
                value = self.module_member(&found, name, depth + 1);
                if value != Value::Unknown {
                    break;
                }
            }
        }
        // `module.exports = X`.
        let exports = "module.exports";
        if value == Value::Unknown && !facts.bound(exports).is_empty() {
            let exported = self.name(file, exports, depth + 1);
            if !matches!(exported, Value::Module(_)) {
                value = self.member(&exported, name, depth + 1);
            }
        }
        self.passed.borrow_mut().insert(key, value.clone());
        value
    }

    /// Whether `file` binds `name` at its top level. A file that never says
    /// the name is not unpacked to find out.
    fn binds(&self, file: usize, name: &str) -> bool {
        let said = name.contains('.') || self.files[file].content.contains(name);
        said && !self.facts(file).bound(name).is_empty()
    }

    fn submodule(&self, file: usize, name: &str) -> Option<usize> {
        let path = &self.files[file].path;
        match self.family(file)? {
            Family::Rust => {
                let file_name = base(path);
                let parent = dir(path);
                let parent = if parent == "." { String::new() } else { parent };
                let module = if matches!(file_name, "mod.rs" | "lib.rs" | "main.rs") {
                    parent
                } else {
                    let stem = file_name.trim_end_matches(".rs");
                    format!("{parent}/{stem}")
                };
                let below = format!("{module}/{name}");
                modules::rust_module(self.index, below.trim_start_matches('/'))
            }
            Family::Python => {
                let package = path.strip_suffix("__init__.py")?;
                [
                    format!("{package}{name}.py"),
                    format!("{package}{name}/__init__.py"),
                ]
                .iter()
                .find_map(|p| self.index.position(p))
            }
            _ => None,
        }
    }

    /// Member `name` of a value.
    pub(super) fn member(&self, value: &Value, name: &str, depth: u8) -> Value {
        if depth >= MAX_DEPTH {
            return Value::Unknown;
        }
        match value {
            // Python's attribute dictionary, which only `dict` declares.
            Value::Instance(id, _)
                if name == "__dict__" && self.family(id.file) == Some(Family::Python) =>
            {
                Value::External("dict".into(), true)
            }
            Value::Instance(id, _) | Value::Class(id) => {
                let found = self.lookup(id, name);
                match found.declarers.first() {
                    Some(&(ref owner, file, value)) => {
                        let value = self.eval_at(file, value, depth);
                        match value {
                            Value::Function(..) => Value::Method(owner.clone(), name.into()),
                            value => value,
                        }
                    }
                    // A nested type, as `Outer.Inner`.
                    None if matches!(value, Value::Class(_)) && self.declared(id.file, name) => {
                        Value::Class(TypeId {
                            file: id.file,
                            name: name.into(),
                        })
                    }
                    None => Value::Unknown,
                }
            }
            Value::Module(files) => self.module_member(files, name, depth + 1),
            Value::Outside => Value::Outside,
            // Node's `process.stdout` and the like are the runtime's own.
            Value::External(kind, false) if &**kind == "process" => Value::Outside,
            Value::StdPackage(Family::Go, path) => go_value(stdlib::go_package(path, name)),
            Value::StdPackage(_, path) if stdlib::python_class(path, name) => {
                Value::PyClass(name.into())
            }
            Value::StdPackage(..) => Value::Outside,
            Value::Go(kind) => match stdlib::go_member(kind, name) {
                Some(found) => go_value(Some(found)),
                None => Value::Unknown,
            },
            // A context manager of the standard library gives itself.
            Value::External(..) if name == "__enter__" => Value::Yields(Box::new(value.clone())),
            Value::External(kind, _)
                if matches!(&**kind, "StringBuilder" | "StringBuffer")
                    && matches!(name, "append" | "insert" | "delete" | "reverse") =>
            {
                Value::Yields(Box::new(value.clone()))
            }
            Value::External(kind, _)
                if matches!(&**kind, "String" | "StringBuilder" | "StringBuffer")
                    && matches!(
                        name,
                        "toString"
                            | "trim"
                            | "strip"
                            | "substring"
                            | "replace"
                            | "toLowerCase"
                            | "toUpperCase"
                            | "concat"
                    ) =>
            {
                Value::Yields(Box::new(Value::External("String".into(), true)))
            }
            Value::Container(kind, element) => match name {
                "unwrap" | "expect" | "unwrap_or" | "unwrap_or_default" | "unwrap_or_else"
                    if matches!(&**kind, "Option" | "Result") =>
                {
                    Value::Yields(element.clone())
                }
                "as_ref" | "as_mut" | "as_deref" | "as_deref_mut" | "cloned" | "copied"
                | "take"
                    if matches!(&**kind, "Option" | "Result") =>
                {
                    Value::Yields(Box::new(value.clone()))
                }
                "ok" if &**kind == "Result" => {
                    Value::Yields(Box::new(Value::Container("Option".into(), element.clone())))
                }
                "lock" | "try_lock" | "read" | "try_read" | "write" | "try_write"
                    if matches!(&**kind, "Mutex" | "RwLock") =>
                {
                    Value::Yields(Box::new(Value::Container("Result".into(), element.clone())))
                }
                "borrow" | "borrow_mut" | "try_borrow" | "try_borrow_mut" | "get"
                    if matches!(
                        &**kind,
                        "RefCell" | "Cell" | "OnceCell" | "OnceLock" | "LazyLock"
                    ) =>
                {
                    Value::Yields(element.clone())
                }
                "first" | "last" | "get" | "pop" | "pop_front" | "pop_back"
                    if matches!(&**kind, "Vec" | "VecDeque") =>
                {
                    Value::Yields(Box::new(Value::Container("Option".into(), element.clone())))
                }
                "iter" | "iter_mut" | "into_iter"
                    if matches!(
                        &**kind,
                        "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "Option"
                    ) =>
                {
                    Value::Yields(Box::new(Value::Container("Iter".into(), element.clone())))
                }
                "next" if &**kind == "Iter" => {
                    Value::Yields(Box::new(Value::Container("Option".into(), element.clone())))
                }
                "get" | "orElse" | "orElseGet" | "orElseThrow" | "remove" | "poll" | "peek"
                | "getFirst" | "getLast"
                    if matches!(
                        &**kind,
                        "List"
                            | "ArrayList"
                            | "LinkedList"
                            | "Collection"
                            | "Deque"
                            | "Queue"
                            | "ArrayDeque"
                            | "Optional"
                            | "Map"
                            | "HashMap"
                            | "LinkedHashMap"
                            | "TreeMap"
                            | "ConcurrentHashMap"
                    ) =>
                {
                    Value::Yields(element.clone())
                }
                "next" if matches!(&**kind, "Iterator" | "ListIterator" | "Enumeration") => {
                    Value::Yields(element.clone())
                }
                "iterator"
                    if matches!(
                        &**kind,
                        "List"
                            | "ArrayList"
                            | "LinkedList"
                            | "Set"
                            | "HashSet"
                            | "Collection"
                            | "Iterable"
                            | "Deque"
                            | "Queue"
                    ) =>
                {
                    Value::Yields(Box::new(Value::Container(
                        "Iterator".into(),
                        element.clone(),
                    )))
                }
                "stream"
                    if matches!(
                        &**kind,
                        "List" | "ArrayList" | "LinkedList" | "Set" | "HashSet" | "Collection"
                    ) =>
                {
                    Value::Yields(Box::new(Value::Container("Stream".into(), element.clone())))
                }
                "findFirst" | "findAny" if &**kind == "Stream" => Value::Yields(Box::new(
                    Value::Container("Optional".into(), element.clone()),
                )),
                "clone" => Value::Yields(Box::new(value.clone())),
                _ if is_wrapper(kind) && !wrapper_method(name) => {
                    self.member(element, name, depth + 1)
                }
                _ => Value::Unknown,
            },
            _ => Value::Unknown,
        }
    }

    /// The result of calling a value.
    fn call(&self, value: &Value, depth: u8) -> Value {
        if depth >= MAX_DEPTH {
            return Value::Unknown;
        }
        match value {
            Value::Class(id) => Value::Instance(id.clone(), true),
            // A conversion, or a listed function's result.
            Value::GoType(kind) | Value::GoFunc(kind) => Value::Go(kind),
            Value::PyClass(name) => Value::External(name.clone(), true),
            Value::Function(file, result) => self.eval_at(*file, *result, depth + 1),
            Value::Method(id, name) => {
                let found = self.lookup(id, name);
                let Some(&(ref owner, file, value)) = found.declarers.first() else {
                    // Derived implementations give the type itself.
                    return match &**name {
                        "default" | "clone" => Value::Instance(id.clone(), true),
                        _ => Value::Unknown,
                    };
                };
                let called = self.own_members(owner).called.get(&**name).copied();
                let (file, value) = called.unwrap_or((file, value));
                match self.eval_at(file, value, depth + 1) {
                    Value::Function(at, result) => {
                        // `return this` gives the receiver's own type.
                        let returns_self = matches!(
                            self.facts(at).exprs.get(result as usize),
                            Some(TypeExpr::SelfType(_))
                        );
                        if returns_self {
                            Value::Instance(id.clone(), false)
                        } else {
                            self.eval_at(at, result, depth + 1)
                        }
                    }
                    _ => Value::Unknown,
                }
            }
            // `module.exports` called.
            Value::Module(files) => {
                let Some(&file) = files.first() else {
                    return Value::Unknown;
                };
                let exports = self.name(file, "module.exports", depth + 1);
                match exports {
                    Value::Module(_) => Value::Unknown,
                    other => self.call(&other, depth + 1),
                }
            }
            Value::Yields(value) => (**value).clone(),
            // A builtin type converts to itself.
            Value::External(name, false) if makes_itself(name) => {
                Value::External(name.clone(), true)
            }
            _ => Value::Unknown,
        }
    }

    /// An element of a collection.
    fn item(&self, value: &Value, depth: u8) -> Value {
        match value {
            Value::Container(_, element) => (**element).clone(),
            Value::Instance(id, _) => {
                let element = self.declaration(id.file, &id.name).and_then(|d| d.element);
                element.map_or(Value::Unknown, |e| self.eval_at(id.file, e, depth + 1))
            }
            _ => Value::Unknown,
        }
    }

    /// The value a pytest fixture called `name` passes to `file`'s tests.
    fn fixture(&self, file: usize, name: &str, depth: u8) -> Value {
        let path = &self.files[file].path;
        if !is_test_path(path) && base(path) != "conftest.py" {
            return Value::Unknown;
        }
        match self.fixture_file(file, name) {
            Some((at, id)) => {
                let function = self.eval_at(at, id, depth + 1);
                match self.call(&function, depth + 1) {
                    Value::Container(kind, element)
                        if matches!(
                            &*kind,
                            "Iterator"
                                | "Generator"
                                | "AsyncIterator"
                                | "AsyncGenerator"
                                | "Iterable"
                        ) =>
                    {
                        (*element).clone()
                    }
                    value => value,
                }
            }
            None => Value::Unknown,
        }
    }

    /// Where `file`'s tests get the fixture `name`: the file itself, else the
    /// nearest `conftest.py`, with the expression of the fixture function.
    fn fixture_file(&self, file: usize, name: &str) -> Option<(usize, u32)> {
        let wanted = format!("fixture:{name}");
        let mut candidates = vec![file];
        let mut at = dir(&self.files[file].path);
        loop {
            let conftest = if at == "." {
                "conftest.py".to_string()
            } else {
                format!("{at}/conftest.py")
            };
            candidates.extend(self.index.position(&conftest));
            if at == "." {
                break;
            }
            at = dir(&at);
        }
        candidates.into_iter().find_map(|candidate| {
            if !self.files[candidate].content.contains(name) {
                return None;
            }
            let found = self.facts(candidate).bound(&wanted).first();
            found.map(|&(_, id)| (candidate, id))
        })
    }

    pub(super) fn is_interface(&self, id: &TypeId) -> bool {
        self.declaration(id.file, &id.name)
            .is_some_and(|d| d.interface)
    }

    /// Whether a type is a Python `Protocol`, which any type with its members
    /// satisfies.
    pub(super) fn is_protocol(&self, id: &TypeId) -> bool {
        let Some(declared) = self.declaration(id.file, &id.name) else {
            return false;
        };
        declared.supers.iter().any(|&s| {
            matches!(
                self.facts(id.file).exprs.get(s as usize),
                Some(TypeExpr::Import(_, name) | TypeExpr::Member(_, name)) if name == "Protocol"
            )
        })
    }

    /// What a type extends, implements, or embeds.
    pub(super) fn supertypes(&self, id: &TypeId) -> Arc<Supers> {
        let known = self.shared.supers.read();
        if let Some(found) = known.unwrap_or_else(PoisonError::into_inner).get(id) {
            return found.clone();
        }
        // Types extending each other are resolved through themselves.
        let key = (usize::MAX, format!("{}:{}", id.file, id.name));
        if !self.names.borrow_mut().insert(key.clone()) {
            return Arc::new(Supers {
                types: Vec::new(),
                external: false,
                unknown: true,
            });
        }
        let found = Arc::new(self.compute_supertypes(id));
        self.names.borrow_mut().remove(&key);
        self.shared
            .supers
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), found.clone());
        found
    }

    fn compute_supertypes(&self, id: &TypeId) -> Supers {
        let mut found = Supers {
            types: Vec::new(),
            external: false,
            unknown: false,
        };
        let family = self.family(id.file);
        for file in self.index.around(id) {
            if self.family(file) != family {
                continue;
            }
            let facts = self.facts(file);
            let blankets = if &*id.name == "*" {
                &[]
            } else {
                facts.types_named("*")
            };
            for declaration in blankets.iter().chain(facts.types_named(&id.name)) {
                let own = !declaration.extension && file == id.file;
                let blanket = declaration.extension && declaration.name == "*";
                // An `impl` elsewhere may be of another type of the same name.
                let added = declaration.extension
                    && declaration.name == *id.name
                    && self.own(file, &id.name).as_ref() == Some(id);
                if !(own && declaration.name == *id.name || blanket || added) {
                    continue;
                }
                found.unknown |= declaration.open;
                for &expr in &declaration.supers {
                    match self.eval_at(file, expr, 1) {
                        Value::Class(s) | Value::Instance(s, _) => {
                            if s != *id && !found.types.contains(&s) {
                                found.types.push(s);
                            }
                        }
                        Value::Outside
                        | Value::External(..)
                        | Value::Container(..)
                        | Value::StdPackage(..)
                        | Value::GoType(_)
                        | Value::Go(_)
                        | Value::PyClass(_) => {
                            found.external = true;
                        }
                        _ => found.unknown = true,
                    }
                }
            }
        }
        found
    }

    /// The names of the library types `id` is written to extend or implement,
    /// or `None` where a supertype cannot be told at all.
    pub(super) fn library_supertypes(&self, id: &TypeId) -> Option<Vec<String>> {
        let mut found = Vec::new();
        for file in self.index.around(id) {
            if self.family(file) != self.family(id.file) {
                continue;
            }
            let facts = self.facts(file);
            let declared = facts
                .types_named(&id.name)
                .iter()
                // Another file adds to the type only as an `impl` does.
                .filter(|d| file == id.file || d.extension);
            for declaration in declared {
                if declaration.open {
                    return None;
                }
                for &expr in &declaration.supers {
                    match self.eval_at(file, expr, 1) {
                        // Its own ancestors are read with it.
                        Value::Class(_) | Value::Instance(..) => {}
                        Value::Container(kind, _) => found.push(kind.to_string()),
                        value if value.is_outside() => {
                            let name = written_name(&facts.exprs, expr)?;
                            let name = name.rsplit('.').next().unwrap_or(name);
                            found.push(name.to_string());
                        }
                        _ => return None,
                    }
                }
            }
        }
        Some(found)
    }

    /// Whether a trait implemented for `kind`, or for every type, declares
    /// `name`.
    pub(super) fn trait_adds(&self, kind: &str, name: &str) -> bool {
        let owners = files_of(&self.index.owners, kind);
        let files = owners.iter().chain(&self.index.blanket);
        files.map(|&f| f as usize).any(|file| {
            if self.family(file) != Some(Family::Rust) {
                return false;
            }
            let facts = self.facts(file);
            let blankets = if kind == "*" {
                &[]
            } else {
                facts.types_named("*")
            };
            blankets
                .iter()
                .chain(facts.types_named(kind))
                .filter(|d| d.extension)
                .flat_map(|d| d.supers.iter())
                .any(|&s| match self.eval(file, s) {
                    Value::Instance(t, _) | Value::Class(t) => {
                        !self.lookup(&t, name).declarers.is_empty()
                    }
                    _ => false,
                })
        })
    }

    /// Whether a supertype of `id` is written as `name`.
    pub(super) fn writes_supertype(&self, id: &TypeId, name: &str) -> bool {
        self.index.around(id).into_iter().any(|file| {
            let facts = self.facts(file);
            facts
                .types_named(&id.name)
                .iter()
                .filter(|d| d.extension || file == id.file)
                .flat_map(|d| d.supers.iter())
                .any(|&s| written_name(&facts.exprs, s) == Some(name))
        })
    }

    /// The members a type declares, in its file or in others, read once per
    /// search.
    pub(super) fn own_members(&self, class: &TypeId) -> Arc<Members> {
        let known = self.shared.members.read();
        if let Some(found) = known.unwrap_or_else(PoisonError::into_inner).get(class) {
            return found.clone();
        }
        let mut found = Members::default();
        for file in self.index.around(class) {
            let owns = file == class.file
                || self.family(file) == self.family(class.file)
                    && self.own(file, &class.name).as_ref() == Some(class);
            if !owns {
                continue;
            }
            for member in self.facts(file).members_of(&class.name) {
                if member.is_static {
                    found.statics.insert(member.name.clone());
                }
                let into = if member.assigned {
                    &mut found.assigned
                } else {
                    &mut found.declared
                };
                let held = *into
                    .entry(member.name.clone())
                    .or_insert((file, member.value));
                let method = |file: usize, value: u32| {
                    matches!(
                        self.facts(file).exprs.get(value as usize),
                        Some(TypeExpr::Function(_))
                    )
                };
                if self.family(file) == Some(Family::Java)
                    && method(held.0, held.1) != method(file, member.value)
                {
                    let called = if method(file, member.value) {
                        (file, member.value)
                    } else {
                        held
                    };
                    found.called.insert(member.name.clone(), called);
                }
            }
        }
        let found = Arc::new(found);
        self.shared
            .members
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(class.clone(), found.clone());
        found
    }

    /// The members named `name` of a type or, where it declares none, of the
    /// nearest of its ancestors that do. A field only assigned in a type is its
    /// ancestors' to declare.
    pub(super) fn lookup(&self, id: &TypeId, name: &str) -> Arc<Found> {
        let key = (id.clone(), Box::from(name));
        let known = self.shared.found.read();
        if let Some(found) = known.unwrap_or_else(PoisonError::into_inner).get(&key) {
            return found.clone();
        }
        let found = Arc::new(self.compute_lookup(id, name));
        self.shared
            .found
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, found.clone());
        found
    }

    fn compute_lookup(&self, id: &TypeId, name: &str) -> Found {
        let mut result = Found::default();
        let mut assigned = None;
        let mut level = vec![id.clone()];
        let mut seen: HashSet<TypeId> = level.iter().cloned().collect();
        while !level.is_empty() && seen.len() <= MAX_LINEAGE {
            for class in &level {
                let members = self.own_members(class);
                if let Some(&(file, value)) = members.declared.get(name) {
                    result.declarers.push((class.clone(), file, value));
                } else if let Some(&(file, value)) = members.assigned.get(name) {
                    assigned.get_or_insert((class.clone(), file, value));
                }
            }
            if !result.declarers.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for class in &level {
                let supers = self.supertypes(class);
                result.external |= supers.external;
                result.unknown |= supers.unknown;
                let new = supers.types.iter().filter(|s| seen.insert((*s).clone()));
                next.extend(new.cloned());
            }
            level = next;
        }
        if result.declarers.is_empty() {
            // The first type assigning it, as nothing declares it.
            result.declarers.extend(assigned);
        }
        result
    }

    /// A type and all its ancestors, walked once per search.
    pub(super) fn lineage(&self, class: &TypeId) -> Arc<Lineage> {
        let known = self.shared.lineages.read();
        if let Some(found) = known.unwrap_or_else(PoisonError::into_inner).get(class) {
            return found.clone();
        }
        let mut pending = vec![class.clone()];
        let mut types: HashSet<TypeId> = pending.iter().cloned().collect();
        let mut open = false;
        while let Some(at) = pending.pop() {
            let supers = self.supertypes(&at);
            open |= supers.external || supers.unknown;
            if types.len() <= MAX_LINEAGE {
                let new = supers.types.iter().filter(|s| types.insert((*s).clone()));
                pending.extend(new.cloned());
            }
        }
        let found = Arc::new(Lineage { types, open });
        self.shared
            .lineages
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(class.clone(), found.clone());
        found
    }

    /// The member names of a type's lineage, gathered once per search.
    pub(super) fn shape(&self, class: &TypeId) -> Arc<Shape> {
        let known = self.shared.shapes.read();
        if let Some(found) = known.unwrap_or_else(PoisonError::into_inner).get(class) {
            return found.clone();
        }
        let lineage = self.lineage(class);
        let mut names = HashSet::new();
        for at in &lineage.types {
            let members = self.own_members(at);
            let of_values = members
                .declared
                .keys()
                .filter(|n| !members.statics.contains(*n));
            names.extend(of_values.cloned());
        }
        let found = Arc::new(Shape {
            names,
            open: lineage.open,
        });
        self.shared
            .shapes
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(class.clone(), found.clone());
        found
    }

    /// The types that descend from any of `classes`, at most `MAX_DESCENDANTS`.
    /// Files mentioning a name are read once for all the types of that name.
    pub(super) fn descendants(&self, classes: &[TypeId]) -> Vec<TypeId> {
        let mut found: HashSet<TypeId> = classes.iter().cloned().collect();
        let mut pending: Vec<TypeId> = classes.to_vec();
        let mut walked: HashSet<(Option<Family>, Arc<str>)> = HashSet::new();
        let mut descendants = Vec::new();
        while let Some(at) = pending.pop() {
            let family = self.family(at.file);
            if !walked.insert((family, at.name.clone())) {
                continue;
            }
            let mentioned = files_of(&self.index.mentions, &at.name);
            for &file in mentioned.iter().chain(&self.index.cut) {
                let file = file as usize;
                if self.family(file) != family {
                    continue;
                }
                let facts = self.facts(file);
                let writing = facts.types.iter().filter(|d| {
                    let mut supers = d.supers.iter();
                    supers.any(|&s| written_name(&facts.exprs, s) == Some(&at.name))
                });
                for declaration in writing {
                    let Some(subtype) = self.own(file, &declaration.name) else {
                        continue;
                    };
                    let supers = self.supertypes(&subtype);
                    if supers.types.iter().any(|s| found.contains(s))
                        && found.insert(subtype.clone())
                    {
                        descendants.push(subtype.clone());
                        pending.push(subtype);
                        // The name walked may have gained a type to extend.
                        walked.retain(|(_, name)| {
                            !supers.types.iter().any(|s| s.name == *name && *s != at)
                        });
                    }
                }
            }
            if descendants.len() >= MAX_DESCENDANTS {
                break;
            }
        }
        descendants
    }

    /// Where `name`, as `file` sees it at its top level, is defined.
    pub(super) fn origin(&self, file: usize, name: &str, depth: u8) -> Origin {
        let snapshot = &self.files[file];
        let defines = |f: usize| {
            self.files[f]
                .symbols
                .iter()
                .any(|s| s.name == name && s.parent.is_empty())
        };
        if depth >= MAX_DEPTH {
            return Origin::Unknown;
        }
        let facts = self.facts(file);
        let bound = facts.bound(name).first();
        let expr = bound.and_then(|&(_, id)| facts.exprs.get(id as usize));
        match expr {
            Some(TypeExpr::Import(spec, orig)) => {
                return match modules::resolve(self, file, spec) {
                    Target::External => Origin::Outside,
                    Target::Unknown => Origin::Unknown,
                    Target::Files(found) => {
                        let orig = if orig.is_empty() { name } else { orig };
                        self.module_origin(&found, orig, depth + 1)
                    }
                };
            }
            // `name = module.name` passes the module's own on.
            Some(TypeExpr::Member(base, member)) if !defines(file) => {
                return match self.eval(file, *base) {
                    Value::Module(found) => self.module_origin(&found, member, depth + 1),
                    ref value if value.is_outside() => Origin::Outside,
                    _ => Origin::Unknown,
                };
            }
            Some(TypeExpr::Name(other)) if !defines(file) && other != name => {
                return self.origin(file, other, depth + 1);
            }
            _ => {}
        }
        if defines(file) || bound.is_some() {
            return Origin::Defined(file);
        }
        let Some(family) = self.family(file) else {
            return Origin::Unknown;
        };
        match self.package_name(file, name, family, depth) {
            Some(Value::Class(id)) => return Origin::Defined(id.file),
            Some(_) => {
                let found = self
                    .index
                    .in_directory(family, self.index.directory(file))
                    .iter()
                    .copied()
                    .find(|&f| defines(f));
                return found.map_or(Origin::Unknown, Origin::Defined);
            }
            None => {}
        }
        for star in &facts.stars {
            match modules::resolve(self, file, star) {
                Target::Files(found) => {
                    let origin = self.module_origin(&found, name, depth + 1);
                    if origin != Origin::Unknown {
                        return origin;
                    }
                }
                Target::External => {}
                Target::Unknown => return Origin::Unknown,
            }
        }
        // pytest passes a fixture by its name alone, from the file or the
        // nearest `conftest.py`.
        if family == Family::Python && is_test_path(&snapshot.path) {
            if let Some(found) = self.fixture_file(file, name) {
                return Origin::Defined(found.0);
            }
            let mut at = dir(&snapshot.path);
            loop {
                let conftest = if at == "." {
                    "conftest.py".to_string()
                } else {
                    format!("{at}/conftest.py")
                };
                let found = self.index.position(&conftest).filter(|&f| defines(f));
                if let Some(found) = found {
                    return Origin::Defined(found);
                }
                if at == "." {
                    break;
                }
                at = dir(&at);
            }
        }
        if is_builtin(family, name) && !self.unseen_star(file) {
            Origin::Outside
        } else {
            Origin::Unknown
        }
    }

    /// Where a module made of `files` gets `name` from.
    pub(super) fn module_origin(&self, files: &[usize], name: &str, depth: u8) -> Origin {
        if depth >= MAX_DEPTH {
            return Origin::Unknown;
        }
        for &file in files {
            let defines = self.files[file]
                .symbols
                .iter()
                .any(|s| s.name == name && s.parent.is_empty());
            if defines || self.binds(file, name) {
                return self.origin(file, name, depth + 1);
            }
        }
        for &file in files {
            let key = (file, name.to_string());
            let known = self.origins.borrow().get(&key).copied();
            let origin = known.unwrap_or_else(|| {
                self.origins
                    .borrow_mut()
                    .insert(key.clone(), Origin::Unknown);
                let stars = &self.facts(file).stars;
                let found = stars
                    .iter()
                    .filter_map(|star| match modules::resolve(self, file, star) {
                        Target::Files(found) => Some(found),
                        _ => None,
                    })
                    .map(|found| self.module_origin(&found, name, depth + 1))
                    .find(|&origin| origin != Origin::Unknown)
                    .unwrap_or(Origin::Unknown);
                self.origins.borrow_mut().insert(key, found);
                found
            });
            if origin != Origin::Unknown {
                return origin;
            }
        }
        Origin::Unknown
    }

    /// Follows imports, aliases (`import { a as b }`, `from m import f as g`,
    /// `use a::b as c`), and barrel re-exports (`export * from ...`) to the
    /// defining file and original top-level symbol name for `name` in `file`.
    pub(super) fn resolve_callee_target(&self, file: usize, name: &str) -> Option<(usize, String)> {
        let mut seen = HashSet::new();
        self.resolve_callee_inner(file, name, 0, &mut seen)
    }

    /// Follows a module's exports, re-exports, and wildcard barrels to the
    /// defining file and original symbol name for `name`.
    pub(super) fn resolve_module_callee(
        &self,
        files: &[usize],
        name: &str,
    ) -> Option<(usize, String)> {
        let mut seen = HashSet::new();
        self.resolve_module_callee_inner(files, name, 0, &mut seen)
    }

    fn resolve_callee_inner(
        &self,
        file: usize,
        name: &str,
        depth: u8,
        seen: &mut HashSet<(usize, String)>,
    ) -> Option<(usize, String)> {
        if depth >= MAX_DEPTH || !seen.insert((file, name.to_string())) {
            return None;
        }
        let defines = |f: usize, sym: &str| {
            self.files[f]
                .symbols
                .iter()
                .any(|s| s.name == sym && s.parent.is_empty())
        };
        let facts = self.facts(file);
        let bound = facts.bound(name).first();
        let expr = bound.and_then(|&(_, id)| facts.exprs.get(id as usize));
        match expr {
            Some(TypeExpr::Import(spec, orig)) => {
                if let Target::Files(found) = modules::resolve(self, file, spec) {
                    if orig == "default" || orig.is_empty() {
                        // Named default import (`import foo from './bar'`) or single-export module.
                        if let Some(hit) = self.resolve_module_callee_inner(
                            &found,
                            if orig == "default" { name } else { orig },
                            depth + 1,
                            seen,
                        ) {
                            return Some(hit);
                        }
                        if orig == "default" {
                            // Fall back to the single exported callable/class in the target file.
                            if let &[target] = found.as_slice() {
                                let exported: Vec<&str> = self.files[target]
                                    .symbols
                                    .iter()
                                    .filter(|s| s.exported && s.parent.is_empty())
                                    .map(|s| s.name.as_str())
                                    .collect();
                                if let [only] = exported.as_slice() {
                                    return Some((target, (*only).to_string()));
                                }
                            }
                        }
                    } else {
                        return self.resolve_module_callee_inner(&found, orig, depth + 1, seen);
                    }
                }
                return None;
            }
            Some(TypeExpr::Member(base, member)) if !defines(file, name) => {
                if let Value::Module(found) = self.eval(file, *base) {
                    return self.resolve_module_callee_inner(&found, member, depth + 1, seen);
                }
                return None;
            }
            Some(TypeExpr::Name(other)) if !defines(file, name) && other != name => {
                return self.resolve_callee_inner(file, other, depth + 1, seen);
            }
            _ => {}
        }
        if defines(file, name) {
            return Some((file, name.to_string()));
        }
        for star in &facts.stars {
            if let Target::Files(found) = modules::resolve(self, file, star) {
                if let Some(hit) = self.resolve_module_callee_inner(&found, name, depth + 1, seen) {
                    return Some(hit);
                }
            }
        }
        None
    }

    fn resolve_module_callee_inner(
        &self,
        files: &[usize],
        name: &str,
        depth: u8,
        seen: &mut HashSet<(usize, String)>,
    ) -> Option<(usize, String)> {
        if depth >= MAX_DEPTH || name.is_empty() {
            return None;
        }
        for &file in files {
            let defines = self.files[file]
                .symbols
                .iter()
                .any(|s| s.name == name && s.parent.is_empty());
            if defines {
                return Some((file, name.to_string()));
            }
            if self.binds(file, name) {
                if let Some(hit) = self.resolve_callee_inner(file, name, depth + 1, seen) {
                    return Some(hit);
                }
            }
        }
        for &file in files {
            for star in &self.facts(file).stars {
                if let Target::Files(found) = modules::resolve(self, file, star) {
                    if let Some(hit) =
                        self.resolve_module_callee_inner(&found, name, depth + 1, seen)
                    {
                        return Some(hit);
                    }
                }
            }
        }
        None
    }
}

/// What a listed member of Go's standard library gives.
fn go_value(found: Option<GoMember>) -> Value {
    match found {
        Some(GoMember::Type(kind)) => Value::GoType(kind),
        Some(GoMember::Value(kind)) => Value::Go(kind),
        Some(GoMember::Func(kind)) => Value::GoFunc(kind),
        None => Value::Outside,
    }
}

impl Value {
    /// Whether the value is something a library declares.
    pub(super) fn is_outside(&self) -> bool {
        matches!(
            self,
            Value::Outside
                | Value::External(..)
                | Value::StdPackage(..)
                | Value::GoType(_)
                | Value::Go(_)
                | Value::GoFunc(_)
                | Value::PyClass(_)
        )
    }
}

/// Whether calling a builtin of this name gives a value of a library type,
/// never one passed to it as `getattr`, `type`, or `max` can.
fn makes_itself(name: &str) -> bool {
    matches!(
        name,
        "Array"
            | "ArrayBuffer"
            | "Boolean"
            | "Date"
            | "Error"
            | "Number"
            | "RegExp"
            | "String"
            | "bool"
            | "byte"
            | "bytearray"
            | "bytes"
            | "complex"
            | "dict"
            | "float"
            | "float64"
            | "frozenset"
            | "int"
            | "int64"
            | "len"
            | "list"
            | "object"
            | "open"
            | "rune"
            | "set"
            | "str"
            | "string"
            | "tuple"
            | "uint"
    )
}

/// Wrappers whose value's methods are called through them.
pub(super) fn is_wrapper(kind: &str) -> bool {
    matches!(
        kind,
        "Arc" | "Box" | "Cow" | "Rc" | "Cell" | "RefCell" | "Mutex" | "RwLock"
    )
}

/// Methods the wrappers have themselves.
pub(super) fn wrapper_method(name: &str) -> bool {
    matches!(
        name,
        "as_mut"
            | "as_ref"
            | "borrow"
            | "borrow_mut"
            | "clone"
            | "deref"
            | "deref_mut"
            | "eq"
            | "fmt"
            | "from"
            | "into"
            | "lock"
            | "read"
            | "replace"
            | "set"
            | "take"
            | "get"
            | "write"
            | "to_owned"
            | "try_into"
            | "try_from"
    )
}
