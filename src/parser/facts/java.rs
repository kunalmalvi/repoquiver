//! Facts from Java's grammar.

use tree_sitter::Node;

use super::{child_of, children, line, Bind, Collector, Language, Receiver, Returns, ScopeKind};
use crate::model::{TypeDecl, TypeExpr};
use crate::parser::jvm::anonymous_class;

pub(super) struct Java;

/// Library types whose elements a `for` loop or `get` yields.
const COLLECTIONS: [&str; 10] = [
    "ArrayDeque",
    "ArrayList",
    "Collection",
    "Deque",
    "Iterable",
    "LinkedList",
    "List",
    "Queue",
    "Set",
    "SortedSet",
];

impl<'t> Language<'t> for Java {
    fn enter(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        match node.kind() {
            "package_declaration" => {
                if let Some(name) = child_of(node, &["identifier", "scoped_identifier"]) {
                    c.facts.package = c.text(name).to_string();
                }
                scope
            }
            "import_declaration" => {
                import(c, node);
                scope
            }
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration" => self.class(c, node, scope),
            // An anonymous class.
            "class_body"
                if node
                    .parent()
                    .is_some_and(|p| p.kind() == "object_creation_expression") =>
            {
                let creation = node.parent().unwrap_or(node);
                let supers = creation
                    .child_by_field_name("type")
                    .map(|t| c.written(self, t, scope))
                    .filter(|&id| id != super::LOCAL)
                    .into_iter()
                    .collect();
                let name = anonymous_class(c.source, creation);
                c.declare_type(TypeDecl {
                    name: name.clone(),
                    line: line(creation),
                    supers,
                    ..TypeDecl::default()
                });
                c.scope(scope, ScopeKind::Class(name.into()), node)
            }
            // `@interface` elements are read as its methods.
            "annotation_type_element_declaration" => {
                if let (Some((_, owner)), Some(name), Some(kind)) = (
                    c.owner(scope),
                    node.child_by_field_name("name"),
                    node.child_by_field_name("type"),
                ) {
                    let inner = c.scope(scope, ScopeKind::Function, node);
                    let name = c.text(name);
                    c.declare_method(&owner, name, node, inner, Returns::Written(kind));
                }
                scope
            }
            "enum_constant" => {
                let name = c.field_text(node, "name");
                if let Some((class, owner)) = c.owner(scope) {
                    let value = c.named(&owner);
                    c.declare_member(&owner, name, node, value);
                    c.bind(class, name, 0, Bind::Ready(value));
                }
                scope
            }
            "field_declaration" | "constant_declaration" => {
                self.field(c, node, scope);
                scope
            }
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration" => {
                let inner = c.scope(scope, ScopeKind::Function, node);
                type_parameters(c, node, inner);
                if node.kind() == "method_declaration" {
                    if let Some((_, owner)) = c.owner(scope) {
                        let name = c.field_text(node, "name");
                        let returns = node
                            .child_by_field_name("type")
                            .map_or(Returns::Ready(0), Returns::Written);
                        c.declare_method(&owner, name, node, inner, returns);
                    }
                }
                inner
            }
            "formal_parameter" | "spread_parameter" | "catch_formal_parameter" => {
                parameter(self, c, node, scope);
                scope
            }
            "local_variable_declaration" => {
                let kind = node.child_by_field_name("type");
                for declarator in children(node) {
                    if declarator.kind() != "variable_declarator" {
                        continue;
                    }
                    let Some(name) = declarator.child_by_field_name("name") else {
                        continue;
                    };
                    let bind = declared(c, kind, declarator);
                    c.local_name(name, scope);
                    c.bind(scope, c.text(name), name.start_byte(), bind);
                    if let Some(value) = constructs(c, kind, declarator) {
                        let name_text = c.text(name);
                        c.constructions
                            .push((scope, name_text, name.start_byte(), value));
                    }
                }
                scope
            }
            "assignment_expression" => {
                if let Some(left) = node
                    .child_by_field_name("left")
                    .filter(|l| l.kind() == "identifier")
                {
                    let function = c.function_scope(scope);
                    let name = c.text(left);
                    c.reassigned.insert((function, name));
                }
                scope
            }
            "enhanced_for_statement" => {
                let inner = c.scope(scope, ScopeKind::Block, node);
                if let Some(name) = node.child_by_field_name("name") {
                    let kind = node.child_by_field_name("type");
                    let bind = match kind.filter(|t| c.text(*t) != "var") {
                        Some(kind) => Bind::Type(kind),
                        None => node
                            .child_by_field_name("value")
                            .map_or(Bind::Unknown, Bind::Item),
                    };
                    c.bind(inner, c.text(name), name.start_byte(), bind);
                }
                inner
            }
            "resource" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let kind = node.child_by_field_name("type");
                    let bind = declared(c, kind, node);
                    c.bind(scope, c.text(name), name.start_byte(), bind);
                }
                scope
            }
            "instanceof_expression" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let bind = node
                        .child_by_field_name("right")
                        .map_or(Bind::Unknown, Bind::Type);
                    c.bind(scope, c.text(name), name.start_byte(), bind);
                }
                scope
            }
            "type_pattern" => {
                let parts = children(node);
                if let [.., kind, name] = parts[..] {
                    c.bind(scope, c.text(name), name.start_byte(), Bind::Type(kind));
                }
                scope
            }
            "lambda_expression" => {
                let inner = c.scope(scope, ScopeKind::Function, node);
                if let Some(parameters) = node.child_by_field_name("parameters") {
                    let inferred = match parameters.kind() {
                        "identifier" => vec![parameters],
                        "inferred_parameters" => children(parameters),
                        _ => Vec::new(),
                    };
                    for name in inferred {
                        c.bind(inner, c.text(name), name.start_byte(), Bind::Unknown);
                    }
                }
                inner
            }
            "block" | "for_statement" | "switch_rule" | "try_with_resources_statement" => {
                c.scope(scope, ScopeKind::Block, node)
            }
            "return_statement" => {
                if let Some(value) = node.named_child(0) {
                    c.returns(value, scope);
                }
                scope
            }
            "method_invocation" => {
                let name = node.child_by_field_name("name");
                match (node.child_by_field_name("object"), name) {
                    (Some(object), Some(name)) => c.access(name, Receiver::Node(object), scope),
                    (None, Some(name)) => {
                        let text = c.text(name);
                        c.implicit.push((name.start_byte(), text, scope));
                    }
                    _ => {}
                }
                scope
            }
            "field_access" => {
                if let (Some(object), Some(name)) = (
                    node.child_by_field_name("object"),
                    node.child_by_field_name("field"),
                ) {
                    c.access(name, Receiver::Node(object), scope);
                }
                scope
            }
            "method_reference" => {
                let parts = children(node);
                if let [object, .., name] = parts[..] {
                    c.access(name, Receiver::Node(object), scope);
                }
                scope
            }
            "scoped_type_identifier" => {
                let parts = children(node);
                if let [outer, .., name] = parts[..] {
                    c.access(name, Receiver::Written(outer), scope);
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
        match node.kind() {
            "identifier" | "type_identifier" => {
                let name = c.text(node);
                c.name(self, name, scope, node.start_byte(), depth)
            }
            "this" => match c.owner(scope) {
                Some((_, owner)) => c.expr(TypeExpr::SelfType(owner.to_string())),
                None => c.local(),
            },
            "super" => match c.owner(scope) {
                Some((_, owner)) => c.expr(TypeExpr::Super(owner.to_string())),
                None => c.local(),
            },
            "field_access" | "scoped_identifier" | "scoped_type_identifier" => {
                let parts = children(node);
                let (Some(&object), Some(&name)) = (parts.first(), parts.last()) else {
                    return c.local();
                };
                // `Outer.this` is the outer instance.
                if name.kind() == "this" {
                    let text = c.text(object);
                    return c.expr(TypeExpr::SelfType(text.to_string()));
                }
                let base = self.value(c, object, scope, next);
                let name = c.text(name);
                c.member_of(base, name)
            }
            // `Object`'s methods give the same types however overridden.
            "method_invocation"
                if node
                    .child_by_field_name("arguments")
                    .is_some_and(|a| a.named_child_count() == 0)
                    && matches!(c.field_text(node, "name"), "getClass" | "toString") =>
            {
                if c.field_text(node, "name") == "toString" {
                    c.builtin("String")
                } else {
                    c.builtin("Class")
                }
            }
            "method_invocation" => {
                let name = c.field_text(node, "name");
                let base = match node.child_by_field_name("object") {
                    Some(object) => self.value(c, object, scope, next),
                    None => match c.implicit_receiver(name, scope) {
                        Some(base) => base,
                        None => c.local(),
                    },
                };
                let function = c.member_of(base, name);
                c.call(function)
            }
            "object_creation_expression" => {
                if child_of(node, &["class_body"]).is_some() {
                    let name = anonymous_class(c.source, node);
                    return c.expr(TypeExpr::New(name));
                }
                let Some(kind) = node.child_by_field_name("type") else {
                    return c.local();
                };
                let written = c.written(self, kind, scope);
                match c.facts.exprs.get(written as usize) {
                    Some(TypeExpr::Named(name)) => {
                        let name = name.clone();
                        c.expr(TypeExpr::New(name))
                    }
                    // A collection, whose elements the declaration tells.
                    _ => written,
                }
            }
            "parenthesized_expression" => {
                c.or_local(node.named_child(0), |c, n| self.value(c, n, scope, next))
            }
            "cast_expression" => c.or_local(node.child_by_field_name("type"), |c, t| {
                c.written(self, t, scope)
            }),
            "assignment_expression" => c.or_local(node.child_by_field_name("right"), |c, n| {
                self.value(c, n, scope, next)
            }),
            "ternary_expression" => {
                let mut values = ["consequence", "alternative"]
                    .iter()
                    .filter_map(|f| node.child_by_field_name(f))
                    .filter(|n| n.kind() != "null_literal")
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|n| self.value(c, n, scope, next))
                    .collect::<Vec<_>>();
                values.dedup();
                match values[..] {
                    [one] => one,
                    _ => c.local(),
                }
            }
            "array_access" => {
                let array = c.or_local(node.child_by_field_name("array"), |c, n| {
                    self.value(c, n, scope, next)
                });
                c.item(array)
            }
            "array_creation_expression" => {
                let element = c.or_local(node.child_by_field_name("type"), |c, t| {
                    c.written(self, t, scope)
                });
                c.container("Array", element)
            }
            "string_literal" => c.builtin("String"),
            "class_literal" => c.builtin("Class"),
            "character_literal" => c.builtin("char"),
            kind if kind.ends_with("_literal") => c.builtin("primitive"),
            _ => c.local(),
        }
    }

    fn annotation(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> u32 {
        match node.kind() {
            "type_identifier" | "identifier" => {
                let name = c.text(node);
                if name == "var" || c.is_generic(scope, name) {
                    c.local()
                } else {
                    c.named(name)
                }
            }
            "scoped_type_identifier" | "scoped_identifier" => {
                let parts: Vec<&str> = children(node)
                    .into_iter()
                    .filter(|n| !matches!(n.kind(), "annotation" | "marker_annotation"))
                    .map(|n| c.text(n))
                    .collect();
                // Type arguments stay out of the name.
                let name = parts
                    .iter()
                    .map(|p| p.split('<').next().unwrap_or(p))
                    .collect::<Vec<_>>()
                    .join(".");
                c.named(&name)
            }
            "generic_type" => {
                let Some(base) = node.named_child(0) else {
                    return c.local();
                };
                let name = c.text(base);
                let simple = name.rsplit('.').next().unwrap_or(name);
                if COLLECTIONS.contains(&simple) {
                    let arguments = child_of(node, &["type_arguments"]);
                    let element = c.or_local(arguments.and_then(|a| a.named_child(0)), |c, a| {
                        c.written(self, a, scope)
                    });
                    return c.container(simple, element);
                }
                c.written(self, base, scope)
            }
            "array_type" => {
                let element = c.or_local(node.child_by_field_name("element"), |c, e| {
                    c.written(self, e, scope)
                });
                c.container("Array", element)
            }
            "integral_type" | "floating_point_type" | "boolean_type" | "void_type" => {
                c.builtin("primitive")
            }
            "annotated_type" => c.or_local(
                node.named_child(node.named_child_count().saturating_sub(1)),
                |c, t| c.written(self, t, scope),
            ),
            _ => c.local(),
        }
    }

    fn free(&self, c: &mut Collector<'_, 't>, name: &str, scope: usize) -> u32 {
        // A field of this class or one around it, or else one inherited.
        let mut at = scope;
        let mut inherits = None;
        while let Some((class, owner)) = c.owner(at) {
            if c.scopes[class].names.contains_key(name) {
                let found = c.scopes[class].names[name].clone();
                return c.agreed(self, &found, class, 0);
            }
            if c.extending.contains(&*owner) && inherits.is_none() {
                inherits = Some(owner);
            }
            if class == 0 {
                break;
            }
            at = c.scopes[class].parent;
        }
        match inherits {
            Some(owner) if name.starts_with(char::is_lowercase) => {
                c.expr(TypeExpr::Field(owner.to_string(), name.to_string()))
            }
            _ => c.expr(TypeExpr::Name(name.to_string())),
        }
    }
}

impl Java {
    fn class<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let Some(name) = node.child_by_field_name("name") else {
            return scope;
        };
        let name = c.text(name);
        let inner = c.scope(scope, ScopeKind::Class(name.into()), node);
        type_parameters(c, node, inner);
        let mut supers = Vec::new();
        for clause in children(node) {
            match clause.kind() {
                "superclass" => supers.extend(clause.named_child(0)),
                "super_interfaces" | "extends_interfaces" => {
                    if let Some(list) = child_of(clause, &["type_list"]) {
                        supers.extend(children(list));
                    }
                }
                _ => {}
            }
        }
        let supers = supers
            .into_iter()
            .map(|s| c.written(self, s, inner))
            .filter(|&id| id != super::LOCAL)
            .collect();
        c.declare_type(TypeDecl {
            name: name.to_string(),
            line: line(node),
            interface: node.kind() == "interface_declaration",
            supers,
            ..TypeDecl::default()
        });
        // A record's components are fields and their accessors.
        if node.kind() == "record_declaration" {
            if let Some(parameters) = node.child_by_field_name("parameters") {
                for component in children(parameters) {
                    let (Some(kind), Some(field)) = (
                        component.child_by_field_name("type"),
                        component.child_by_field_name("name"),
                    ) else {
                        continue;
                    };
                    let value = c.written(self, kind, inner);
                    let field = c.text(field);
                    c.declare_member(name, field, component, value);
                    let accessor = c.expr(TypeExpr::Function(value));
                    c.declare_member(name, field, component, accessor);
                    c.bind(inner, field, 0, Bind::Ready(value));
                }
            }
        }
        inner
    }

    fn field<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
        let Some((class, owner)) = c.owner(scope) else {
            return;
        };
        let Some(kind) = node.child_by_field_name("type") else {
            return;
        };
        for declarator in children(node) {
            if declarator.kind() != "variable_declarator" {
                continue;
            }
            let Some(name) = declarator.child_by_field_name("name") else {
                continue;
            };
            let mut value = c.written(self, kind, scope);
            if declarator.child_by_field_name("dimensions").is_some() {
                value = c.container("Array", value);
            }
            let name = c.text(name);
            c.declare_member(&owner, name, declarator, value);
            c.bind(class, name, 0, Bind::Ready(value));
        }
    }
}

/// The `new T(…)` of a variable declared as `T`, without a class body.
fn constructs<'t>(
    c: &Collector<'_, 't>,
    kind: Option<Node<'t>>,
    declarator: Node<'t>,
) -> Option<Node<'t>> {
    let value = declarator.child_by_field_name("value")?;
    let made = value.child_by_field_name("type")?;
    let same = value.kind() == "object_creation_expression"
        && child_of(value, &["class_body"]).is_none()
        && declarator.child_by_field_name("dimensions").is_none()
        && c.text(made) == c.text(kind?);
    same.then_some(value)
}

/// The binding of a variable declared with `kind`, or `var`.
fn declared<'t>(
    c: &mut Collector<'_, 't>,
    kind: Option<Node<'t>>,
    declarator: Node<'t>,
) -> Bind<'t> {
    let value = declarator.child_by_field_name("value");
    match kind {
        Some(kind) if c.text(kind) != "var" => {
            if declarator.child_by_field_name("dimensions").is_some() {
                Bind::Unknown
            } else {
                Bind::Type(kind)
            }
        }
        _ => value.map_or(Bind::Unknown, Bind::Value),
    }
}

fn parameter<'t>(java: &Java, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
    // Record components are handled with the record.
    if node
        .parent()
        .and_then(|p| p.parent())
        .is_some_and(|p| p.kind() == "record_declaration")
    {
        return;
    }
    let (name, kind) = match node.kind() {
        "spread_parameter" => {
            let name = child_of(node, &["variable_declarator"])
                .and_then(|d| d.child_by_field_name("name"));
            (name, None)
        }
        "catch_formal_parameter" => {
            let kind = child_of(node, &["catch_type"]).filter(|t| t.named_child_count() == 1);
            (
                node.child_by_field_name("name"),
                kind.and_then(|t| t.named_child(0)),
            )
        }
        _ => (
            node.child_by_field_name("name"),
            node.child_by_field_name("type"),
        ),
    };
    let Some(name) = name else {
        return;
    };
    let bind = match kind {
        Some(kind) if node.child_by_field_name("dimensions").is_none() => {
            let value = c.written(java, kind, scope);
            Bind::Ready(value)
        }
        _ => Bind::Unknown,
    };
    c.local_name(name, scope);
    c.bind(scope, c.text(name), name.start_byte(), bind);
}

fn type_parameters<'t>(c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
    let Some(parameters) = node.child_by_field_name("type_parameters") else {
        return;
    };
    for parameter in children(parameters) {
        if let Some(name) = child_of(parameter, &["type_identifier", "identifier"]) {
            c.generic(scope, c.text(name));
        }
    }
}

fn import<'t>(c: &mut Collector<'_, 't>, node: Node<'t>) {
    let Some(path) = child_of(node, &["identifier", "scoped_identifier"]) else {
        return;
    };
    let name = path
        .child_by_field_name("name")
        .filter(|_| child_of(node, &["asterisk"]).is_none());
    let path = c.text(path);
    if let (Some(name), Some((from, _))) = (name, path.rsplit_once('.')) {
        let module = c.expr(TypeExpr::Import(from.to_string(), String::new()));
        c.access(name, Receiver::Ready(module), 0);
    }
    if child_of(node, &["asterisk"]).is_some() {
        c.facts.stars.push(path.to_string());
        let mut cursor = node.walk();
        if node.children(&mut cursor).any(|n| n.kind() == "static") {
            // May bring in any method.
            c.facts.names.push(("static.*".to_string(), super::LOCAL));
            c.local();
        }
        return;
    }
    let (from, name) = path.rsplit_once('.').unwrap_or(("", path));
    let value = c.expr(TypeExpr::Import(from.to_string(), name.to_string()));
    c.declare_name(name, value);
}
