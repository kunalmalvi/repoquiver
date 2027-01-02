//! Facts from the JavaScript and TypeScript grammars.

use tree_sitter::Node;

use super::{child_of, children, line, Bind, Collector, Language, Receiver, Returns, ScopeKind};
use crate::model::{TypeDecl, TypeExpr};

pub(super) struct Ecmascript;

/// Library types whose elements iterating them gives.
const COLLECTIONS: [&str; 5] = ["Array", "Iterable", "ReadonlyArray", "ReadonlySet", "Set"];

impl<'t> Language<'t> for Ecmascript {
    fn enter(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        match node.kind() {
            "import_statement" => {
                import(c, node, scope);
                scope
            }
            "export_statement" => {
                self.export(c, node, scope);
                scope
            }
            "class_declaration" | "abstract_class_declaration" | "class" => {
                self.class(c, node, scope)
            }
            "interface_declaration" => self.interface(c, node, scope),
            "type_alias_declaration" => self.alias_type(c, node, scope),
            "public_field_definition" | "field_definition" => {
                self.field(c, node, scope);
                scope
            }
            // An enum member names no other definition.
            "enum_body" => {
                for member in children(node) {
                    let name = member.child_by_field_name("name").unwrap_or(member);
                    if name.kind() == "property_identifier" {
                        c.local_name(name, scope.max(1));
                    }
                }
                scope
            }
            "property_signature" => {
                if let Some(name) = node.child_by_field_name("name") {
                    c.declaration(name, scope);
                }
                if let (Some((_, owner)), Some(name)) =
                    (c.owner(scope), node.child_by_field_name("name"))
                {
                    let value = c.or_local(annotation(node), |c, t| c.written(self, t, scope));
                    c.declare_member(&owner, c.text(name), node, value);
                }
                scope
            }
            "method_signature" | "abstract_method_signature" | "method_definition" => {
                self.method(c, node, scope)
            }
            "function_declaration" | "generator_function_declaration" => {
                self.function(c, node, scope)
            }
            "arrow_function" | "function_expression" | "generator_function" => {
                self.closure(c, node, scope)
            }
            "variable_declarator" => {
                self.variable(c, node, scope);
                scope
            }
            "for_in_statement" => {
                let inner = c.scope(scope, ScopeKind::Block, node);
                if let Some(left) = node.child_by_field_name("left") {
                    let of = child_text(c, node, "operator") == "of";
                    let bind = node
                        .child_by_field_name("right")
                        .filter(|_| of)
                        .map_or(Bind::Unknown, Bind::Item);
                    if left.kind() == "identifier" {
                        c.bind(inner, c.text(left), left.start_byte(), bind);
                    } else {
                        bind_pattern(c, left, inner);
                    }
                }
                inner
            }
            "catch_clause" => {
                let inner = c.scope(scope, ScopeKind::Block, node);
                if let Some(parameter) = node.child_by_field_name("parameter") {
                    bind_pattern(c, parameter, inner);
                }
                inner
            }
            "statement_block" | "for_statement" | "switch_body" => {
                c.scope(scope, ScopeKind::Block, node)
            }
            "return_statement" => {
                if let Some(value) = node.named_child(0) {
                    c.returns(value, scope);
                }
                scope
            }
            "assignment_expression" => {
                self.assignment(c, node, scope);
                scope
            }
            "member_expression" => {
                if let (Some(object), Some(name)) = (
                    node.child_by_field_name("object"),
                    node.child_by_field_name("property"),
                ) {
                    c.access(name, Receiver::Node(object), scope);
                }
                scope
            }
            // The words of the type language name no definition.
            "predefined_type" => {
                let keyword = c.expr(TypeExpr::NotAName);
                c.access(node, Receiver::Ready(keyword), scope);
                scope
            }
            "index_type_query" => {
                let keyword = c.expr(TypeExpr::NotAName);
                c.access(node, Receiver::Ready(keyword), scope);
                scope
            }
            "nested_type_identifier" | "nested_identifier" => {
                if let (Some(module), Some(name)) = (
                    node.child_by_field_name("module")
                        .or_else(|| node.named_child(0)),
                    node.child_by_field_name("name")
                        .or_else(|| node.named_child(node.named_child_count().saturating_sub(1))),
                ) {
                    c.access(name, Receiver::Node(module), scope);
                }
                scope
            }
            // `{ a: 1 }` annotated with a type names that type's `a`.
            "pair" => {
                let object = node.parent().filter(|p| p.kind() == "object");
                let declarator = object.and_then(|o| o.parent());
                let kind = declarator
                    .filter(|d| d.kind() == "variable_declarator")
                    .and_then(annotation);
                if let (Some(kind), Some(key)) = (kind, node.child_by_field_name("key")) {
                    if key.kind() == "property_identifier" {
                        c.access(key, Receiver::Written(kind), scope);
                    }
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
        let first = |c: &mut Collector<'_, 't>| match node.named_child(0) {
            Some(n) => self.value(c, n, scope, next),
            None => c.local(),
        };
        let field = |c: &mut Collector<'_, 't>, name: &str| match node.child_by_field_name(name) {
            Some(n) => self.value(c, n, scope, next),
            None => c.local(),
        };
        match node.kind() {
            "identifier" | "type_identifier" | "shorthand_property_identifier" => {
                let name = c.text(node);
                c.name(self, name, scope, node.start_byte(), depth)
            }
            "this" => {
                let this = c.scopes[scope].this.clone();
                if this.is_empty() {
                    c.local()
                } else {
                    c.expr(TypeExpr::SelfType(this.to_string()))
                }
            }
            "super" => {
                let this = c.scopes[scope].this.clone();
                if this.is_empty() {
                    c.local()
                } else {
                    c.expr(TypeExpr::Super(this.to_string()))
                }
            }
            "member_expression" => {
                let base = field(c, "object");
                let name = c.field_text(node, "property");
                c.member_of(base, name)
            }
            "call_expression" => {
                let Some(function) = node.child_by_field_name("function") else {
                    return c.local();
                };
                if let Some(module) = required(c, node) {
                    return c.expr(TypeExpr::Import(module.to_string(), String::new()));
                }
                let function = self.value(c, function, scope, next);
                c.call(function)
            }
            "new_expression" => {
                let Some(constructor) = node.child_by_field_name("constructor") else {
                    return c.local();
                };
                let value = self.value(c, constructor, scope, next);
                let name = match c.facts.exprs.get(value as usize) {
                    Some(TypeExpr::Name(name)) => Some(name.clone()),
                    Some(TypeExpr::Member(..) | TypeExpr::Import(..)) => None,
                    _ => return c.local(),
                };
                match name {
                    Some(name) => c.expr(TypeExpr::New(name)),
                    None => c.expr(TypeExpr::Construct(value)),
                }
            }
            "parenthesized_expression" | "non_null_expression" => first(c),
            "as_expression" | "satisfies_expression" => {
                let kind = node.named_child(1);
                if node.kind() == "as_expression" {
                    match kind {
                        Some(kind) if c.text(kind) != "const" => c.written(self, kind, scope),
                        _ => first(c),
                    }
                } else {
                    let inner = first(c);
                    if !c.is_local(inner) {
                        inner
                    } else if let Some(kind) = kind {
                        c.written(self, kind, scope)
                    } else {
                        inner
                    }
                }
            }
            "type_assertion" => c.or_local(
                node.named_child(0).and_then(|a| a.named_child(0)),
                |c, t| c.written(self, t, scope),
            ),
            "await_expression" => {
                let inner = first(c);
                match c.facts.exprs.get(inner as usize) {
                    Some(TypeExpr::Container(kind, element)) if kind == "Promise" => *element,
                    _ => c.item(inner),
                }
            }
            "subscript_expression" => {
                let base = field(c, "object");
                c.item(base)
            }
            "binary_expression" => {
                let op = node.child_by_field_name("operator").map(|o| c.text(o));
                if matches!(op, Some("??" | "||")) {
                    let left = field(c, "left");
                    let right = field(c, "right");
                    if !c.is_local(left) && (left == right || c.is_local(right)) {
                        left
                    } else if c.is_local(left) {
                        right
                    } else {
                        c.local()
                    }
                } else {
                    c.local()
                }
            }
            "ternary_expression" => {
                let is_nullish = |field_name: &str| {
                    node.child_by_field_name(field_name)
                        .is_some_and(|n| matches!(c.text(n), "null" | "undefined"))
                };
                if is_nullish("alternative") {
                    field(c, "consequence")
                } else if is_nullish("consequence") {
                    field(c, "alternative")
                } else {
                    let consequence = field(c, "consequence");
                    let alternative = field(c, "alternative");
                    if consequence == alternative {
                        consequence
                    } else {
                        c.local()
                    }
                }
            }
            "string" | "template_string" => c.builtin("string"),
            "number" => c.builtin("number"),
            "true" | "false" => c.builtin("boolean"),
            "regex" => c.builtin("RegExp"),
            "array" => {
                let element = c.local();
                c.container("Array", element)
            }
            "arrow_function" | "function_expression" => {
                let result = match node.child_by_field_name("return_type") {
                    Some(t) => self.return_type(c, t, scope),
                    None => match node.child_by_field_name("body") {
                        Some(body) if body.kind() != "statement_block" => {
                            self.value(c, body, scope, next)
                        }
                        _ => c.local(),
                    },
                };
                c.expr(TypeExpr::Function(result))
            }
            _ => c.local(),
        }
    }

    fn annotation(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> u32 {
        match node.kind() {
            "type_annotation" => c.or_local(node.named_child(0), |c, t| c.written(self, t, scope)),
            "type_identifier" | "identifier" => {
                let name = c.text(node);
                if c.is_generic(scope, name) {
                    c.local()
                } else {
                    c.named(name)
                }
            }
            "nested_type_identifier" | "member_expression" | "nested_identifier" => {
                let name: String = c.text(node).split_whitespace().collect();
                c.named(&name)
            }
            "generic_type" => {
                let Some(base) = node.child_by_field_name("name") else {
                    return c.local();
                };
                let name = c.text(base);
                let arguments = node
                    .child_by_field_name("type_arguments")
                    .map(children)
                    .unwrap_or_default();
                let simple = name.rsplit('.').next().unwrap_or(name);
                if COLLECTIONS.contains(&simple) || simple == "Promise" {
                    let first = arguments.first();
                    let element = c.or_local(first, |c, &a| c.written(self, a, scope));
                    return c.container(simple, element);
                }
                if simple == "Awaited" {
                    let inner = c.or_local(arguments.first(), |c, &a| c.written(self, a, scope));
                    return match c.facts.exprs.get(inner as usize) {
                        Some(TypeExpr::Container(kind, element)) if kind == "Promise" => *element,
                        _ => inner,
                    };
                }
                if matches!(simple, "Readonly" | "NonNullable" | "Partial" | "Required") {
                    return c.or_local(arguments.first(), |c, &a| c.written(self, a, scope));
                }
                c.written(self, base, scope)
            }
            "array_type" => {
                let element = c.or_local(node.named_child(0), |c, t| c.written(self, t, scope));
                c.container("Array", element)
            }
            "union_type" => {
                let mut parts = Vec::new();
                let mut pending = vec![node];
                while let Some(at) = pending.pop() {
                    if at.kind() == "union_type" && parts.len() < 4 {
                        pending.extend(children(at));
                    } else if !matches!(c.text(at), "null" | "undefined") {
                        parts.push(at);
                    }
                }
                match parts[..] {
                    [only] => c.written(self, only, scope),
                    _ => c.local(),
                }
            }
            "predefined_type" => match c.text(node) {
                name @ ("string" | "number" | "boolean" | "bigint" | "symbol") => c.builtin(name),
                _ => c.local(),
            },
            "this_type" => {
                let this = c.scopes[scope].this.clone();
                if this.is_empty() {
                    c.local()
                } else {
                    c.expr(TypeExpr::SelfType(this.to_string()))
                }
            }
            "function_type" => {
                let result = c.or_local(node.child_by_field_name("return_type"), |c, t| {
                    c.written(self, t, scope)
                });
                c.expr(TypeExpr::Function(result))
            }
            "parenthesized_type" | "readonly_type" => {
                c.or_local(node.named_child(0), |c, t| c.written(self, t, scope))
            }
            "type_query" => match node.named_child(0) {
                Some(value) => self.value(c, value, scope, 0),
                None => c.local(),
            },
            _ => c.local(),
        }
    }

    fn ordered(&self) -> bool {
        false
    }
}

impl Ecmascript {
    /// What a return type annotation says: `asserts x` and `x is T` return
    /// no object.
    fn return_type<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> u32 {
        match node.kind() {
            "type_annotation" => c.written(self, node, scope),
            _ => c.local(),
        }
    }

    fn class<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let name = node.child_by_field_name("name").map_or("", |n| c.text(n));
        if name.is_empty() {
            return c.scope(scope, ScopeKind::Class("$class".into()), node);
        }
        let inner = c.scope(scope, ScopeKind::Class(name.into()), node);
        type_parameters(c, node, inner);
        let mut supers = Vec::new();
        if let Some(heritage) = child_of(node, &["class_heritage"]) {
            for clause in children(heritage) {
                match clause.kind() {
                    "extends_clause" => {
                        if let Some(value) = clause.child_by_field_name("value") {
                            supers.push(self.value(c, value, scope, 0));
                        }
                    }
                    "implements_clause" => {
                        for implemented in children(clause) {
                            supers.push(c.written(self, implemented, inner));
                        }
                    }
                    // JavaScript's grammar has no clause around it.
                    _ => supers.push(self.value(c, clause, scope, 0)),
                }
            }
        }
        supers.retain(|&id| !c.is_local(id));
        c.declare_type(TypeDecl {
            name: name.to_string(),
            line: line(node),
            supers,
            ..TypeDecl::default()
        });
        inner
    }

    fn interface<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let Some(name) = node.child_by_field_name("name") else {
            return scope;
        };
        let name = c.text(name);
        let inner = c.scope(scope, ScopeKind::Class(name.into()), node);
        type_parameters(c, node, inner);
        let supers = child_of(node, &["extends_type_clause"])
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .map(|t| c.written(self, t, inner))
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

    /// `type T = { … } & U` declares members much as an interface does.
    fn alias_type<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let (Some(name), Some(value)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("value"),
        ) else {
            return scope;
        };
        let name = c.text(name);
        let inner = c.scope(scope, ScopeKind::Class(name.into()), node);
        type_parameters(c, node, inner);
        let mut supers = Vec::new();
        let mut open = false;
        let mut pending = vec![value];
        while let Some(part) = pending.pop() {
            match part.kind() {
                "intersection_type" => pending.extend(children(part)),
                "object_type" => {}
                "type_identifier" | "nested_type_identifier" | "generic_type" => {
                    let written = c.written(self, part, inner);
                    open |= c.is_local(written);
                    supers.push(written);
                }
                _ => open = true,
            }
        }
        supers.retain(|&id| !c.is_local(id));
        c.declare_type(TypeDecl {
            name: name.to_string(),
            line: line(node),
            interface: true,
            open,
            supers,
            ..TypeDecl::default()
        });
        inner
    }

    fn field<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
        let name = node
            .child_by_field_name("name")
            .or_else(|| node.child_by_field_name("property"));
        let (Some((_, owner)), Some(name)) = (c.owner(scope), name) else {
            return;
        };
        c.declaration(name, scope);
        let text = c.text(name);
        match (annotation(node), node.child_by_field_name("value")) {
            (Some(kind), _) => {
                let value = c.written(self, kind, scope);
                let member = c.declare_member(&owner, text, node, value);
                if is_static(node) {
                    c.make_static(member);
                }
            }
            (None, Some(value)) => {
                c.assign_field(&owner, text, node, Bind::Value(value), scope);
            }
            (None, None) => {
                let value = c.local();
                c.declare_member(&owner, text, node, value);
            }
        }
    }

    fn method<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let name = node.child_by_field_name("name");
        if let Some(name) = name {
            c.declaration(name, scope);
        }
        let inner = c.scope(scope, ScopeKind::Function, node);
        type_parameters(c, node, inner);
        let returns = node.child_by_field_name("return_type");
        // A method of an object literal is not the enclosing class's.
        let in_class = node
            .parent()
            .is_some_and(|p| matches!(p.kind(), "class_body" | "interface_body" | "object_type"));
        if !in_class {
            c.scopes[inner].this = "".into();
        }
        if let (Some((_, owner)), Some(name), true) = (c.owner(scope), name, in_class) {
            let text = c.text(name);
            let mut cursor = node.walk();
            let getter = node.children(&mut cursor).any(|n| n.kind() == "get");
            if getter {
                match returns {
                    Some(t) => {
                        let value = self.return_type(c, t, inner);
                        c.declare_member(&owner, text, node, value);
                    }
                    None => {
                        c.declare_property(&owner, text, node, inner, Returns::Values(Vec::new()));
                    }
                }
            } else if text != "constructor" {
                let returns = returns_of_body(c, node, returns);
                let member = c.declare_method(&owner, text, node, inner, returns);
                if is_static(node) {
                    c.make_static(member);
                }
            }
        }
        if let Some(parameters) = node.child_by_field_name("parameters") {
            self.parameters(c, parameters, inner);
        }
        inner
    }

    fn function<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let inner = c.scope(scope, ScopeKind::Function, node);
        c.scopes[inner].this = "".into();
        type_parameters(c, node, inner);
        let name = c.field_text(node, "name");
        let written = node.child_by_field_name("return_type");
        let returns = returns_of_body(c, node, written);
        let function = c.function_scope(scope);
        if function == 0 {
            c.declare_function(name, inner, returns);
        } else {
            c.bind(function, name, node.start_byte(), Bind::Unknown);
        }
        if let Some(parameters) = node.child_by_field_name("parameters") {
            self.parameters(c, parameters, inner);
        }
        inner
    }

    fn closure<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let inner = c.scope(scope, ScopeKind::Function, node);
        type_parameters(c, node, inner);
        // Only arrows keep the outer `this`; `res.send = function () {}` and
        // `Foo.prototype.m = function () {}` bind `this` to the receiver/class.
        if node.kind() != "arrow_function" {
            let receiver_obj = node
                .parent()
                .filter(|p| p.kind() == "assignment_expression")
                .and_then(|p| p.child_by_field_name("left"))
                .filter(|l| l.kind() == "member_expression")
                .and_then(|l| l.child_by_field_name("object"));
            let this_name = receiver_obj.and_then(|o| match o.kind() {
                "identifier" => Some(c.text(o)),
                "member_expression"
                    if o.child_by_field_name("property")
                        .is_some_and(|p| c.text(p) == "prototype") =>
                {
                    o.child_by_field_name("object")
                        .filter(|base| base.kind() == "identifier")
                        .map(|base| c.text(base))
                }
                _ => None,
            });
            c.scopes[inner].this = this_name.unwrap_or("").into();
        }
        if let Some(parameter) = node.child_by_field_name("parameter") {
            bind_pattern(c, parameter, inner);
        }
        if let Some(parameters) = node.child_by_field_name("parameters") {
            self.parameters(c, parameters, inner);
        }
        // An arrow's expression body is what it returns.
        if let Some(body) = node.child_by_field_name("body") {
            if body.kind() != "statement_block" {
                c.returns(body, inner);
            }
        }
        inner
    }

    fn parameters<'t>(&self, c: &mut Collector<'_, 't>, parameters: Node<'t>, scope: usize) {
        for parameter in children(parameters) {
            let (pattern, kind) = match parameter.kind() {
                "required_parameter" | "optional_parameter" => (
                    parameter.child_by_field_name("pattern"),
                    annotation(parameter),
                ),
                _ => (Some(parameter), None),
            };
            let Some(pattern) = pattern else {
                continue;
            };
            let property = child_of(parameter, &["accessibility_modifier"]).is_some()
                || c.text(parameter).starts_with("readonly ");
            if pattern.kind() == "identifier" {
                if !property {
                    c.local_name(pattern, scope);
                }
                let bind = kind.map_or(Bind::Unknown, Bind::Type);
                c.bind(scope, c.text(pattern), pattern.start_byte(), bind);
                if property {
                    // A constructor's parameter property.
                    if let Some((_, owner)) = c.owner(scope) {
                        let value = c.or_local(kind, |c, t| c.written(self, t, scope));
                        c.declare_member(&owner, c.text(pattern), pattern, value);
                    }
                }
            } else if pattern.kind() == "object_pattern" {
                if let Some(kind) = kind {
                    let base = c.written(self, kind, scope);
                    for prop in children(pattern) {
                        let (key, local) = match prop.kind() {
                            "shorthand_property_identifier_pattern" => (prop, prop),
                            "pair_pattern" => {
                                let (Some(k), Some(v)) = (
                                    prop.child_by_field_name("key"),
                                    prop.child_by_field_name("value"),
                                ) else {
                                    continue;
                                };
                                (k, v)
                            }
                            _ => {
                                bind_pattern(c, prop, scope);
                                continue;
                            }
                        };
                        let member = c.member_of(base, c.text(key));
                        if matches!(
                            local.kind(),
                            "identifier" | "shorthand_property_identifier_pattern"
                        ) {
                            c.local_name(local, scope);
                            let bind = if c.is_local(member) {
                                Bind::Unknown
                            } else {
                                Bind::Ready(member)
                            };
                            c.bind(scope, c.text(local), local.start_byte(), bind);
                        } else {
                            bind_pattern(c, local, scope);
                        }
                    }
                } else {
                    bind_pattern(c, pattern, scope);
                }
            } else {
                bind_pattern(c, pattern, scope);
            }
        }
    }

    fn variable<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let value = node.child_by_field_name("value");
        // `var` belongs to the function, `let` and `const` to the block.
        let hoisted = node
            .parent()
            .is_some_and(|p| p.kind() == "variable_declaration");
        let target = if hoisted {
            c.function_scope(scope)
        } else {
            scope
        };
        let module = value.and_then(|v| required(c, v));
        match name.kind() {
            "identifier" => {
                let text = c.text(name);
                let at = name.start_byte();
                if let Some(module) = module {
                    let import = c.expr(TypeExpr::Import(module.to_string(), String::new()));
                    c.alias(target, text, at, Bind::Ready(import));
                } else if let Some(kind) = annotation(node) {
                    c.local_name(name, target);
                    c.bind(target, text, at, Bind::Type(kind));
                } else {
                    c.local_name(name, target);
                    let bind = value.map_or(Bind::Unknown, Bind::Value);
                    c.bind(target, text, at, bind);
                }
            }
            "object_pattern" => {
                // `const { a, b: d } = require('x')` or `= value`.
                let base = match module {
                    Some(module) => c.expr(TypeExpr::Import(module.to_string(), String::new())),
                    None => c.or_local(value, |c, v| self.value(c, v, scope, 0)),
                };
                for property in children(name) {
                    let (key, local) = match property.kind() {
                        "shorthand_property_identifier_pattern" => (property, property),
                        "pair_pattern" => {
                            let (Some(key), Some(local)) = (
                                property.child_by_field_name("key"),
                                property.child_by_field_name("value"),
                            ) else {
                                continue;
                            };
                            (key, local)
                        }
                        _ => {
                            bind_pattern(c, property, target);
                            continue;
                        }
                    };
                    if let Some(module) = module {
                        let module = c.expr(TypeExpr::Import(module.to_string(), String::new()));
                        c.access(key, Receiver::Ready(module), scope);
                    }
                    let key = c.text(key);
                    let member = match module {
                        Some(module) => {
                            c.expr(TypeExpr::Import(module.to_string(), key.to_string()))
                        }
                        None => c.member_of(base, key),
                    };
                    if local.kind() == "identifier"
                        || local.kind() == "shorthand_property_identifier_pattern"
                    {
                        let text = c.text(local);
                        if c.is_local(member) {
                            c.alias(target, text, local.start_byte(), Bind::Unknown);
                        } else {
                            c.alias(target, text, local.start_byte(), Bind::Ready(member));
                        }
                    } else {
                        bind_pattern(c, local, target);
                    }
                }
            }
            _ => bind_pattern(c, name, target),
        }
    }

    fn assignment<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        if left.kind() == "identifier" {
            // A later value of a variable declared in this file.
            let name = c.text(left);
            let mut at = scope;
            loop {
                if c.scopes[at].declares(name) {
                    c.bind(at, name, left.start_byte(), Bind::Value(right));
                    break;
                }
                if at == 0 {
                    break;
                }
                at = c.scopes[at].parent;
            }
            return;
        }
        if left.kind() != "member_expression" {
            return;
        }
        let (Some(object), Some(property)) = (
            left.child_by_field_name("object"),
            left.child_by_field_name("property"),
        ) else {
            return;
        };
        let property_name = c.text(property);
        let object_text = c.text(object);
        let top = c.function_scope(scope) == 0;
        match object.kind() {
            "this" => {
                let this = c.scopes[scope].this.clone();
                if !this.is_empty() && right.kind() != "function_expression" {
                    c.assign_field(&this, property_name, node, Bind::Value(right), scope);
                }
            }
            "identifier" if top && object_text == "module" && property_name == "exports" => {
                if right.kind() == "object" {
                    for entry in children(right) {
                        let (key, value) = match entry.kind() {
                            "shorthand_property_identifier" => (entry, entry),
                            "pair" => {
                                let (Some(key), Some(value)) = (
                                    entry.child_by_field_name("key"),
                                    entry.child_by_field_name("value"),
                                ) else {
                                    continue;
                                };
                                (key, value)
                            }
                            _ => continue,
                        };
                        let value = self.value(c, value, scope, 0);
                        c.declare_name(c.text(key), value);
                    }
                }
                let value = self.value(c, right, scope, 0);
                c.declare_name("module.exports", value);
            }
            "identifier" if top && object_text == "exports" => {
                let value = self.value(c, right, scope, 0);
                c.declare_name(property_name, value);
            }
            "member_expression" if top => {
                let text: String = object_text.split_whitespace().collect();
                if text == "module.exports" {
                    let value = self.value(c, right, scope, 0);
                    c.declare_name(property_name, value);
                } else if let Some(owner) = text.strip_suffix(".prototype") {
                    let returns = returns_of(c, right);
                    c.declare_method(owner, property_name, node, scope, returns);
                }
            }
            "identifier" if right.kind() == "function_expression" => {
                let returns = returns_of(c, right);
                c.declare_method(object_text, property_name, node, scope, returns);
            }
            _ => {}
        }
    }

    fn export<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
        let source = node
            .child_by_field_name("source")
            .map(|s| c.text(s).trim_matches(['"', '\'', '`']));
        let mut named = false;
        for part in children(node) {
            match part.kind() {
                "namespace_export" => {
                    named = true;
                    if let (Some(name), Some(source)) = (part.named_child(0), source) {
                        let value = c.expr(TypeExpr::Import(source.to_string(), String::new()));
                        c.declare_name(c.text(name), value);
                    }
                }
                "export_clause" => {
                    named = true;
                    for specifier in children(part) {
                        let Some(name) = specifier.child_by_field_name("name") else {
                            continue;
                        };
                        if let Some(source) = source {
                            let module =
                                c.expr(TypeExpr::Import(source.to_string(), String::new()));
                            c.access(name, Receiver::Ready(module), scope);
                        }
                        let name = c.text(name);
                        let alias = specifier
                            .child_by_field_name("alias")
                            .map_or(name, |a| c.text(a));
                        match source {
                            Some(source) => {
                                let value =
                                    c.expr(TypeExpr::Import(source.to_string(), name.to_string()));
                                c.declare_name(alias, value);
                            }
                            None if alias != name => {
                                let value = c.expr(TypeExpr::Name(name.to_string()));
                                c.declare_name(alias, value);
                            }
                            None => {}
                        }
                    }
                }
                _ => {}
            }
        }
        match source {
            Some(source) if !named => c.facts.stars.push(source.to_string()),
            _ => {}
        }
        let mut cursor = node.walk();
        let default = node.children(&mut cursor).any(|n| n.kind() == "default");
        if default && scope == 0 {
            let value = node
                .child_by_field_name("value")
                .map(|v| self.value(c, v, scope, 0));
            let declaration = node
                .child_by_field_name("declaration")
                .and_then(|d| d.child_by_field_name("name"))
                .map(|n| c.expr(TypeExpr::Name(c.text(n).to_string())));
            if let Some(value) = value.or(declaration) {
                c.declare_name("default", value);
            }
        }
    }
}

/// What a function with a body returns: what it declares, else what its
/// `return`s give. An `async` one wraps the returned value in `Promise<T>`.
fn returns_of_body<'t>(
    c: &mut Collector<'_, 't>,
    function: Node<'t>,
    written: Option<Node<'t>>,
) -> Returns<'t> {
    let mut cursor = function.walk();
    let asynchronous = function.children(&mut cursor).any(|n| n.kind() == "async");
    match written {
        Some(t) if t.kind() == "type_annotation" => Returns::Written(t),
        None if asynchronous => Returns::AsyncValues(Vec::new()),
        None => Returns::Values(Vec::new()),
        _ => Returns::Ready(c.local()),
    }
}

/// A method assigned as a function value.
fn returns_of<'t>(c: &mut Collector<'_, 't>, value: Node<'t>) -> Returns<'t> {
    match value.child_by_field_name("return_type") {
        Some(t) if t.kind() == "type_annotation" => Returns::Written(t),
        _ => Returns::Ready(c.local()),
    }
}

fn is_static(node: Node) -> bool {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|n| n.kind() == "static");
    found
}

/// The type annotation of a declaration.
fn annotation(node: Node) -> Option<Node> {
    node.child_by_field_name("type")
        .filter(|t| t.kind() == "type_annotation")
}

fn child_text<'a>(c: &Collector<'a, '_>, node: Node, field: &str) -> &'a str {
    c.field_text(node, field)
}

/// The module of a `require('x')` or `import('x')`, awaited or not.
fn required<'a>(c: &Collector<'a, '_>, mut node: Node) -> Option<&'a str> {
    if matches!(node.kind(), "await_expression" | "parenthesized_expression") {
        node = node.named_child(0)?;
    }
    if node.kind() != "call_expression" {
        return None;
    }
    let function = node.child_by_field_name("function")?;
    if !matches!(c.text(function), "require" | "import") {
        return None;
    }
    let argument = node.child_by_field_name("arguments")?.named_child(0)?;
    (argument.kind() == "string").then(|| c.text(argument).trim_matches(['"', '\'', '`']))
}

fn bind_pattern<'t>(c: &mut Collector<'_, 't>, pattern: Node<'t>, scope: usize) {
    let mut pending = vec![pattern];
    while let Some(part) = pending.pop() {
        match part.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                c.bind(scope, c.text(part), part.start_byte(), Bind::Unknown);
            }
            "pair_pattern" => pending.extend(part.child_by_field_name("value")),
            "assignment_pattern" | "object_assignment_pattern" => {
                pending.extend(part.child_by_field_name("left"));
            }
            "rest_pattern" | "object_pattern" | "array_pattern" => pending.extend(children(part)),
            _ => {}
        }
    }
}

fn type_parameters<'t>(c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
    let Some(parameters) = node.child_by_field_name("type_parameters") else {
        return;
    };
    for parameter in children(parameters) {
        if let Some(name) = parameter.child_by_field_name("name") {
            c.generic(scope, c.text(name));
        }
    }
}

fn import<'t>(c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
    let Some(source) = node.child_by_field_name("source") else {
        return;
    };
    let source = c.text(source).trim_matches(['"', '\'', '`']);
    let Some(clause) = child_of(node, &["import_clause"]) else {
        return;
    };
    for part in children(clause) {
        match part.kind() {
            "identifier" => bind_import(c, scope, part, source, "default"),
            "namespace_import" => {
                if let Some(local) = part.named_child(0) {
                    bind_import(c, scope, local, source, "");
                }
            }
            "named_imports" => {
                for specifier in children(part) {
                    let Some(name) = specifier.child_by_field_name("name") else {
                        continue;
                    };
                    let local = specifier.child_by_field_name("alias").unwrap_or(name);
                    let module = c.expr(TypeExpr::Import(source.to_string(), String::new()));
                    c.access(name, Receiver::Ready(module), scope);
                    let name = c.text(name);
                    bind_import(c, scope, local, source, name);
                }
            }
            _ => {}
        }
    }
}

fn bind_import<'t>(
    c: &mut Collector<'_, 't>,
    scope: usize,
    local: Node<'t>,
    source: &str,
    name: &str,
) {
    let value = c.expr(TypeExpr::Import(source.to_string(), name.to_string()));
    c.alias(scope, c.text(local), 0, Bind::Ready(value));
}
