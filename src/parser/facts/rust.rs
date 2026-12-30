//! Facts from Rust's grammar. Macro invocations are token trees, where simple
//! chains such as `self.field.name` are still read.

use tree_sitter::Node;

use super::{child_of, children, line, Bind, Collector, Language, Receiver, Returns, ScopeKind};
use crate::model::{TypeDecl, TypeExpr};

pub(super) struct Rust;

/// Wrappers whose value's methods are called through them.
const WRAPPERS: [&str; 10] = [
    "Arc", "Box", "Cell", "Cow", "Mutex", "Rc", "RefCell", "RwLock", "Option", "Result",
];
/// Collections whose first argument is what iterating them gives. A map
/// yields pairs.
const COLLECTIONS: [&str; 6] = [
    "BTreeSet",
    "BinaryHeap",
    "HashSet",
    "LinkedList",
    "Vec",
    "VecDeque",
];

impl<'t> Language<'t> for Rust {
    fn enter(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        match node.kind() {
            "use_declaration" => {
                if let Some(argument) = node.child_by_field_name("argument") {
                    let known = c.facts.stars.len();
                    use_tree(c, argument, scope);
                    // In an inline module, `super` is mostly this file.
                    if inline_module(node) {
                        let mut at = 0;
                        c.facts.stars.retain(|star| {
                            at += 1;
                            at <= known || star.split("::").next() != Some("super")
                        });
                    }
                }
                scope
            }
            "mod_item" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let not = c.expr(TypeExpr::NotAName);
                    c.access(name, Receiver::Ready(not), scope);
                }
                // An inline module's name is bound here.
                if node.child_by_field_name("body").is_some() {
                    let name = c.field_text(node, "name");
                    c.facts.names.push((name.to_string(), super::LOCAL));
                    c.local();
                }
                scope
            }
            "struct_item" | "enum_item" | "union_item" => self.data_type(c, node, scope),
            "trait_item" => self.trait_item(c, node, scope),
            "impl_item" => self.impl_item(c, node, scope),
            "function_item" | "function_signature_item" => self.function(c, node, scope),
            "type_item" => {
                let name = c.field_text(node, "name");
                let inner = c.scope(scope, ScopeKind::Block, node);
                type_parameters(c, node, inner);
                if let Some(kind) = node.child_by_field_name("type") {
                    let value = c.written(self, kind, inner);
                    if !c.is_local(value) {
                        c.declare_type(TypeDecl {
                            name: name.to_string(),
                            line: line(node),
                            supers: vec![value],
                            ..TypeDecl::default()
                        });
                    }
                }
                scope
            }
            "const_item" | "static_item" => {
                if let (Some(name), Some(kind)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("type"),
                ) {
                    c.alias(scope, c.text(name), 0, Bind::Type(kind));
                }
                scope
            }
            "let_declaration" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let kind = node.child_by_field_name("type");
                    let value = node.child_by_field_name("value");
                    let bind = kind
                        .map(Bind::Type)
                        .or(value.map(Bind::Value))
                        .unwrap_or(Bind::Unknown);
                    // A variable holds from the end of its statement: in
                    // `let x = x.step();` the value's `x` is the one before.
                    Rust::pattern(c, pattern, bind, value, scope, node.end_byte());
                }
                scope
            }
            "let_condition" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let value = node.child_by_field_name("value");
                    let bind = value.map_or(Bind::Unknown, Bind::Value);
                    Rust::pattern(c, pattern, bind, value, scope, node.end_byte());
                }
                scope
            }
            "for_expression" => {
                let inner = c.scope(scope, ScopeKind::Block, node);
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let bind = node
                        .child_by_field_name("value")
                        .map_or(Bind::Unknown, Bind::Item);
                    Rust::pattern(c, pattern, bind, None, inner, pattern.start_byte());
                }
                inner
            }
            "match_arm" => {
                let inner = c.scope(scope, ScopeKind::Block, node);
                let matched = node
                    .parent()
                    .and_then(|b| b.parent())
                    .and_then(|m| m.child_by_field_name("value"));
                let pattern = node.child_by_field_name("pattern");
                if let Some(pattern) = pattern.and_then(|p| p.named_child(0)) {
                    let bind = matched.map_or(Bind::Unknown, Bind::Value);
                    Rust::pattern(c, pattern, bind, matched, inner, pattern.start_byte());
                }
                inner
            }
            "closure_expression" => {
                let inner = c.scope(scope, ScopeKind::Function, node);
                if let Some(parameters) = node.child_by_field_name("parameters") {
                    for parameter in children(parameters) {
                        let (pattern, bind) = match parameter.kind() {
                            "parameter" => (
                                parameter.child_by_field_name("pattern"),
                                parameter
                                    .child_by_field_name("type")
                                    .map_or(Bind::Unknown, Bind::Type),
                            ),
                            _ => (Some(parameter), Bind::Unknown),
                        };
                        if let Some(pattern) = pattern {
                            Rust::pattern(c, pattern, bind, None, inner, pattern.start_byte());
                        }
                    }
                }
                inner
            }
            "block" => c.scope(scope, ScopeKind::Block, node),
            "return_expression" => scope,
            "macro_invocation" => {
                if let Some(tokens) = child_of(node, &["token_tree"]) {
                    self.tokens(c, tokens, scope);
                }
                // Read above; its children are tokens.
                scope
            }
            "field_expression" => {
                if let (Some(value), Some(name)) = (
                    node.child_by_field_name("value"),
                    node.child_by_field_name("field"),
                ) {
                    c.access(name, Receiver::Node(value), scope);
                }
                scope
            }
            "extern_crate_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let local = node.child_by_field_name("alias").unwrap_or(name);
                    let value = TypeExpr::Import(c.text(name).to_string(), String::new());
                    let value = c.expr(value);
                    c.declare_name(c.text(local), value);
                }
                scope
            }
            // Paths in `use` are read with their prefixes.
            "scoped_identifier" | "scoped_type_identifier" if !in_use(node) => {
                if let (Some(path), Some(name)) = (
                    node.child_by_field_name("path"),
                    node.child_by_field_name("name"),
                ) {
                    c.access(name, Receiver::Node(path), scope);
                }
                scope
            }
            "field_initializer" => {
                let literal = node.parent().and_then(|p| p.parent());
                let name = literal.and_then(|l| l.child_by_field_name("name"));
                if let (Some(name), Some(field)) = (name, node.child_by_field_name("field")) {
                    c.access(field, Receiver::Written(name), scope);
                }
                scope
            }
            _ => scope,
        }
    }

    fn value(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize, depth: u8) -> u32 {
        if depth >= super::MAX_DEPTH {
            return c.local();
        }
        let next = depth + 1;
        let field = |c: &mut Collector<'_, 't>, name: &str| match node.child_by_field_name(name) {
            Some(n) => self.value(c, n, scope, next),
            None => c.local(),
        };
        let child = |c: &mut Collector<'_, 't>| {
            let found = node.named_child(node.named_child_count().saturating_sub(1));
            match found {
                Some(n) => self.value(c, n, scope, next),
                None => c.local(),
            }
        };
        match node.kind() {
            "identifier" | "type_identifier" | "shorthand_field_identifier" => {
                let name = c.text(node);
                match name {
                    "Self" => self.this(c, scope, true),
                    _ => c.name(self, name, scope, node.start_byte(), depth),
                }
            }
            "self" => self.this(c, scope, false),
            "field_expression" => {
                let base = field(c, "value");
                let name = c.field_text(node, "field");
                c.member_of(base, name)
            }
            "scoped_identifier" | "scoped_type_identifier" => {
                let name = c.field_text(node, "name");
                let Some(path) = node.child_by_field_name("path") else {
                    return c.expr(TypeExpr::Name(name.to_string()));
                };
                let base = match path.kind() {
                    "crate" | "super" | "self" => {
                        c.expr(TypeExpr::Import(c.text(path).to_string(), String::new()))
                    }
                    "bracketed_type" => {
                        c.or_local(
                            // `<T as Trait>::name`
                            child_of(path, &["qualified_type"])
                                .and_then(|q| q.child_by_field_name("type")),
                            |c, t| self.value(c, t, scope, next),
                        )
                    }
                    "scoped_identifier" if starts_at_root(c, path) => {
                        c.expr(TypeExpr::Import(c.text(path).to_string(), String::new()))
                    }
                    _ => self.value(c, path, scope, next),
                };
                c.member_of(base, name)
            }
            "call_expression" => {
                let function = field(c, "function");
                c.call(function)
            }
            "generic_function" => field(c, "function"),
            "generic_type_with_turbofish" | "generic_type" => field(c, "type"),
            "struct_expression" => {
                let Some(name) = node.child_by_field_name("name") else {
                    return c.local();
                };
                let kind = c.written(self, name, scope);
                match c.facts.exprs.get(kind as usize) {
                    Some(TypeExpr::Named(name)) => {
                        let name = name.clone();
                        c.expr(TypeExpr::New(name))
                    }
                    _ => kind,
                }
            }
            "reference_expression" => field(c, "value"),
            "parenthesized_expression" | "unsafe_block" => child(c),
            "unary_expression" => child(c),
            "try_expression" => {
                let inner = child(c);
                c.item(inner)
            }
            "await_expression" => child(c),
            "type_cast_expression" => c.or_local(node.child_by_field_name("type"), |c, t| {
                c.written(self, t, scope)
            }),
            "index_expression" => {
                let base = node.named_child(0);
                let base = c.or_local(base, |c, n| self.value(c, n, scope, next));
                // A range gives a slice of the collection.
                let range = node.named_child(1);
                if range.is_some_and(|i| i.kind() == "range_expression") {
                    base
                } else {
                    c.item(base)
                }
            }
            "macro_invocation" => match c.field_text(node, "macro") {
                "vec" => {
                    let element = c.local();
                    c.container("Vec", element)
                }
                "format" => c.builtin("String"),
                _ => c.local(),
            },
            "string_literal" | "raw_string_literal" => c.builtin("str"),
            "integer_literal" | "float_literal" | "boolean_literal" | "char_literal" => {
                c.builtin("primitive")
            }
            "array_expression" => {
                let element = c.local();
                c.container("slice", element)
            }
            _ => c.local(),
        }
    }

    fn annotation(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> u32 {
        match node.kind() {
            "type_identifier" | "identifier" => {
                let name = c.text(node);
                if name == "Self" {
                    self.this(c, scope, false)
                } else if c.is_generic(scope, name) {
                    c.local()
                } else {
                    c.named(name)
                }
            }
            "scoped_type_identifier" | "scoped_identifier" => {
                let name: String = c.text(node).split_whitespace().collect();
                if name.starts_with("Self::") {
                    return c.local();
                }
                c.named(&name.replace("::", "."))
            }
            "reference_type" | "pointer_type" => c
                .or_local(node.child_by_field_name("type"), |c, t| {
                    c.written(self, t, scope)
                }),
            "generic_type" => self.generic(c, node, scope),
            "primitive_type" => c.builtin(c.text(node)),
            "array_type" => {
                let element = c.or_local(node.child_by_field_name("element"), |c, t| {
                    c.written(self, t, scope)
                });
                c.container("slice", element)
            }
            "dynamic_type" | "abstract_type" => c
                .or_local(node.child_by_field_name("trait"), |c, t| {
                    c.written(self, t, scope)
                }),
            "bounded_type" => c.or_local(node.named_child(0), |c, t| c.written(self, t, scope)),
            "function_type" => {
                let result = c.or_local(node.child_by_field_name("return_type"), |c, t| {
                    c.written(self, t, scope)
                });
                c.expr(TypeExpr::Function(result))
            }
            _ => c.local(),
        }
    }
}

impl Rust {
    fn this(&self, c: &mut Collector, scope: usize, class: bool) -> u32 {
        let this = c.scopes[scope].this.clone();
        if this.is_empty() || &*this == "*" {
            return c.local();
        }
        let name = this.to_string();
        c.expr(if class {
            TypeExpr::SelfClass(name)
        } else {
            TypeExpr::SelfType(name)
        })
    }

    fn generic<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> u32 {
        let Some(base) = node.child_by_field_name("type") else {
            return c.local();
        };
        let name = c.text(base);
        let simple = name.rsplit("::").next().unwrap_or(name);
        let arguments: Vec<Node> = node
            .child_by_field_name("type_arguments")
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .filter(|a| a.kind() != "lifetime")
            .collect();
        if WRAPPERS.contains(&simple) || COLLECTIONS.contains(&simple) {
            let element = c.or_local(arguments.first().copied(), |c, a| c.written(self, a, scope));
            c.container(simple, element)
        } else {
            c.written(self, base, scope)
        }
    }

    /// Binds the names of a pattern.
    fn pattern<'t>(
        c: &mut Collector<'_, 't>,
        mut pattern: Node<'t>,
        bind: Bind<'t>,
        value: Option<Node<'t>>,
        scope: usize,
        at: usize,
    ) {
        while matches!(
            pattern.kind(),
            "mut_pattern" | "ref_pattern" | "reference_pattern"
        ) {
            let last = pattern.named_child_count().saturating_sub(1);
            match pattern.named_child(last) {
                Some(inner) => pattern = inner,
                None => return,
            }
        }
        match pattern.kind() {
            "identifier" => {
                if binds(c.text(pattern)) {
                    c.local_name(pattern, scope);
                    c.bind(scope, c.text(pattern), at, bind);
                }
            }
            // `Some(x)` and `Ok(x)` hold what the value wraps.
            "tuple_struct_pattern" => {
                let wrapper = c.field_text(pattern, "type");
                let parts: Vec<Node> = children(pattern)
                    .into_iter()
                    .filter(|p| Some(*p) != pattern.child_by_field_name("type"))
                    .collect();
                if let [only] = parts[..] {
                    let bind = match (wrapper, value) {
                        ("Some" | "Ok", Some(value)) => Bind::Item(value),
                        _ => Bind::Unknown,
                    };
                    Rust::pattern(c, only, bind, None, scope, at);
                } else {
                    for part in parts {
                        Rust::pattern(c, part, Bind::Unknown, None, scope, at);
                    }
                }
            }
            _ => {
                // Struct, tuple, and slice patterns bind names of unknown type.
                let path = pattern.child_by_field_name("type");
                let mut pending = children(pattern);
                pending.retain(|p| Some(*p) != path);
                while let Some(part) = pending.pop() {
                    match part.kind() {
                        "identifier" if !binds(c.text(part)) => {}
                        "identifier" => {
                            c.local_name(part, scope);
                            c.bind(scope, c.text(part), at, Bind::Unknown);
                        }
                        // `Foo { name }` names the field too.
                        "shorthand_field_identifier" => {
                            c.bind(scope, c.text(part), at, Bind::Unknown);
                        }
                        "type_identifier" | "scoped_identifier" | "scoped_type_identifier" => {}
                        "field_pattern" => {
                            if let Some(inner) = part.child_by_field_name("pattern") {
                                pending.push(inner);
                            } else {
                                pending.extend(children(part));
                            }
                        }
                        _ => pending.extend(children(part)),
                    }
                }
            }
        }
    }

    fn data_type<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let Some(name) = node.child_by_field_name("name") else {
            return scope;
        };
        let name = c.text(name);
        let inner = c.scope(scope, ScopeKind::Block, node);
        type_parameters(c, node, inner);
        c.declare_type(TypeDecl {
            name: name.to_string(),
            line: line(node),
            ..TypeDecl::default()
        });
        let Some(body) = node.child_by_field_name("body") else {
            return inner;
        };
        match body.kind() {
            "field_declaration_list" => {
                for field in children(body) {
                    if let (Some(field_name), Some(kind)) = (
                        field.child_by_field_name("name"),
                        field.child_by_field_name("type"),
                    ) {
                        let value = c.written(self, kind, inner);
                        c.declare_member(name, c.text(field_name), field, value);
                    }
                }
            }
            "ordered_field_declaration_list" => {
                let mut cursor = body.walk();
                let types: Vec<Node> = body.children_by_field_name("type", &mut cursor).collect();
                for (at, kind) in types.into_iter().enumerate() {
                    let value = c.written(self, kind, inner);
                    c.declare_member(name, &at.to_string(), kind, value);
                }
            }
            "enum_variant_list" => {
                for variant in children(body) {
                    let Some(variant_name) = variant.child_by_field_name("name") else {
                        continue;
                    };
                    // A variant, or the function that builds it, gives the enum.
                    let value = c.expr(TypeExpr::SelfType(name.to_string()));
                    let value = if variant.child_by_field_name("body").is_some() {
                        c.expr(TypeExpr::Function(value))
                    } else {
                        value
                    };
                    c.declare_member(name, c.text(variant_name), variant, value);
                }
            }
            _ => {}
        }
        inner
    }

    fn trait_item<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let Some(name) = node.child_by_field_name("name") else {
            return scope;
        };
        let name = c.text(name);
        let inner = c.scope(scope, ScopeKind::Class(name.into()), node);
        type_parameters(c, node, inner);
        let bounds = node.child_by_field_name("bounds").map(children);
        let supers = bounds
            .unwrap_or_default()
            .into_iter()
            .filter(|b| b.kind() != "lifetime")
            .map(|b| c.written(self, b, inner))
            .filter(|&id| id != super::LOCAL)
            .collect();
        c.declare_type(TypeDecl {
            name: name.to_string(),
            line: line(node),
            interface: true,
            supers,
            ..TypeDecl::default()
        });
        inner
    }

    fn impl_item<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let Some(mut kind) = node.child_by_field_name("type") else {
            return scope;
        };
        while matches!(kind.kind(), "generic_type" | "reference_type") {
            match kind.child_by_field_name("type") {
                Some(inner) => kind = inner,
                None => break,
            }
        }
        let mut name = c.text(kind);
        name = name.rsplit("::").next().unwrap_or(name);
        // `impl<T> Trait for T` implements it for every type.
        let parameters = node.child_by_field_name("type_parameters");
        let universal = parameters.is_some_and(|p| {
            children(p).into_iter().any(|param| {
                let declared = child_of(param, &["type_identifier"])
                    .or_else(|| param.child_by_field_name("name"));
                declared.is_some_and(|d| c.text(d) == name)
            })
        });
        if universal {
            name = "*";
        }
        let inner = c.scope(scope, ScopeKind::Class(name.into()), node);
        type_parameters(c, node, inner);
        let implemented = node.child_by_field_name("trait");
        if let Some(implemented) = implemented {
            let written = c.written(self, implemented, inner);
            let trait_name = c.text(implemented).rsplit("::").next().unwrap_or_default();
            c.declare_type(TypeDecl {
                name: name.to_string(),
                line: line(node),
                supers: vec![written],
                extension: true,
                // Its target's methods are called through it.
                open: trait_name.starts_with("Deref"),
                ..TypeDecl::default()
            });
        }
        inner
    }

    fn function<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let name = c.field_text(node, "name");
        let inner = c.scope(scope, ScopeKind::Function, node);
        type_parameters(c, node, inner);
        let result = node
            .child_by_field_name("return_type")
            .map(Returns::Written)
            .unwrap_or(Returns::Ready(0));
        match &c.scopes[scope].kind {
            ScopeKind::Class(owner) => {
                let owner = owner.clone();
                c.declare_method(&owner, name, node, inner, result);
            }
            // A function inside another is not the module's.
            ScopeKind::Function | ScopeKind::Block if scope != 0 => {
                // An item is in scope in the whole block, above it too.
                let block = c.scopes[scope].start;
                c.bind(scope, name, block, Bind::Unknown);
            }
            _ => c.declare_function(name, inner, result),
        }
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in children(parameters) {
                if parameter.kind() != "parameter" {
                    continue;
                }
                let Some(pattern) = parameter.child_by_field_name("pattern") else {
                    continue;
                };
                let bind = parameter
                    .child_by_field_name("type")
                    .map_or(Bind::Unknown, Bind::Type);
                Rust::pattern(c, pattern, bind, None, inner, pattern.start_byte());
            }
        }
        inner
    }

    /// Reads chains such as `a.b().c` and `T::name` from a macro's tokens.
    fn tokens<'t>(&self, c: &mut Collector<'_, 't>, tree: Node<'t>, scope: usize) {
        let mut pending = vec![tree];
        while let Some(tree) = pending.pop() {
            let mut cursor = tree.walk();
            let tokens: Vec<Node> = tree.children(&mut cursor).collect();
            // What the chain so far gives, and whether a `.` or `::` follows.
            let mut base: Option<u32> = None;
            let mut separator = None;
            for &token in &tokens {
                match token.kind() {
                    "." | "::" => separator = Some(token.kind()),
                    "identifier" | "self" | "integer_literal" => {
                        let text = c.text(token);
                        let value = match (base, separator.take()) {
                            (Some(base), Some(_)) => {
                                c.access(token, Receiver::Ready(base), scope);
                                c.member_of(base, text)
                            }
                            _ if token.kind() == "self" => self.this(c, scope, false),
                            _ => c.name(self, text, scope, token.start_byte(), 0),
                        };
                        base = Some(value);
                    }
                    "token_tree" => {
                        if c.text(token).starts_with('(') {
                            base = base.map(|b| c.call(b));
                        } else {
                            base = None;
                        }
                        separator = None;
                        pending.push(token);
                    }
                    "?" => base = base.map(|b| c.item(b)),
                    _ => {
                        base = None;
                        separator = None;
                    }
                }
            }
        }
    }
}

/// Whether a path is part of a `use` declaration.
fn in_use(node: Node) -> bool {
    std::iter::successors(node.parent(), |n| n.parent())
        .take_while(|n| !matches!(n.kind(), "block" | "declaration_list" | "source_file"))
        .any(|n| n.kind() == "use_declaration")
}

/// Whether a node is inside `mod name { … }`.
fn inline_module(node: Node) -> bool {
    std::iter::successors(node.parent(), |n| n.parent()).any(|n| n.kind() == "mod_item")
}

/// Whether an identifier in a pattern binds a variable: by convention, one in
/// capitals names a constant or variant.
fn binds(name: &str) -> bool {
    !name.starts_with(char::is_uppercase)
}

/// Whether a path starts with `crate`, `super`, or `self`.
fn starts_at_root(c: &Collector, path: Node) -> bool {
    let text = c.text(path);
    ["crate::", "super::", "self::"]
        .iter()
        .any(|root| text.starts_with(root))
}

/// Records the names a `use` tree brings into scope.
fn use_tree<'t>(c: &mut Collector<'_, 't>, tree: Node<'t>, scope: usize) {
    // Each part with the path before it and that path's last segment.
    let mut pending: Vec<(String, Option<Node>, Node)> = vec![(String::new(), None, tree)];
    while let Some((prefix, last, node)) = pending.pop() {
        let join = |path: &str| match (prefix.is_empty(), path.is_empty()) {
            (true, _) => path.to_string(),
            (_, true) => prefix.clone(),
            _ => format!("{prefix}::{path}"),
        };
        let text = |node: Node| c.text(node).split_whitespace().collect::<String>();
        let segment = |node: Node<'t>| match node.kind() {
            "scoped_identifier" => node.child_by_field_name("name"),
            _ => Some(node),
        };
        match node.kind() {
            "use_list" => {
                let parts = children(node).into_iter();
                pending.extend(parts.map(|n| (prefix.clone(), last, n)));
            }
            "scoped_use_list" => {
                let path = node.child_by_field_name("path");
                if let Some(list) = node.child_by_field_name("list") {
                    let joined = join(&path.map(text).unwrap_or_default());
                    pending.push((joined, path.and_then(segment), list));
                }
            }
            "use_wildcard" => {
                let path = node.named_child(0).map(text).unwrap_or_default();
                c.facts.stars.push(join(&path));
            }
            "use_as_clause" => {
                let path = node.child_by_field_name("path").map(text);
                let alias = node.child_by_field_name("alias");
                if let (Some(path), Some(alias)) = (path, alias) {
                    let full = if path == "self" {
                        prefix.clone()
                    } else {
                        join(&path)
                    };
                    if let Some(original) = node.child_by_field_name("path").and_then(segment) {
                        use_access(c, original, &full, scope);
                    }
                    bind_use(c, &full, c.text(alias), scope);
                }
            }
            "self" => {
                if let Some(last) = last {
                    bind_use(c, &prefix, c.text(last), scope);
                }
            }
            "identifier" | "scoped_identifier" => {
                let full = join(&text(node));
                if let Some(name) = segment(node) {
                    use_access(c, name, &full, scope);
                    bind_use(c, &full, c.text(name), scope);
                }
            }
            _ => {}
        }
    }
}

/// Records the module a name in a `use` is taken from.
fn use_access(c: &mut Collector, node: Node, path: &str, scope: usize) {
    if let Some((from, _)) = path.rsplit_once("::") {
        let module = c.expr(TypeExpr::Import(from.to_string(), String::new()));
        c.access(node, Receiver::Ready(module), scope);
    }
}

fn bind_use<'a>(c: &mut Collector<'a, '_>, path: &str, local: &'a str, scope: usize) {
    let (from, name) = path.rsplit_once("::").unwrap_or(("", path));
    let value = if from.is_empty() {
        TypeExpr::Import(name.to_string(), String::new())
    } else {
        TypeExpr::Import(from.to_string(), name.to_string())
    };
    let value = c.expr(value);
    if scope == 0 {
        c.declare_name(local, value);
    } else {
        c.alias(scope, local, 0, Bind::Ready(value));
    }
}

fn type_parameters<'t>(c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
    let Some(parameters) = node.child_by_field_name("type_parameters") else {
        return;
    };
    for parameter in children(parameters) {
        let name = match parameter.kind() {
            "type_identifier" => Some(parameter),
            "const_parameter" => None,
            _ => child_of(parameter, &["type_identifier"])
                .or_else(|| parameter.child_by_field_name("name")),
        };
        if let Some(name) = name {
            c.generic(scope, c.text(name));
        }
    }
}
