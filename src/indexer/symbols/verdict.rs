//! Whether an occurrence of a name is a use of the definitions searched for, by
//! the type of its receiver. A use is left out only when the receiver provably
//! is something else, listed as confirmed when it provably is the right thing,
//! and otherwise as matched by name only.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use super::receiver::Receiver;
use super::stdlib;
use super::types::{is_wrapper, wrapper_method, Evaluator, Family, Origin, Shape, TypeId, Value};
use super::{declared_column, CodeText};
use crate::model::{FileSnapshot, Symbol, TypeExpr};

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

/// Python's types that classes extend, each with the name `typing` gives it.
const PYTHON_TYPES: [(&str, &str); 10] = [
    ("bytearray", "bytearray"),
    ("bytes", "bytes"),
    ("dict", "Dict"),
    ("float", "float"),
    ("frozenset", "FrozenSet"),
    ("int", "int"),
    ("list", "List"),
    ("set", "Set"),
    ("str", "str"),
    ("tuple", "Tuple"),
];

/// The definitions searched for.
#[derive(Default)]
pub(super) struct Targets {
    pub name: String,
    /// The types declaring a definition asked for.
    pub types: Vec<TypeId>,
    /// The files defining one outside any type.
    pub modules: HashSet<usize>,
    /// For each file with a definition declared inside a function, the scopes
    /// in which its name means it.
    locals: HashMap<usize, Vec<(u32, u32)>>,
    /// Whether every definition is one of those.
    only_locals: bool,
    /// The definitions, where they are told apart: overloads of one type, or
    /// of one module, are one.
    groups: Vec<Group>,
    /// How many of `groups` have each parent.
    parents: HashMap<String, usize>,
    /// Which of `groups` a type, module, or local scope has, `None` where it
    /// has several.
    owners: OnceLock<HashMap<Owner, Option<usize>>>,
    /// The languages defining one.
    families: Vec<Family>,
    /// The ancestors of `types`.
    ancestors: OnceLock<HashSet<TypeId>>,
    /// Those of `types` that are interfaces.
    interfaces: OnceLock<Vec<TypeId>>,
    /// The member names of each of `types`.
    shapes: OnceLock<Vec<Arc<Shape>>>,
    /// Every type descending from one of `types`.
    descendants: OnceLock<Vec<TypeId>>,
    /// Whether `types` or a type descending from one has ancestors outside the
    /// project.
    library_ancestry: OnceLock<bool>,
    /// The verdicts on values of library types, by type.
    library_values: RwLock<HashMap<String, Receiver>>,
}

/// One of the definitions that share a name.
pub(super) struct Group {
    file: usize,
    /// The declaring type, for a member.
    owner: Option<TypeId>,
    /// The scope it is a local of, for a function declared inside another.
    local: Option<(u32, u32)>,
    parent: String,
    line: usize,
}

/// What a use can be traced to.
#[derive(PartialEq, Eq, Hash)]
enum Owner {
    Type(TypeId),
    Module(usize),
    Local(usize, (u32, u32)),
}

impl Targets {
    /// `definitions` are the definitions and the files they are in.
    pub(super) fn new<'a>(
        evaluator: &Evaluator,
        name: &str,
        definitions: impl Iterator<Item = (usize, &'a Symbol)>,
    ) -> Targets {
        let mut targets = Targets {
            name: name.to_string(),
            only_locals: true,
            ..Targets::default()
        };
        let mut seen = HashSet::new();
        let mut grouped = HashSet::new();
        let mut masked = HashMap::new();
        for (file, symbol) in definitions {
            let parent = &symbol.parent;
            let family = Family::of(&evaluator.files[file].language);
            let mut group = Group {
                file,
                owner: None,
                local: None,
                parent: parent.clone(),
                line: symbol.location.line,
            };
            if let Some(family) = family {
                if !targets.families.contains(&family) {
                    targets.families.push(family);
                }
                if parent.is_empty() {
                    targets.modules.insert(file);
                    group.local = local_scope(evaluator, file, symbol, &mut masked);
                    match group.local {
                        Some(scope) => targets.locals.entry(file).or_default().push(scope),
                        None => targets.only_locals = false,
                    }
                } else {
                    targets.only_locals = false;
                    let owner = evaluator.own(file, parent).unwrap_or_else(|| TypeId {
                        file,
                        name: parent.as_str().into(),
                    });
                    if seen.insert(owner.clone()) {
                        targets.types.push(owner.clone());
                    }
                    group.owner = Some(owner);
                }
            }
            if grouped.insert((file, group.parent.clone(), group.local)) {
                targets.groups.push(group);
            }
        }
        for group in &targets.groups {
            *targets.parents.entry(group.parent.clone()).or_default() += 1;
        }
        targets
    }

    /// For a search of `file_path`, which is not indexed: uses in any language
    /// are read by their types, to leave out those of indexed definitions.
    pub(super) fn cover_all(&mut self) {
        self.families = vec![
            Family::Java,
            Family::Go,
            Family::Rust,
            Family::Script,
            Family::Python,
        ];
    }

    /// The definitions, where more than one shares the name.
    pub(super) fn groups(&self) -> &[Group] {
        if self.groups.len() > 1 {
            &self.groups
        } else {
            &[]
        }
    }

    /// How a use of a definition is marked: `Type.name`, or `file:line` where
    /// that would not tell it from another.
    pub(super) fn label(&self, evaluator: &Evaluator, group: &Group) -> String {
        if !group.parent.is_empty() && self.parents[&group.parent] == 1 {
            format!("{}.{}", group.parent, self.name)
        } else {
            format!("{}:{}", evaluator.files[group.file].path, group.line)
        }
    }

    /// Which of several definitions the occurrence at byte `offset` of `file`
    /// uses, where its receiver, its imports, or its scope show it.
    pub(super) fn attribute(
        &self,
        evaluator: &Evaluator,
        file: usize,
        offset: usize,
    ) -> Option<String> {
        if self.groups().is_empty() {
            return None;
        }
        // The declaring type of a member of a value of `class`.
        let member = |class: &TypeId| {
            let found = evaluator.lookup(class, &self.name);
            found
                .declarers
                .first()
                .map(|(owner, ..)| Owner::Type(owner.clone()))
        };
        let origin = |origin| match origin {
            Origin::Defined(at) => Some(Owner::Module(at)),
            _ => None,
        };
        let owner = match use_at(evaluator, file, offset) {
            Some(expr) => {
                let expr = evaluator.receiver(file, expr, &self.name);
                match evaluator.eval(file, expr) {
                    Value::Instance(class, _) | Value::Class(class) => member(&class),
                    Value::Module(files) => origin(evaluator.module_origin(&files, &self.name, 0)),
                    _ => None,
                }
            }
            None => match holding(evaluator, file, offset, &self.name) {
                Some(held) => Some(Owner::Local(file, held)),
                None => origin(evaluator.origin(file, &self.name, 0)),
            },
        }?;
        let owners = self.owners.get_or_init(|| {
            let mut found = HashMap::new();
            for (at, group) in self.groups.iter().enumerate() {
                let owner = match (&group.owner, group.local) {
                    (Some(class), _) => Owner::Type(class.clone()),
                    (None, Some(scope)) => Owner::Local(group.file, scope),
                    (None, None) => Owner::Module(group.file),
                };
                found
                    .entry(owner)
                    .and_modify(|held| *held = None)
                    .or_insert(Some(at));
            }
            found
        });
        let at = (*owners.get(&owner)?)?;
        Some(self.label(evaluator, &self.groups[at]))
    }

    /// Whether types tell anything about uses in a file of this language: a
    /// name shared with another language is matched as before.
    pub(super) fn covers(&self, family: Family) -> bool {
        self.families.contains(&family)
    }

    fn is_target(&self, class: &TypeId) -> bool {
        self.types.contains(class)
    }

    fn descendants(&self, evaluator: &Evaluator) -> &[TypeId] {
        self.descendants
            .get_or_init(|| evaluator.descendants(&self.types))
    }

    /// Whether one of `types` descends from `class`, which is not itself one.
    fn is_ancestor(&self, evaluator: &Evaluator, class: &TypeId) -> bool {
        self.ancestors
            .get_or_init(|| {
                let mut found = HashSet::new();
                for target in &self.types {
                    let lineage = evaluator.lineage(target);
                    found.extend(lineage.types.iter().filter(|t| *t != target).cloned());
                }
                found
            })
            .contains(class)
    }

    /// Whether a value of one of `types` may have the shape `class` asks for.
    fn fits(&self, evaluator: &Evaluator, class: &TypeId) -> bool {
        let wanted = evaluator.shape(class);
        self.shapes
            .get_or_init(|| self.types.iter().map(|t| evaluator.shape(t)).collect())
            .iter()
            .any(|having| {
                having.open
                    || wanted.names.len() <= having.names.len()
                        && wanted.names.iter().all(|n| having.names.contains(n))
            })
    }

    /// The verdict on the occurrence at byte `offset` of `file`; `member` when
    /// a `.` or `::` precedes it.
    pub(super) fn judge(
        &self,
        evaluator: &Evaluator,
        file: usize,
        offset: usize,
        member: bool,
    ) -> Receiver {
        let facts = evaluator.facts(file);
        match use_at(evaluator, file, offset) {
            Some(expr) => {
                let expr = evaluator.receiver(file, expr, &self.name);
                let declared = match facts.exprs.get(expr as usize) {
                    Some(TypeExpr::NotAName) => return Receiver::Other,
                    Some(TypeExpr::Declaration) if self.types.is_empty() => return Receiver::Other,
                    Some(
                        TypeExpr::SelfType(_) | TypeExpr::SelfClass(_) | TypeExpr::Implicit(..),
                    ) => false,
                    _ => true,
                };
                let value = evaluator.eval(file, expr);
                self.of_value(evaluator, &value, declared)
            }
            None if member => Receiver::Unknown,
            None => self.bare(evaluator, file, offset),
        }
    }

    /// The verdict on the occurrence of `alias`, another name for the symbol.
    pub(super) fn judge_alias(
        &self,
        evaluator: &Evaluator,
        file: usize,
        offset: usize,
        member: bool,
        alias: &str,
    ) -> Receiver {
        let origin = match use_at(evaluator, file, offset) {
            Some(expr)
                if matches!(
                    evaluator.facts(file).exprs.get(expr as usize),
                    Some(TypeExpr::NotAName | TypeExpr::Declaration)
                ) =>
            {
                return Receiver::Other
            }
            Some(expr) => match evaluator.eval(file, expr) {
                Value::Module(files) => evaluator.module_origin(&files, alias, 0),
                ref value if value.is_outside() => Origin::Outside,
                // A typed value's own member is not a module's name.
                Value::Instance(id, _) | Value::Class(id)
                    if !evaluator.lookup(&id, alias).declarers.is_empty() =>
                {
                    return Receiver::Other
                }
                _ => return Receiver::Unknown,
            },
            None if member => return Receiver::Unknown,
            None if shadowed(evaluator, file, offset, alias) => return Receiver::Other,
            None => evaluator.origin(file, alias, 0),
        };
        match origin {
            Origin::Defined(at) if self.modules.contains(&at) => Receiver::Target,
            Origin::Defined(_) | Origin::Outside => Receiver::Other,
            Origin::Unknown => Receiver::Unknown,
        }
    }

    /// A name on its own.
    fn bare(&self, evaluator: &Evaluator, file: usize, offset: usize) -> Receiver {
        // What a script imports from a package by name is the package's: no
        // method of the project is imported that way.
        let script = Family::of(&evaluator.files[file].language) == Some(Family::Script);
        if script
            && !self.types.is_empty()
            && !shadowed(evaluator, file, offset, &self.name)
            && evaluator.origin(file, &self.name, 0) == Origin::Outside
        {
            return Receiver::Other;
        }
        if self.modules.is_empty() {
            return Receiver::Unknown;
        }
        if !self.locals.is_empty() {
            // A function declared inside another is meant wherever the nearest
            // local of its name is that declaration, and nowhere outside it.
            let held = holding(evaluator, file, offset, &self.name);
            let scopes = self.locals.get(&file);
            if held.is_some_and(|held| scopes.is_some_and(|s| s.contains(&held))) {
                return Receiver::Target;
            }
            if self.only_locals && self.types.is_empty() {
                return Receiver::Other;
            }
        }
        if shadowed(evaluator, file, offset, &self.name) {
            return if self.types.is_empty() {
                Receiver::Other
            } else {
                Receiver::Unknown
            };
        }
        match evaluator.origin(file, &self.name, 0) {
            Origin::Defined(at) if self.modules.contains(&at) => Receiver::Target,
            // A member's name alone may be meant by other rules.
            Origin::Defined(_) | Origin::Outside if self.types.is_empty() => Receiver::Other,
            _ => Receiver::Unknown,
        }
    }

    /// The verdict on `value.name`; `declared` unless the value is `this`.
    fn of_value(&self, evaluator: &Evaluator, value: &Value, declared: bool) -> Receiver {
        match value {
            Value::Instance(id, exact) => self.of_type(evaluator, id, *exact, declared),
            Value::Class(id) => self.of_type(evaluator, id, true, false),
            // No module passes on a function declared inside another.
            Value::Module(_) if self.only_locals => Receiver::Other,
            Value::Module(files) => {
                let member = evaluator.module_member(files, &self.name, 0);
                if let Value::Method(id, _) = &member {
                    if self.is_target(id) {
                        return Receiver::Target;
                    }
                }
                match evaluator.module_origin(files, &self.name, 0) {
                    Origin::Defined(at) if self.modules.contains(&at) => Receiver::Target,
                    Origin::Defined(_) | Origin::Outside => Receiver::Other,
                    Origin::Unknown => Receiver::Unknown,
                }
            }
            Value::Outside | Value::StdPackage(..) => Receiver::Other,
            Value::External(kind, exact) => self.of_external(evaluator, kind, *exact),
            Value::Go(kind) | Value::GoType(kind) => self.of_go(evaluator, kind),
            Value::PyClass(name) => self.of_external(evaluator, name, true),
            Value::GoFunc(_) => Receiver::Unknown,
            Value::Container(kind, element) => {
                if is_wrapper(kind) && !wrapper_method(&self.name) {
                    self.of_value(evaluator, element, declared)
                } else {
                    self.of_external(evaluator, kind, false)
                }
            }
            Value::Function(..) | Value::Method(..) | Value::Yields(_) | Value::Unknown => {
                Receiver::Unknown
            }
        }
    }

    /// `x.name` where `x` is of type `class`, or is the type. Worked out once
    /// per type and search.
    fn of_type(
        &self,
        evaluator: &Evaluator,
        class: &TypeId,
        exact: bool,
        declared: bool,
    ) -> Receiver {
        let key = (class.clone(), exact, declared);
        let verdicts = &evaluator.shared.verdicts;
        let known = verdicts.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(&found) = known.get(&key) {
            return found;
        }
        drop(known);
        let found = self.judge_type(evaluator, class, exact, declared);
        verdicts
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, found);
        found
    }

    fn judge_type(
        &self,
        evaluator: &Evaluator,
        class: &TypeId,
        exact: bool,
        declared: bool,
    ) -> Receiver {
        let found = evaluator.lookup(class, &self.name);
        if found.declarers.iter().any(|(t, ..)| self.is_target(t)) {
            return Receiver::Target;
        }
        // A member holding a definition asked for, as in `self.open = open`.
        if let (false, Some(&(_, file, value))) = (self.modules.is_empty(), found.declarers.first())
        {
            let holds = match evaluator.eval(file, value) {
                Value::Function(at, _) => self.modules.contains(&at),
                Value::Class(id) => self.modules.contains(&id.file) && *id.name == *self.name,
                _ => false,
            };
            if holds {
                return Receiver::Unknown;
            }
        }
        // A value declared as an ancestor may be of the type asked for.
        if !exact && self.is_ancestor(evaluator, class) {
            return Receiver::Unknown;
        }
        let family = Family::of(&evaluator.files[class.file].language);
        // An implementation's method is the interface's too: calls on it are
        // not provably of something else. Go's types satisfy an interface by
        // having its methods.
        let interfaces = self.interfaces.get_or_init(|| {
            let types = self.types.iter();
            types
                .filter(|t| evaluator.is_interface(t))
                .cloned()
                .collect()
        });
        if !interfaces.is_empty() {
            let lineage = evaluator.lineage(class);
            let implemented = interfaces.iter().any(|t| {
                t != class
                    && (lineage.types.contains(t)
                        || family == Some(Family::Go) && {
                            let wanted = evaluator.shape(t);
                            let having = evaluator.shape(class);
                            having.open || wanted.names.is_subset(&having.names)
                        })
            });
            if implemented {
                return Receiver::Unknown;
            }
        }
        // Go's interfaces, TypeScript's types, and Python's protocols are
        // satisfied by any type with their members.
        let structural = match family {
            Some(Family::Go) => evaluator.is_interface(class),
            Some(Family::Script) => declared && !exact,
            Some(Family::Python) => evaluator.is_protocol(class),
            _ => false,
        };
        if structural && self.fits(evaluator, class) {
            return Receiver::Unknown;
        }
        // A subclass of both may put a type asked for first.
        let mixed = || {
            family == Some(Family::Python)
                && !exact
                && !self.types.is_empty()
                && self
                    .descendants(evaluator)
                    .iter()
                    .any(|s| evaluator.lineage(s).types.contains(class))
        };
        if !found.declarers.is_empty() {
            return if mixed() {
                Receiver::Unknown
            } else {
                Receiver::Other
            };
        }
        let statically = matches!(family, Some(Family::Go | Family::Rust | Family::Java));
        if found.unknown {
            Receiver::Unknown
        } else if found.external {
            // The member is the library ancestor's.
            if mixed() {
                Receiver::Unknown
            } else {
                Receiver::Other
            }
        } else if statically && self.types.is_empty() {
            // A closed type without the member cannot hold a function.
            Receiver::Other
        } else {
            Receiver::Unknown
        }
    }

    /// A verdict on values of the library type `kind`, worked out once per
    /// search.
    fn of_library(&self, kind: &str, judge: impl FnOnce() -> Receiver) -> Receiver {
        let known = self.library_values.read();
        if let Some(&found) = known.unwrap_or_else(PoisonError::into_inner).get(kind) {
            return found;
        }
        let found = judge();
        self.library_values
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(kind.to_string(), found);
        found
    }

    /// `x.name` where `x` is of a listed type of Go's standard library.
    fn of_go(&self, evaluator: &Evaluator, kind: &str) -> Receiver {
        // No project type is a concrete one of the library's.
        let Some(methods) = stdlib::go_interface(kind) else {
            return Receiver::Other;
        };
        if !methods.contains(&self.name.as_str()) {
            return Receiver::Other;
        }
        // Only a type with the interface's methods can be behind the value.
        let may_be = |class: &TypeId| {
            let shape = evaluator.shape(class);
            shape.open || methods.iter().all(|m| shape.names.contains(*m))
        };
        self.of_library(kind, || {
            let mut classes = self.types.iter().chain(self.descendants(evaluator));
            if classes.any(may_be) {
                Receiver::Unknown
            } else {
                Receiver::Other
            }
        })
    }

    /// Whether a value declared as the JDK type `kind` may be of `class`: not
    /// where all its ancestors are known and `kind` is none of them.
    fn may_be_jdk(&self, evaluator: &Evaluator, class: &TypeId, kind: &str) -> bool {
        let lineage = evaluator.lineage(class);
        let mut pending = Vec::new();
        for at in &lineage.types {
            let Some(written) = evaluator.library_supertypes(at) else {
                return true;
            };
            pending.extend(written);
            // Every enum extends `Enum`, without saying so.
            let mut symbols = evaluator.files[at.file].symbols.iter();
            if symbols.any(|s| s.kind == "enum" && s.name == *at.name) {
                pending.extend(["Comparable".to_string(), "Serializable".to_string()]);
            }
        }
        let mut seen = HashSet::new();
        while let Some(name) = pending.pop() {
            if name == kind {
                return true;
            }
            if !seen.insert(name.clone()) {
                continue;
            }
            match stdlib::jdk_supertypes(&name) {
                Some(above) => pending.extend(above.iter().map(|&s| s.to_string())),
                None => return true,
            }
        }
        false
    }

    /// `x.name` where `x` is a library value.
    fn of_external(&self, evaluator: &Evaluator, kind: &str, exact: bool) -> Receiver {
        let family = self
            .types
            .first()
            .and_then(|t| Family::of(&evaluator.files[t.file].language));
        // A project trait can add methods to any type.
        if family == Some(Family::Rust) && evaluator.trait_adds(kind, &self.name) {
            return Receiver::Unknown;
        }
        // Nothing extends these.
        let sealed = family == Some(Family::Java) && JAVA_FINAL.contains(&kind);
        if exact || sealed || self.types.is_empty() {
            return Receiver::Other;
        }
        // A Rust struct is never another, so only a trait it implements can
        // stand for it.
        if family == Some(Family::Rust) {
            let implemented = self
                .types
                .iter()
                .chain(self.descendants(evaluator))
                .any(|s| evaluator.writes_supertype(s, kind));
            return if implemented {
                Receiver::Unknown
            } else {
                Receiver::Other
            };
        }
        // A value of one of Python's own types can only be an object of a
        // project class that extends it, not of any class with a library base.
        let typed = (family == Some(Family::Python))
            .then(|| PYTHON_TYPES.iter().find(|(own, _)| *own == kind))
            .flatten();
        if let Some(&(own, alias)) = typed {
            return self.of_library(kind, || {
                let mut classes = self.types.iter().chain(self.descendants(evaluator));
                let extends = classes.any(|class| {
                    let lineage = evaluator.lineage(class);
                    let mut written = std::iter::once(class).chain(&lineage.types);
                    written.any(|t| {
                        evaluator.writes_supertype(t, own) || evaluator.writes_supertype(t, alias)
                    })
                });
                if extends {
                    Receiver::Unknown
                } else {
                    Receiver::Other
                }
            });
        }
        // Java's `Object` is every class; a Go value may be of a library
        // interface.
        if family == Some(Family::Go) || family == Some(Family::Java) && kind == "Object" {
            return Receiver::Unknown;
        }
        if family == Some(Family::Java) && stdlib::jdk_supertypes(kind).is_some() {
            return self.of_library(kind, || {
                let mut classes = self.types.iter().chain(self.descendants(evaluator));
                if classes.any(|class| self.may_be_jdk(evaluator, class, kind)) {
                    Receiver::Unknown
                } else {
                    Receiver::Other
                }
            });
        }
        // An abstract type of the library may be what a project type extends.
        let library = *self.library_ancestry.get_or_init(|| {
            let outside = |s: &TypeId| {
                let supers = evaluator.supertypes(s);
                supers.external || supers.unknown
            };
            self.types.iter().any(outside) || self.descendants(evaluator).iter().any(outside)
        });
        if library {
            Receiver::Unknown
        } else {
            Receiver::Other
        }
    }
}

/// The expression recorded for the name at byte `offset`.
fn use_at(evaluator: &Evaluator, file: usize, offset: usize) -> Option<u32> {
    let uses = &evaluator.facts(file).uses;
    let offset = u32::try_from(offset).ok()?;
    let at = uses.binary_search_by_key(&offset, |u| u.0).ok()?;
    Some(uses[at].1)
}

/// Whether a local called `name` holds at `offset`.
fn shadowed(evaluator: &Evaluator, file: usize, offset: usize, name: &str) -> bool {
    scopes_of(evaluator, file, name)
        .any(|(start, end)| (start as usize..end as usize).contains(&offset))
}

/// The scope of the nearest local called `name` around `offset`.
fn holding(evaluator: &Evaluator, file: usize, offset: usize, name: &str) -> Option<(u32, u32)> {
    scopes_of(evaluator, file, name)
        .filter(|&(start, end)| (start as usize..end as usize).contains(&offset))
        .min_by_key(|&(start, end)| end - start)
}

/// Where the locals called `name` hold in `file`.
fn scopes_of<'e>(
    evaluator: &'e Evaluator,
    file: usize,
    name: &'e str,
) -> impl Iterator<Item = (u32, u32)> + 'e {
    let facts = evaluator.facts(file);
    facts.locals.iter().filter_map(move |&(local, start, end)| {
        let named = matches!(
            facts.exprs.get(local as usize),
            Some(TypeExpr::Name(n)) if n == name
        );
        named.then_some((start, end))
    })
}

/// A file's code and where its lines start in it, made once for all its
/// definitions.
struct Masked<'a> {
    text: CodeText<'a>,
    starts: Vec<usize>,
}

impl<'a> Masked<'a> {
    fn new(file: &'a FileSnapshot) -> Self {
        let text = CodeText::new(file);
        let breaks = text.code().match_indices('\n').map(|(at, _)| at + 1);
        let starts = std::iter::once(0).chain(breaks).collect();
        Masked { text, starts }
    }
}

/// The scope a definition declared inside a function is a local of; `None`
/// for any other definition.
fn local_scope<'a>(
    evaluator: &Evaluator<'a>,
    file: usize,
    symbol: &Symbol,
    masked: &mut HashMap<usize, Masked<'a>>,
) -> Option<(u32, u32)> {
    // Most definitions start their line, inside nothing: not worth reading
    // the file's scopes for.
    let written = evaluator.files[file].line(symbol.location.line);
    let indented = written.starts_with([' ', '\t']);
    if !indented && !written.split(symbol.name.as_str()).next()?.contains('{') {
        return None;
    }
    let source: &'a [Arc<FileSnapshot>] = evaluator.files;
    let Masked { text, starts } = masked
        .entry(file)
        .or_insert_with(|| Masked::new(&source[file]));
    let above = symbol.location.line.checked_sub(1)?;
    let before = *starts.get(above)?;
    let end = starts.get(above + 1).copied().unwrap_or(text.code().len());
    let at = before + declared_column(&text.code()[before..end], &symbol.name)?;
    // A function's parameter can share its name: that scope starts on the
    // declaration itself, with no line or block between.
    let encloses = |start: u32| {
        text.code()
            .get(start as usize..at)
            .is_some_and(|between| between.contains(['\n', '{']))
    };
    scopes_of(evaluator, file, &symbol.name)
        .filter(|&(start, end)| (start as usize..end as usize).contains(&at) && encloses(start))
        .min_by_key(|&(start, end)| end - start)
}
