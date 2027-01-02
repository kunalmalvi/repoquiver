//! What type inference reads from one file: the types it declares, the declared
//! and constructed types of its variables and fields, what its functions return,
//! and for each `x.name` what `x` is. Only the file itself is read here; the
//! indexer evaluates the expressions across files (`indexer::symbols::types`).
//!
//! A file is walked once to collect its scopes, bindings and member accesses,
//! and the expressions are written afterwards, when every binding is known.

mod ecmascript;
mod golang;
mod java;
mod python;
mod rust;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use tree_sitter::Node;

use super::tree::Source;
use super::Lang;
use crate::model::{MemberDecl, TypeDecl, TypeExpr, TypeFacts};

/// The position of [`TypeExpr::Local`] in every file's expressions.
pub(super) const LOCAL: u32 = 0;
/// The bindings of one name that are compared.
const MAX_BINDINGS: usize = 8;
/// How far an expression is followed through bindings and chains.
const MAX_DEPTH: u8 = 24;

/// What a grammar says about names and types.
pub(super) trait Language<'t> {
    /// Records what `node` declares or uses, and returns the scope of its
    /// children.
    fn enter(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize;
    /// What a value is.
    fn value(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize, depth: u8) -> u32;
    /// What a written type says, asked through [`Collector::written`].
    fn annotation(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> u32;
    /// Whether a name means the nearest declaration above it, rather than
    /// anything assigned to it anywhere in its scope.
    fn ordered(&self) -> bool {
        true
    }
    /// A name that no scope of the file declares.
    fn free(&self, c: &mut Collector<'_, 't>, name: &str, _scope: usize) -> u32 {
        c.expr(TypeExpr::Name(name.to_string()))
    }
}

/// What a name was given.
#[derive(Clone, Copy)]
pub(super) enum Bind<'t> {
    /// A declared type.
    Type(Node<'t>),
    /// An initial or assigned value.
    Value(Node<'t>),
    /// One element of a collection.
    Item(Node<'t>),
    /// What entering a context manager gives.
    Entered(Node<'t>),
    Ready(u32),
    Unknown,
}

#[derive(Clone, Copy)]
pub(super) struct Binding<'t> {
    /// Where it is declared.
    at: usize,
    bind: Bind<'t>,
    /// Whether it hides a module-level definition of the same name. Imports and
    /// destructuring give the name what it already meant.
    shadows: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ScopeKind {
    Module,
    Class(Rc<str>),
    Function,
    Block,
}

pub(super) struct Scope<'a, 't> {
    pub parent: usize,
    pub kind: ScopeKind,
    start: usize,
    end: usize,
    /// What `this` means here, "" where unknown.
    pub this: Rc<str>,
    names: HashMap<&'a str, Vec<Binding<'t>>>,
    /// Type parameters declared here.
    generics: Vec<&'a str>,
    /// Names declared `global` here.
    globals: Vec<&'a str>,
}

impl Scope<'_, '_> {
    /// Whether the scope declares the name itself.
    pub fn declares(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }
}

/// What a `x.name` access reads its receiver from.
#[derive(Clone, Copy)]
pub(super) enum Receiver<'t> {
    Node(Node<'t>),
    Ready(u32),
    /// A written type, as in a qualified type name.
    Written(Node<'t>),
}

/// Where a function's result comes from.
pub(super) enum Returns<'t> {
    Written(Node<'t>),
    /// The values it returns, with their scopes.
    Values(Vec<(Node<'t>, usize)>),
    /// The values an `async` function returns, wrapped in `Promise<T>`.
    AsyncValues(Vec<(Node<'t>, usize)>),
    Ready(u32),
}

/// What a member or name is filled with once every binding is known.
enum Slot {
    Member(usize),
    Property(usize),
    Name(String),
}

struct Pending<'t> {
    slot: Slot,
    scope: usize,
    returns: Returns<'t>,
}

/// An assignment to a field, such as `self.x = y`.
struct Assigned<'t> {
    owner: String,
    name: String,
    line: u32,
    bind: Bind<'t>,
    scope: usize,
}

pub(super) struct Collector<'a, 't> {
    pub source: &'a Source<'a>,
    pub facts: TypeFacts,
    pub scopes: Vec<Scope<'a, 't>>,
    interned: HashMap<TypeExpr, u32>,
    accesses: Vec<(usize, Receiver<'t>, usize)>,
    pending: Vec<Pending<'t>>,
    assigned: Vec<Assigned<'t>>,
    /// The members declared, by owner and name, and how many there were when
    /// they were collected.
    declared: (usize, HashSet<(String, String)>),
    /// The types that extend or implement something.
    pub extending: HashSet<String>,
    /// How many written types enclose the one being read.
    nesting: u8,
    /// The bindings being written, to stop cycles.
    writing: HashSet<(usize, usize)>,
    written: HashMap<(usize, usize), u32>,
    /// Return values by function scope.
    pub returned: HashMap<usize, Vec<(Node<'t>, usize)>>,
    /// Java's methods by class scope, for calls without a receiver.
    pub implicit: Vec<(usize, &'a str, usize)>,
    /// Java's locals declared with the class they are constructed as: their
    /// scope, name, where they are declared, and the construction.
    pub constructions: Vec<(usize, &'a str, usize, Node<'t>)>,
    /// The names assigned to again, by function scope.
    pub reassigned: HashSet<(usize, &'a str)>,
}

/// Extracts the facts of a file in a language with type inference.
pub(super) fn extract(source: &Source, root: Node) -> TypeFacts {
    let mut facts = match source.lang {
        Lang::Java => collect(source, root, &java::Java),
        Lang::Go => collect(source, root, &golang::Go),
        Lang::Rust => collect(source, root, &rust::Rust),
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
            collect(source, root, &ecmascript::Ecmascript)
        }
        Lang::Python => collect(source, root, &python::Python),
        _ => TypeFacts::default(),
    };
    facts.sort_by_name();
    facts
}

fn collect<'a, 't, L: Language<'t>>(
    source: &'a Source<'a>,
    root: Node<'t>,
    language: &L,
) -> TypeFacts {
    let mut c = Collector {
        source,
        facts: TypeFacts::default(),
        scopes: vec![Scope {
            parent: 0,
            kind: ScopeKind::Module,
            start: 0,
            end: source.text.len(),
            this: "".into(),
            names: HashMap::new(),
            generics: Vec::new(),
            globals: Vec::new(),
        }],
        interned: HashMap::new(),
        accesses: Vec::new(),
        pending: Vec::new(),
        assigned: Vec::new(),
        declared: (0, HashSet::new()),
        extending: HashSet::new(),
        nesting: 0,
        writing: HashSet::new(),
        written: HashMap::new(),
        returned: HashMap::new(),
        implicit: Vec::new(),
        constructions: Vec::new(),
        reassigned: HashSet::new(),
    };
    // The scope of each ancestor's children.
    let mut stack = vec![0];
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        let scope = stack.last().copied().unwrap_or(0);
        // Punctuation and keywords declare nothing, and what a broken part of
        // the file seems to declare cannot be trusted.
        let inner =
            (node.is_named() && !node.is_error()).then(|| language.enter(&mut c, node, scope));
        if let Some(inner) = inner {
            if cursor.goto_first_child() {
                stack.push(inner);
                continue;
            }
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                c.finish(language);
                return c.facts;
            }
            stack.pop();
        }
    }
}

impl<'a, 't> Collector<'a, 't> {
    pub fn text(&self, node: Node) -> &'a str {
        self.source.of(node)
    }

    pub fn field_text(&self, node: Node, field: &str) -> &'a str {
        self.source.text_of(node.child_by_field_name(field))
    }

    pub fn expr(&mut self, expr: TypeExpr) -> u32 {
        if let Some(&id) = self.interned.get(&expr) {
            return id;
        }
        if self.facts.exprs.is_empty() && expr != TypeExpr::Local {
            self.expr(TypeExpr::Local);
        }
        let id = self.facts.exprs.len() as u32;
        self.facts.exprs.push(expr.clone());
        self.interned.insert(expr, id);
        id
    }

    pub fn local(&mut self) -> u32 {
        self.expr(TypeExpr::Local)
    }

    /// What `then` makes of the value, or `Local` without one.
    pub fn or_local<T>(&mut self, value: Option<T>, then: impl FnOnce(&mut Self, T) -> u32) -> u32 {
        match value {
            Some(value) => then(self, value),
            None => self.local(),
        }
    }

    pub fn is_local(&self, id: u32) -> bool {
        matches!(
            self.facts.exprs.get(id as usize),
            None | Some(TypeExpr::Local)
        )
    }

    pub fn named(&mut self, name: &str) -> u32 {
        if name.is_empty() {
            return self.local();
        }
        self.expr(TypeExpr::Named(name.to_string()))
    }

    pub fn builtin(&mut self, name: &str) -> u32 {
        self.expr(TypeExpr::Builtin(name.to_string()))
    }

    pub fn member_of(&mut self, base: u32, name: &str) -> u32 {
        if self.is_local(base) || name.is_empty() {
            return self.local();
        }
        self.expr(TypeExpr::Member(base, name.to_string()))
    }

    pub fn call(&mut self, function: u32) -> u32 {
        if self.is_local(function) {
            return function;
        }
        self.expr(TypeExpr::Call(function))
    }

    pub fn item(&mut self, collection: u32) -> u32 {
        if self.is_local(collection) {
            return collection;
        }
        self.expr(TypeExpr::Item(collection))
    }

    pub fn container(&mut self, kind: &str, element: u32) -> u32 {
        self.expr(TypeExpr::Container(kind.to_string(), element))
    }

    pub fn scope(&mut self, parent: usize, kind: ScopeKind, node: Node) -> usize {
        let this = match &kind {
            ScopeKind::Class(name) => name.clone(),
            _ => self.scopes[parent].this.clone(),
        };
        self.scopes.push(Scope {
            parent,
            kind,
            start: node.start_byte(),
            end: node.end_byte(),
            this,
            names: HashMap::new(),
            generics: Vec::new(),
            globals: Vec::new(),
        });
        self.scopes.len() - 1
    }

    /// Records Python's `global name` in a function.
    pub fn global(&mut self, scope: usize, name: &'a str) {
        self.scopes[scope].globals.push(name);
    }

    pub fn is_global(&self, scope: usize, name: &str) -> bool {
        scope != 0
            && self.scopes[self.function_scope(scope)]
                .globals
                .contains(&name)
    }

    pub fn generic(&mut self, scope: usize, name: &'a str) {
        self.scopes[scope].generics.push(name);
    }

    pub fn is_generic(&self, mut scope: usize, name: &str) -> bool {
        loop {
            if self.scopes[scope].generics.contains(&name) {
                return true;
            }
            if scope == 0 {
                return false;
            }
            scope = self.scopes[scope].parent;
        }
    }

    pub fn bind(&mut self, scope: usize, name: &'a str, at: usize, bind: Bind<'t>) {
        self.bind_as(scope, name, at, bind, true);
    }

    /// Binds a name that keeps the meaning it has outside, such as an import.
    pub fn alias(&mut self, scope: usize, name: &'a str, at: usize, bind: Bind<'t>) {
        self.bind_as(scope, name, at, bind, false);
    }

    fn bind_as(&mut self, scope: usize, name: &'a str, at: usize, bind: Bind<'t>, shadows: bool) {
        if name.is_empty() || name == "_" {
            return;
        }
        let binding = Binding { at, bind, shadows };
        self.scopes[scope]
            .names
            .entry(name)
            .or_default()
            .push(binding);
    }

    /// The innermost class around a scope.
    pub fn owner(&self, mut scope: usize) -> Option<(usize, Rc<str>)> {
        loop {
            if let ScopeKind::Class(name) = &self.scopes[scope].kind {
                return Some((scope, name.clone()));
            }
            if scope == 0 {
                return None;
            }
            scope = self.scopes[scope].parent;
        }
    }

    /// The innermost function scope around a scope.
    pub fn function_scope(&self, mut scope: usize) -> usize {
        while scope != 0 && self.scopes[scope].kind != ScopeKind::Function {
            scope = self.scopes[scope].parent;
        }
        scope
    }

    pub fn declare_type(&mut self, declared: TypeDecl) {
        if !declared.supers.is_empty() {
            self.extending.insert(declared.name.clone());
        }
        self.facts.types.push(declared);
    }

    pub fn declare_member(&mut self, owner: &str, name: &str, node: Node, value: u32) -> usize {
        self.facts.members.push(MemberDecl {
            owner: owner.to_string(),
            name: name.to_string(),
            line: line(node),
            value,
            assigned: false,
            is_static: false,
        });
        self.facts.members.len() - 1
    }

    /// Marks a member as the type's own, not its values'.
    pub fn make_static(&mut self, member: usize) {
        if let Some(found) = self.facts.members.get_mut(member) {
            found.is_static = true;
        }
    }

    /// Declares a method whose result is written once every binding is known.
    pub fn declare_method(
        &mut self,
        owner: &str,
        name: &str,
        node: Node,
        scope: usize,
        returns: Returns<'t>,
    ) -> usize {
        let value = self.local();
        let at = self.declare_member(owner, name, node, value);
        self.pending.push(Pending {
            slot: Slot::Member(at),
            scope,
            returns,
        });
        at
    }

    /// Declares a property/getter whose value is inferred from its body's return
    /// expressions once every binding is known.
    pub fn declare_property(
        &mut self,
        owner: &str,
        name: &str,
        node: Node,
        scope: usize,
        returns: Returns<'t>,
    ) -> usize {
        let value = self.local();
        let at = self.declare_member(owner, name, node, value);
        self.pending.push(Pending {
            slot: Slot::Property(at),
            scope,
            returns,
        });
        at
    }

    /// Records a module-level function and what it returns.
    pub fn declare_function(&mut self, name: &str, scope: usize, returns: Returns<'t>) {
        self.pending.push(Pending {
            slot: Slot::Name(name.to_string()),
            scope,
            returns,
        });
    }

    pub fn declare_name(&mut self, name: &str, value: u32) {
        if !name.is_empty() && !self.is_local(value) {
            self.facts.names.push((name.to_string(), value));
        }
    }

    /// Records `self.name = …` or the like, for the field's type.
    pub fn assign_field(
        &mut self,
        owner: &str,
        name: &str,
        node: Node,
        bind: Bind<'t>,
        scope: usize,
    ) {
        self.assigned.push(Assigned {
            owner: owner.to_string(),
            name: name.to_string(),
            line: line(node),
            bind,
            scope,
        });
    }

    /// Records that the name at `name` declares a local, and so uses nothing.
    pub fn local_name(&mut self, name: Node, scope: usize) {
        if scope != 0 {
            let not = self.expr(TypeExpr::NotAName);
            self.access(name, Receiver::Ready(not), scope);
        }
    }

    /// Records that the name at `name` declares a method or property.
    pub fn declaration(&mut self, name: Node, scope: usize) {
        let declaration = self.expr(TypeExpr::Declaration);
        self.access(name, Receiver::Ready(declaration), scope);
    }

    /// Records that the name at `name` is accessed on `receiver`.
    pub fn access(&mut self, name: Node, receiver: Receiver<'t>, scope: usize) {
        self.accesses.push((name.start_byte(), receiver, scope));
    }

    /// Records a `return` value of the function around `scope`.
    pub fn returns(&mut self, value: Node<'t>, scope: usize) {
        let function = self.function_scope(scope);
        self.returned
            .entry(function)
            .or_default()
            .push((value, scope));
    }

    /// What a written type says. A generated file can nest types deeper than
    /// the stack holds.
    pub fn written<L: Language<'t>>(&mut self, language: &L, node: Node<'t>, scope: usize) -> u32 {
        if self.nesting >= MAX_DEPTH {
            return LOCAL;
        }
        self.nesting += 1;
        let found = language.annotation(self, node, scope);
        self.nesting -= 1;
        found
    }

    /// What `name` means at byte `at` in a scope.
    pub fn name<L: Language<'t>>(
        &mut self,
        language: &L,
        name: &str,
        scope: usize,
        at: usize,
        depth: u8,
    ) -> u32 {
        if depth >= MAX_DEPTH {
            return self.local();
        }
        let mut current = scope;
        loop {
            // A class's names are not in scope in its methods, except in Java,
            // whose language looks for them itself.
            if current != 0 && self.scopes[current].names.contains_key(name) {
                let found = &self.scopes[current].names[name];
                let chosen: Vec<Binding<'t>> = if language.ordered() {
                    let before = found.iter().rev().find(|b| b.at <= at).copied();
                    before.into_iter().collect()
                } else {
                    // A name assigned very often is not told apart anyway, and
                    // copying all its bindings for each use would be quadratic.
                    found.iter().take(MAX_BINDINGS + 1).copied().collect()
                };
                if !chosen.is_empty() {
                    return self.agreed(language, &chosen, current, depth);
                }
            }
            if current == 0 {
                return language.free(self, name, scope);
            }
            current = self.scopes[current].parent;
        }
    }

    /// What several bindings of a name give it, when they give the same.
    fn agreed<L: Language<'t>>(
        &mut self,
        language: &L,
        bindings: &[Binding<'t>],
        scope: usize,
        depth: u8,
    ) -> u32 {
        // A declared type holds for every later assignment.
        let typed = bindings.iter().find(|b| matches!(b.bind, Bind::Type(_)));
        if let Some(binding) = typed {
            return self.write(language, binding.bind, scope, binding.at, depth);
        }
        if bindings.len() > MAX_BINDINGS {
            return self.local();
        }
        let mut found = None;
        for binding in bindings {
            // `x = None` before `x = Foo()` says nothing of the type.
            if let Bind::Value(node) = binding.bind {
                if matches!(node.kind(), "none" | "null" | "nil" | "undefined") {
                    continue;
                }
            }
            let next = self.write(language, binding.bind, scope, binding.at, depth);
            if found.is_some_and(|f| f != next) {
                return self.local();
            }
            found = Some(next);
        }
        found.unwrap_or_else(|| self.local())
    }

    fn write<L: Language<'t>>(
        &mut self,
        language: &L,
        bind: Bind<'t>,
        scope: usize,
        at: usize,
        depth: u8,
    ) -> u32 {
        let key = (scope, at);
        if let Some(&id) = self.written.get(&key) {
            return id;
        }
        let node = match bind {
            Bind::Type(node) | Bind::Value(node) | Bind::Item(node) | Bind::Entered(node) => node,
            Bind::Ready(id) => return id,
            Bind::Unknown => return self.local(),
        };
        let key_node = (scope, node.id());
        if !self.writing.insert(key_node) {
            return self.local();
        }
        let id = match bind {
            Bind::Type(node) => self.written(language, node, scope),
            Bind::Value(node) => language.value(self, node, scope, depth + 1),
            Bind::Item(node) => {
                let collection = language.value(self, node, scope, depth + 1);
                self.item(collection)
            }
            Bind::Entered(node) => {
                let manager = language.value(self, node, scope, depth + 1);
                let enter = self.member_of(manager, "__enter__");
                self.call(enter)
            }
            Bind::Ready(_) | Bind::Unknown => self.local(),
        };
        self.writing.remove(&key_node);
        self.written.insert(key, id);
        id
    }

    /// The expression for what a function returns.
    fn result<L: Language<'t>>(
        &mut self,
        language: &L,
        returns: &Returns<'t>,
        scope: usize,
    ) -> u32 {
        let infer_values = |this: &mut Self, values: &[(Node<'t>, usize)]| {
            let mut found = None;
            for &(node, at) in values.iter().take(8) {
                if matches!(node.kind(), "none" | "null" | "nil" | "undefined") {
                    continue;
                }
                let next = language.value(this, node, at, 0);
                if found.is_some_and(|f| f != next) {
                    return this.local();
                }
                found = Some(next);
            }
            found.unwrap_or_else(|| this.local())
        };
        match returns {
            Returns::Written(node) => self.written(language, *node, scope),
            Returns::Ready(id) => *id,
            Returns::Values(values) => infer_values(self, values),
            Returns::AsyncValues(values) => {
                let inner = infer_values(self, values);
                if self.is_local(inner) {
                    self.local()
                } else {
                    self.container("Promise", inner)
                }
            }
        }
    }

    /// A local never assigned again holds exactly what it was constructed as,
    /// not just something of its declared type.
    fn finish_constructions(&mut self) {
        for (scope, name, at, value) in std::mem::take(&mut self.constructions) {
            if self
                .reassigned
                .contains(&(self.function_scope(scope), name))
            {
                continue;
            }
            let bindings = self.scopes[scope].names.get_mut(name);
            for binding in bindings.into_iter().flatten().filter(|b| b.at == at) {
                binding.bind = Bind::Value(value);
            }
        }
    }

    fn finish<L: Language<'t>>(&mut self, language: &L) {
        self.finish_constructions();
        // Calls in a class body without a receiver: `name()` is `this.name()`
        // when the class or one around it declares the method.
        for (offset, name, scope) in std::mem::take(&mut self.implicit) {
            let receiver = self.implicit_receiver(name, scope);
            if let Some(receiver) = receiver {
                self.accesses
                    .push((offset, Receiver::Ready(receiver), scope));
            }
        }
        for Pending {
            slot,
            scope,
            mut returns,
        } in std::mem::take(&mut self.pending)
        {
            match &mut returns {
                Returns::Values(values) | Returns::AsyncValues(values) if values.is_empty() => {
                    values.extend(self.returned.get(&scope).into_iter().flatten().copied());
                }
                _ => {}
            }
            let result = self.result(language, &returns, scope);
            match slot {
                Slot::Member(at) => {
                    self.facts.members[at].value = self.expr(TypeExpr::Function(result));
                }
                Slot::Property(at) => {
                    self.facts.members[at].value = result;
                }
                Slot::Name(name) => {
                    let value = self.expr(TypeExpr::Function(result));
                    self.declare_name(&name, value);
                }
            }
        }
        self.finish_fields(language);
        self.finish_names(language);
        let mut uses = Vec::with_capacity(self.accesses.len());
        for (offset, receiver, scope) in std::mem::take(&mut self.accesses) {
            let id = match receiver {
                Receiver::Node(node) => language.value(self, node, scope, 0),
                Receiver::Written(node) => self.written(language, node, scope),
                Receiver::Ready(id) => id,
            };
            if !self.is_local(id) {
                uses.push((offset as u32, id));
            }
        }
        uses.sort_unstable();
        uses.dedup_by_key(|u| u.0);
        self.facts.uses = uses;
        self.finish_locals();
    }

    /// What a Java call without a receiver is called on: the innermost class
    /// that declares the method, or, where one only inherits it, that class and
    /// else whatever the call means around it.
    fn implicit_receiver(&mut self, name: &str, scope: usize) -> Option<u32> {
        let (mut class, _) = self.owner(scope)?;
        // A generated class can declare and call very many methods.
        if self.declared.0 != self.facts.members.len() {
            let members = self.facts.members.iter();
            self.declared = (
                self.facts.members.len(),
                members.map(|m| (m.owner.clone(), m.name.clone())).collect(),
            );
        }
        // Classes that inherit, from the innermost out.
        let mut inheriting = Vec::new();
        let mut found = None;
        loop {
            if let ScopeKind::Class(owner) = self.scopes[class].kind.clone() {
                let key = (owner.to_string(), name.to_string());
                if self.declared.1.contains(&key) {
                    found = Some(self.expr(TypeExpr::SelfType(owner.to_string())));
                    break;
                }
                if self.extending.contains(&*owner) {
                    inheriting.push(owner.to_string());
                }
            }
            match self.owner(self.scopes[class].parent) {
                Some((outer, _)) if outer != class => class = outer,
                _ => break,
            }
        }
        if found.is_none() {
            let imported = self
                .facts
                .names
                .iter()
                .any(|(n, _)| n == name || n == "static.*");
            if imported {
                return None;
            }
            let outermost = inheriting.pop()?;
            found = Some(self.expr(TypeExpr::SelfType(outermost)));
        }
        inheriting.into_iter().rev().fold(found, |outer, owner| {
            outer.map(|outer| self.expr(TypeExpr::Implicit(owner, outer)))
        })
    }

    /// Gives each assigned field the type its assignments agree on, where the
    /// class does not declare one.
    fn finish_fields<L: Language<'t>>(&mut self, language: &L) {
        let declared: HashSet<(String, String)> = self
            .facts
            .members
            .iter()
            .filter(|m| !self.is_local(m.value))
            .map(|m| (m.owner.clone(), m.name.clone()))
            .collect();
        let mut found: Vec<(String, String, u32, Option<u32>)> = Vec::new();
        let mut positions: HashMap<(String, String), usize> = HashMap::new();
        for assigned in std::mem::take(&mut self.assigned) {
            let key = (assigned.owner.clone(), assigned.name.clone());
            if declared.contains(&key) {
                continue;
            }
            let value = match assigned.bind {
                Bind::Value(node)
                    if matches!(node.kind(), "none" | "null" | "nil" | "undefined") =>
                {
                    None
                }
                bind => {
                    let node_at = match bind {
                        Bind::Type(n) | Bind::Value(n) | Bind::Item(n) | Bind::Entered(n) => {
                            n.start_byte()
                        }
                        Bind::Ready(_) | Bind::Unknown => 0,
                    };
                    Some(self.write(language, bind, assigned.scope, node_at, 0))
                }
            };
            match positions.get(&key) {
                Some(&at) => {
                    let known = &mut found[at].3;
                    *known = match (*known, value) {
                        (None, next) => next,
                        (before, None) => before,
                        (Some(a), Some(b)) if a == b => Some(a),
                        _ => Some(self.local()),
                    };
                }
                None => {
                    positions.insert(key, found.len());
                    found.push((assigned.owner, assigned.name, assigned.line, value));
                }
            }
        }
        for (owner, name, line, value) in found {
            let value = value.unwrap_or_else(|| self.local());
            self.facts.members.push(MemberDecl {
                owner,
                name,
                line,
                value,
                assigned: true,
                is_static: false,
            });
        }
    }

    /// Writes the module-level bindings into the facts.
    fn finish_names<L: Language<'t>>(&mut self, language: &L) {
        let mut names: Vec<(&str, Vec<Binding<'t>>)> = self.scopes[0]
            .names
            .iter()
            .map(|(&name, bindings)| (name, bindings.clone()))
            .collect();
        // The order of a hash map would differ between runs.
        names.sort_unstable_by_key(|(name, _)| *name);
        for (name, bindings) in names {
            let value = self.agreed(language, &bindings, 0, 0);
            // A declared name of unknown type still hides what else the name
            // could mean.
            self.facts.names.push((name.to_string(), value));
        }
    }

    /// The names bound inside functions and blocks, with where they hide what
    /// the name means at the top of the file.
    fn finish_locals(&mut self) {
        let ordered = self.source.lang != Lang::Python
            && !matches!(
                self.source.lang,
                Lang::JavaScript | Lang::TypeScript | Lang::Tsx
            );
        let mut locals = Vec::new();
        for scope in self.scopes.iter().skip(1) {
            if matches!(scope.kind, ScopeKind::Class(_)) {
                continue;
            }
            for (&name, bindings) in &scope.names {
                if bindings.iter().all(|b| b.shadows) {
                    let from = bindings.iter().map(|b| b.at).min().unwrap_or(scope.start);
                    let start = if ordered { from } else { scope.start };
                    locals.push((name, start as u32, scope.end as u32));
                }
            }
        }
        locals.sort_unstable();
        self.facts.locals = locals
            .into_iter()
            .map(|(name, start, end)| (self.expr(TypeExpr::Name(name.to_string())), start, end))
            .collect();
    }
}

/// The 1-based line a node starts on.
pub(super) fn line(node: Node) -> u32 {
    node.start_position().row as u32 + 1
}

/// The named children of a node.
pub(super) fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

/// The first named child of one of these kinds.
pub(super) fn child_of<'t>(node: Node<'t>, kinds: &[&str]) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    let found = node
        .named_children(&mut cursor)
        .find(|c| kinds.contains(&c.kind()));
    found
}

#[cfg(test)]
mod tests {
    use crate::parser::parse_source;

    /// Types nest without brackets, so no nesting limit of the parser's stops
    /// them, and reading them must not overflow the stack.
    #[test]
    fn deeply_nested_types_are_read() {
        let deep = [
            (
                "a.ts",
                format!("let x: A{} = y; x.f();", "[]".repeat(50_000)),
            ),
            (
                "a.go",
                format!(
                    "package p\nvar x {}T\nfunc f() {{ x.F() }}",
                    "*".repeat(50_000)
                ),
            ),
            (
                "a.rs",
                format!("fn f(x: {}T) {{ x.f() }}", "&".repeat(50_000)),
            ),
            (
                "a.java",
                format!(
                    "class A {{ int{} x; void f() {{ x.f(); }} }}",
                    "[]".repeat(50_000)
                ),
            ),
            ("a.py", format!("x: {}T = y\nx.f()", "T | ".repeat(20_000))),
        ];
        for (path, code) in deep {
            let parsed = parse_source(path, code.as_bytes()).unwrap();
            let _ = parsed.facts;
        }
    }
}
