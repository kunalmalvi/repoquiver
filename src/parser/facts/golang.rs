//! Facts from Go's grammar.

use tree_sitter::Node;

use super::{child_of, children, line, Bind, Collector, Language, Receiver, Returns, ScopeKind};
use crate::model::{TypeDecl, TypeExpr};

pub(super) struct Go;

/// The types of the language itself, none of which has methods.
const BUILTINS: [&str; 20] = [
    "bool",
    "byte",
    "complex64",
    "complex128",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "comparable",
];

impl<'t> Language<'t> for Go {
    fn enter(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        match node.kind() {
            "package_clause" => {
                if let Some(name) = node.named_child(0) {
                    c.facts.package = c.text(name).to_string();
                }
                scope
            }
            "import_spec" => {
                import(c, node);
                scope
            }
            "type_spec" | "type_alias" => {
                self.declaration(c, node, scope);
                scope
            }
            "function_declaration" | "method_declaration" | "func_literal" => {
                self.function(c, node, scope)
            }
            "var_spec" | "const_spec" => {
                let names: Vec<Node> = {
                    let mut cursor = node.walk();
                    node.children_by_field_name("name", &mut cursor).collect()
                };
                let kind = node.child_by_field_name("type");
                let values = node
                    .child_by_field_name("value")
                    .map(children)
                    .unwrap_or_default();
                for (at, name) in names.iter().enumerate() {
                    let bind = match kind {
                        Some(kind) => Bind::Type(kind),
                        None => nth_value(&values, names.len(), at),
                    };
                    c.local_name(*name, scope);
                    c.bind(scope, c.text(*name), name.start_byte(), bind);
                }
                scope
            }
            "short_var_declaration" => {
                let left = node.child_by_field_name("left").map(children);
                let right = node
                    .child_by_field_name("right")
                    .map(children)
                    .unwrap_or_default();
                let left = left.unwrap_or_default();
                for (at, name) in left.iter().enumerate() {
                    if name.kind() == "identifier" {
                        c.local_name(*name, scope);
                        let bind = nth_value(&right, left.len(), at);
                        c.bind(scope, c.text(*name), name.start_byte(), bind);
                    }
                }
                scope
            }
            "range_clause" => {
                let left = node.child_by_field_name("left").map(children);
                let right = node.child_by_field_name("right");
                for (at, name) in left.unwrap_or_default().into_iter().enumerate() {
                    let bind = match right {
                        Some(right) if at == 1 => Bind::Item(right),
                        _ => Bind::Unknown,
                    };
                    c.bind(scope, c.text(name), name.start_byte(), bind);
                }
                scope
            }
            "receive_statement" => {
                if let Some(left) = node.child_by_field_name("left") {
                    for name in children(left) {
                        c.bind(scope, c.text(name), name.start_byte(), Bind::Unknown);
                    }
                }
                scope
            }
            "type_case" => {
                let inner = c.scope(scope, ScopeKind::Block, node);
                // `switch v := x.(type)` types `v` by the case.
                let switch = node.parent();
                let alias = switch.and_then(|s| s.child_by_field_name("alias"));
                if let Some(name) = alias.and_then(|a| a.named_child(0)) {
                    let types: Vec<Node> = {
                        let mut cursor = node.walk();
                        node.children_by_field_name("type", &mut cursor).collect()
                    };
                    let bind = match types[..] {
                        [only] => Bind::Type(only),
                        _ => Bind::Unknown,
                    };
                    c.bind(inner, c.text(name), node.start_byte(), bind);
                }
                inner
            }
            "block"
            | "if_statement"
            | "for_statement"
            | "expression_switch_statement"
            | "type_switch_statement"
            | "expression_case"
            | "default_case"
            | "communication_case" => c.scope(scope, ScopeKind::Block, node),
            "return_statement" => scope,
            "selector_expression" => {
                if let (Some(operand), Some(name)) = (
                    node.child_by_field_name("operand"),
                    node.child_by_field_name("field"),
                ) {
                    c.access(name, Receiver::Node(operand), scope);
                }
                scope
            }
            "qualified_type" => {
                if let (Some(package), Some(name)) = (
                    node.child_by_field_name("package"),
                    node.child_by_field_name("name"),
                ) {
                    c.access(name, Receiver::Node(package), scope);
                }
                scope
            }
            // `T{Field: v}` names a field of `T`.
            "keyed_element" => {
                let literal = node.parent().and_then(|p| p.parent());
                let kind = literal
                    .filter(|l| l.kind() == "composite_literal")
                    .and_then(|l| l.child_by_field_name("type"));
                if let (Some(kind), Some(key)) = (kind, node.named_child(0)) {
                    let key = key.named_child(0).unwrap_or(key);
                    if key.kind() == "identifier" || key.kind() == "field_identifier" {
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
        let child = |c: &mut Collector<'_, 't>, field: &str| match node.child_by_field_name(field) {
            Some(n) => self.value(c, n, scope, next),
            None => c.local(),
        };
        match node.kind() {
            "identifier" | "package_identifier" | "type_identifier" => {
                let name = c.text(node);
                c.name(self, name, scope, node.start_byte(), depth)
            }
            "selector_expression" => {
                let base = child(c, "operand");
                let name = c.field_text(node, "field");
                c.member_of(base, name)
            }
            "call_expression" => self.call(c, node, scope, depth),
            "composite_literal" => {
                let kind = c.or_local(node.child_by_field_name("type"), |c, t| {
                    c.written(self, t, scope)
                });
                constructed(c, kind)
            }
            "unary_expression" => {
                let operand = child(c, "operand");
                if c.field_text(node, "operator") == "<-" {
                    c.item(operand)
                } else {
                    operand
                }
            }
            "parenthesized_expression" => {
                c.or_local(node.named_child(0), |c, n| self.value(c, n, scope, next))
            }
            "type_assertion_expression" => c.or_local(node.child_by_field_name("type"), |c, t| {
                c.written(self, t, scope)
            }),
            "index_expression" => {
                let operand = child(c, "operand");
                c.item(operand)
            }
            "slice_expression" => child(c, "operand"),
            "interpreted_string_literal" | "raw_string_literal" => c.builtin("string"),
            "int_literal" | "float_literal" | "rune_literal" | "true" | "false" => {
                c.builtin("primitive")
            }
            "func_literal" => {
                let result = c.or_local(node.child_by_field_name("result"), |c, r| {
                    first_result(self, c, r, scope)
                });
                c.expr(TypeExpr::Function(result))
            }
            _ => c.local(),
        }
    }

    fn annotation(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> u32 {
        match node.kind() {
            "type_identifier" | "identifier" => {
                let name = c.text(node);
                if c.is_generic(scope, name) {
                    c.local()
                } else if BUILTINS.contains(&name) {
                    c.builtin(name)
                } else {
                    c.named(name)
                }
            }
            "qualified_type" => {
                let package = c.field_text(node, "package");
                let name = c.field_text(node, "name");
                c.named(&format!("{package}.{name}"))
            }
            "pointer_type" => {
                let inner = c.or_local(node.named_child(0), |c, t| c.written(self, t, scope));
                // `*pkg.T` is never an interface, unlike a bare `pkg.T`.
                match c.facts.exprs.get(inner as usize) {
                    Some(TypeExpr::Named(name)) if name.contains('.') => {
                        let name = format!("*{name}");
                        c.named(&name)
                    }
                    _ => inner,
                }
            }
            "parenthesized_type" => {
                c.or_local(node.named_child(0), |c, t| c.written(self, t, scope))
            }
            "generic_type" => c.or_local(node.child_by_field_name("type"), |c, t| {
                c.written(self, t, scope)
            }),
            "slice_type" | "array_type" | "implicit_length_array_type" => {
                let element = c.or_local(node.child_by_field_name("element"), |c, t| {
                    c.written(self, t, scope)
                });
                c.container("slice", element)
            }
            "map_type" => {
                let element = c.or_local(node.child_by_field_name("value"), |c, t| {
                    c.written(self, t, scope)
                });
                c.container("map", element)
            }
            "channel_type" => {
                let element = c.or_local(node.child_by_field_name("value"), |c, t| {
                    c.written(self, t, scope)
                });
                c.container("chan", element)
            }
            "function_type" => {
                let result = c.or_local(node.child_by_field_name("result"), |c, r| {
                    first_result(self, c, r, scope)
                });
                c.expr(TypeExpr::Function(result))
            }
            _ => c.local(),
        }
    }
}

impl Go {
    fn call<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize, depth: u8) -> u32 {
        let Some(function) = node.child_by_field_name("function") else {
            return c.local();
        };
        let arguments = node.child_by_field_name("arguments").map(children);
        let first = arguments.and_then(|a| a.first().copied());
        if function.kind() == "identifier" {
            match c.text(function) {
                "new" => {
                    let kind = c.or_local(first, |c, t| c.written(self, t, scope));
                    return constructed(c, kind);
                }
                "make" => {
                    return c.or_local(first, |c, t| c.written(self, t, scope));
                }
                "append" => {
                    return c.or_local(first, |c, a| self.value(c, a, scope, depth + 1));
                }
                _ => {}
            }
        }
        // `(*T)(x)` converts.
        if function.kind() == "parenthesized_expression" {
            let inner = function.named_child(0);
            if let Some(pointer) = inner.filter(|i| i.kind() == "unary_expression") {
                if let Some(operand) = pointer.child_by_field_name("operand") {
                    let value = self.value(c, operand, scope, depth + 1);
                    return c.call(value);
                }
            }
        }
        let value = self.value(c, function, scope, depth + 1);
        c.call(value)
    }

    fn function<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let inner = c.scope(scope, ScopeKind::Function, node);
        type_parameters(c, node, inner);
        let result = c.or_local(node.child_by_field_name("result"), |c, r| {
            first_result(self, c, r, inner)
        });
        for field in ["receiver", "parameters", "result"] {
            let Some(list) = node.child_by_field_name(field) else {
                continue;
            };
            if list.kind() != "parameter_list" {
                continue;
            }
            for parameter in children(list) {
                let variadic = parameter.kind() == "variadic_parameter_declaration";
                let kind = parameter.child_by_field_name("type");
                let mut cursor = parameter.walk();
                let names: Vec<Node> = parameter
                    .children_by_field_name("name", &mut cursor)
                    .collect();
                for name in names {
                    let bind = match kind {
                        Some(kind) if variadic => {
                            let element = c.written(self, kind, inner);
                            Bind::Ready(c.container("slice", element))
                        }
                        Some(kind) => Bind::Type(kind),
                        None => Bind::Unknown,
                    };
                    c.local_name(name, inner);
                    c.bind(inner, c.text(name), name.start_byte(), bind);
                }
            }
        }
        let name = c.field_text(node, "name");
        match node.kind() {
            "function_declaration" => c.declare_function(name, inner, Returns::Ready(result)),
            "method_declaration" => {
                let owner = receiver_type(c, node);
                if !owner.is_empty() {
                    c.declare_method(owner, name, node, inner, Returns::Ready(result));
                }
            }
            _ => {}
        }
        inner
    }

    fn declaration<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = c.text(name);
        // Types declared inside functions are only used there.
        let inner = c.scope(scope, ScopeKind::Block, node);
        type_parameters(c, node, inner);
        let mut declared = TypeDecl {
            name: name.to_string(),
            line: line(node),
            ..TypeDecl::default()
        };
        let Some(kind) = node.child_by_field_name("type") else {
            return;
        };
        match kind.kind() {
            "struct_type" => {
                let list = child_of(kind, &["field_declaration_list"]);
                for field in list.map(children).unwrap_or_default() {
                    if field.kind() != "field_declaration" {
                        continue;
                    }
                    let Some(of) = field.child_by_field_name("type") else {
                        continue;
                    };
                    let value = c.written(self, of, inner);
                    let mut cursor = field.walk();
                    let names: Vec<Node> =
                        field.children_by_field_name("name", &mut cursor).collect();
                    if names.is_empty() {
                        // Embedded: its members are promoted.
                        declared.supers.push(value);
                        let embedded = c.text(of).trim_start_matches('*');
                        let embedded = embedded.split('[').next().unwrap_or_default();
                        let embedded = embedded.rsplit('.').next().unwrap_or_default();
                        c.declare_member(name, embedded, field, value);
                    }
                    for field_name in names {
                        c.declare_member(name, c.text(field_name), field, value);
                    }
                }
            }
            "interface_type" => {
                declared.interface = true;
                for element in children(kind) {
                    match element.kind() {
                        "method_elem" => {
                            let method = c.field_text(element, "name");
                            let result = c
                                .or_local(element.child_by_field_name("result"), |c, r| {
                                    first_result(self, c, r, inner)
                                });
                            c.declare_method(name, method, element, inner, Returns::Ready(result));
                        }
                        "type_elem" => {
                            let embedded = c
                                .or_local(element.named_child(0), |c, t| c.written(self, t, inner));
                            // A union constraint is not embedding.
                            if element.named_child_count() == 1 {
                                declared.supers.push(embedded);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "slice_type" | "array_type" | "map_type" | "channel_type" => {
                let value = c.written(self, kind, inner);
                if let Some(TypeExpr::Container(_, element)) = c.facts.exprs.get(value as usize) {
                    declared.element = Some(*element);
                }
            }
            "type_identifier" | "qualified_type" if node.kind() == "type_alias" => {
                declared.supers.push(c.written(self, kind, inner));
            }
            _ => {}
        }
        declared.supers.retain(|&id| !c.is_local(id));
        c.declare_type(declared);
    }
}

/// What a composite literal or `new` of a written type builds.
fn constructed(c: &mut Collector, kind: u32) -> u32 {
    match c.facts.exprs.get(kind as usize) {
        Some(TypeExpr::Named(name)) => {
            let name = name.clone();
            c.expr(TypeExpr::New(name))
        }
        _ => kind,
    }
}

/// The type of a function's first result.
fn first_result<'t>(go: &Go, c: &mut Collector<'_, 't>, result: Node<'t>, scope: usize) -> u32 {
    let first = if result.kind() == "parameter_list" {
        result
            .named_child(0)
            .and_then(|p| p.child_by_field_name("type"))
    } else {
        Some(result)
    };
    c.or_local(first, |c, t| c.written(go, t, scope))
}

/// The value given to the name at `at` of `names` names.
fn nth_value<'t>(values: &[Node<'t>], names: usize, at: usize) -> Bind<'t> {
    match values {
        // `x, err := f()`: the first result is the function's.
        [only] if names > 1 && at == 0 => Bind::Value(*only),
        _ if values.len() == names => Bind::Value(values[at]),
        _ => Bind::Unknown,
    }
}

/// The type a method belongs to, without pointer or type arguments.
fn receiver_type<'a>(c: &Collector<'a, '_>, method: Node) -> &'a str {
    let parameter = method
        .child_by_field_name("receiver")
        .and_then(|list| child_of(list, &["parameter_declaration"]));
    let mut kind = parameter.and_then(|p| p.child_by_field_name("type"));
    while let Some(node) = kind {
        kind = match node.kind() {
            "pointer_type" | "parenthesized_type" => node.named_child(0),
            "generic_type" => node.child_by_field_name("type"),
            _ => return c.text(node),
        };
    }
    ""
}

fn type_parameters<'t>(c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
    // A method's receiver can name the type's parameters too.
    if node.kind() == "method_declaration" {
        let receiver = node
            .child_by_field_name("receiver")
            .and_then(|list| child_of(list, &["parameter_declaration"]))
            .and_then(|p| p.child_by_field_name("type"));
        let generic = receiver.map(|r| {
            if r.kind() == "pointer_type" {
                r.named_child(0).unwrap_or(r)
            } else {
                r
            }
        });
        let arguments = generic
            .filter(|g| g.kind() == "generic_type")
            .and_then(|g| g.child_by_field_name("type_arguments"));
        for argument in arguments.map(children).unwrap_or_default() {
            c.generic(scope, c.text(argument));
        }
    }
    let Some(parameters) = node.child_by_field_name("type_parameters") else {
        return;
    };
    for parameter in children(parameters) {
        let mut cursor = parameter.walk();
        for name in parameter.children_by_field_name("name", &mut cursor) {
            c.generic(scope, c.text(name));
        }
    }
}

fn import(c: &mut Collector, node: Node) {
    let path = c
        .field_text(node, "path")
        .trim_matches(['"', '`'])
        .to_string();
    let alias = c.field_text(node, "name");
    match alias {
        "_" => {}
        "." => c.facts.stars.push(path),
        _ => {
            let local = if alias.is_empty() {
                package_of_path(&path)
            } else {
                alias
            };
            let value = c.expr(TypeExpr::Import(path.clone(), String::new()));
            c.declare_name(local, value);
        }
    }
}

/// The package an import path is named for: its last element, but the one
/// before a major version.
fn package_of_path(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or_default();
    let version = last
        .strip_prefix('v')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    match parts.next() {
        Some(before) if version => before,
        _ => last.split_once(".v").map_or(last, |(name, _)| name),
    }
}
