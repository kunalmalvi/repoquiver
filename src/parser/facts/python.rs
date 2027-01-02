//! Facts from Python's grammar.

use tree_sitter::Node;

use super::{child_of, children, line, Bind, Collector, Language, Receiver, Returns, ScopeKind};
use crate::model::{TypeDecl, TypeExpr};

pub(super) struct Python;

/// The types of the language and their literals.
/// Annotations naming a collection whose first argument iterating it gives.
/// Iterating a mapping gives keys, so mappings are not among them.
const COLLECTIONS: [&str; 12] = [
    "Collection",
    "FrozenSet",
    "Generator",
    "Iterable",
    "Iterator",
    "List",
    "Sequence",
    "Set",
    "deque",
    "frozenset",
    "list",
    "set",
];
/// Decorators that leave what calling the function returns as it was.
const TRANSPARENT: [&str; 20] = [
    "abstractmethod",
    "cache",
    "cached_property",
    "classmethod",
    "dataclass",
    "deprecated",
    "final",
    "fixture",
    "lru_cache",
    "no_type_check",
    "overload",
    "override",
    "property",
    "singledispatch",
    "singledispatchmethod",
    "staticmethod",
    "total_ordering",
    "typing_override",
    "wraps",
    "mark",
];

impl<'t> Language<'t> for Python {
    fn enter(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        match node.kind() {
            "import_statement" | "import_from_statement" => {
                import(c, node, scope);
                // Module paths name no member.
                scope
            }
            "dotted_name" => {
                let imported = node.parent().is_some_and(|p| match p.kind() {
                    "import_statement" | "relative_import" => true,
                    "aliased_import" => p.parent().is_some_and(|g| g.kind() == "import_statement"),
                    "import_from_statement" => p.child_by_field_name("module_name") == Some(node),
                    _ => false,
                });
                if imported {
                    let path = c.expr(TypeExpr::NotAName);
                    let names = children(node);
                    // `import a.b` binds `a`; the rest are module names.
                    let skip = usize::from(node.parent().is_some_and(|p| {
                        p.kind() == "import_statement" || p.kind() == "aliased_import"
                    }));
                    for name in names.into_iter().skip(skip) {
                        c.access(name, Receiver::Ready(path), scope);
                    }
                }
                scope
            }
            "class_definition" => self.class(c, node, scope),
            "function_definition" => self.function(c, node, scope),
            "lambda" => {
                let inner = c.scope(scope, ScopeKind::Function, node);
                if let Some(parameters) = node.child_by_field_name("parameters") {
                    for parameter in children(parameters) {
                        bind_names(c, parameter, inner, Bind::Unknown);
                    }
                }
                inner
            }
            "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression" => {
                let inner = c.scope(scope, ScopeKind::Function, node);
                for clause in children(node) {
                    if clause.kind() == "for_in_clause" {
                        if let Some(left) = clause.child_by_field_name("left") {
                            let bind = clause
                                .child_by_field_name("right")
                                .map_or(Bind::Unknown, Bind::Item);
                            bind_loop(c, left, inner, bind);
                        }
                    }
                }
                inner
            }
            "for_statement" => {
                if let Some(left) = node.child_by_field_name("left") {
                    let bind = node
                        .child_by_field_name("right")
                        .map_or(Bind::Unknown, Bind::Item);
                    bind_loop(c, left, scope, bind);
                }
                scope
            }
            "assignment" => {
                self.assignment(c, node, scope);
                scope
            }
            "augmented_assignment" => scope,
            "named_expression" => {
                if let (Some(name), Some(value)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) {
                    c.bind(scope, c.text(name), name.start_byte(), Bind::Value(value));
                }
                scope
            }
            "with_item" => {
                let value = node.child_by_field_name("value");
                if let Some(pattern) = value.filter(|v| v.kind() == "as_pattern") {
                    let manager = pattern.named_child(0);
                    let alias =
                        child_of(pattern, &["as_pattern_target"]).and_then(|t| t.named_child(0));
                    if let (Some(manager), Some(alias)) = (manager, alias) {
                        if alias.kind() == "identifier" {
                            let bind = Bind::Entered(manager);
                            c.bind(scope, c.text(alias), alias.start_byte(), bind);
                        } else {
                            bind_names(c, alias, scope, Bind::Unknown);
                        }
                    }
                }
                scope
            }
            "except_clause" => {
                if let Some(pattern) = child_of(node, &["as_pattern"]) {
                    if let Some(alias) = child_of(pattern, &["as_pattern_target"]) {
                        bind_names(c, alias, scope, Bind::Unknown);
                    }
                }
                scope
            }
            "global_statement" | "nonlocal_statement" => {
                // The names are not local: nothing here is known of them.
                let function = c.function_scope(scope);
                for name in children(node) {
                    let text = c.text(name);
                    let value = c.expr(TypeExpr::Name(text.to_string()));
                    c.alias(function, text, 0, Bind::Ready(value));
                    c.global(function, text);
                }
                scope
            }
            "return_statement" => {
                if let Some(value) = node.named_child(0) {
                    c.returns(value, scope);
                }
                scope
            }
            "yield" => {
                if let Some(value) = node.named_child(0) {
                    c.returns(value, scope);
                }
                scope
            }
            "attribute" => {
                if let (Some(object), Some(name)) = (
                    node.child_by_field_name("object"),
                    node.child_by_field_name("attribute"),
                ) {
                    c.access(name, Receiver::Node(object), scope);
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
            "identifier" => {
                let name = c.text(node);
                c.name(self, name, scope, node.start_byte(), depth)
            }
            "attribute" => {
                let base = c.or_local(node.child_by_field_name("object"), |c, n| {
                    self.value(c, n, scope, next)
                });
                let name = c.field_text(node, "attribute");
                c.member_of(base, name)
            }
            "call" => {
                let Some(function) = node.child_by_field_name("function") else {
                    return c.local();
                };
                if c.text(function) == "super" {
                    return match c.owner(scope) {
                        Some((_, owner)) => c.expr(TypeExpr::Super(owner.to_string())),
                        None => c.local(),
                    };
                }
                let function = self.value(c, function, scope, next);
                c.call(function)
            }
            "await" | "parenthesized_expression" => {
                c.or_local(node.named_child(0), |c, n| self.value(c, n, scope, next))
            }
            "conditional_expression" | "boolean_operator" => {
                let parts: Vec<Node> = match node.kind() {
                    "boolean_operator" => children(node),
                    _ => {
                        let mut parts = children(node);
                        // The condition is in the middle.
                        if parts.len() == 3 {
                            parts.remove(1);
                        }
                        parts
                    }
                };
                let mut found = None;
                for part in parts {
                    if part.kind() == "none" {
                        continue;
                    }
                    let value = self.value(c, part, scope, next);
                    if found.is_some_and(|f| f != value) {
                        return c.local();
                    }
                    found = Some(value);
                }
                found.unwrap_or_else(|| c.local())
            }
            // A slice of a list is a list.
            "subscript"
                if node
                    .child_by_field_name("subscript")
                    .is_some_and(|s| s.kind() == "slice") =>
            {
                let base = node.child_by_field_name("value");
                c.or_local(base, |c, n| self.value(c, n, scope, next))
            }
            "subscript" => {
                let base = c.or_local(node.child_by_field_name("value"), |c, n| {
                    self.value(c, n, scope, next)
                });
                c.item(base)
            }
            "string" | "concatenated_string" => {
                let bytes = c
                    .text(node)
                    .trim_start_matches(['r', 'R', 'f', 'F', 'u', 'U']);
                if bytes.starts_with(['b', 'B']) {
                    c.builtin("bytes")
                } else {
                    c.builtin("str")
                }
            }
            "integer" => c.builtin("int"),
            "float" => c.builtin("float"),
            "true" | "false" => c.builtin("bool"),
            "none" => c.builtin("None"),
            "dictionary" | "dictionary_comprehension" => c.builtin("dict"),
            "set" | "set_comprehension" => c.builtin("set"),
            "list" | "list_comprehension" => {
                let element = c.local();
                c.container("list", element)
            }
            "tuple" => c.builtin("tuple"),
            _ => c.local(),
        }
    }

    fn annotation(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> u32 {
        match node.kind() {
            "type" => c.or_local(node.named_child(0), |c, n| c.written(self, n, scope)),
            "identifier" => {
                let name = c.text(node);
                self.annotated_name(c, name, scope)
            }
            "attribute" => {
                let name: String = c.text(node).split_whitespace().collect();
                self.annotated_name(c, &name, scope)
            }
            "none" => c.builtin("None"),
            "string" => {
                let text = c.text(node).trim_matches(['"', '\'']);
                self.annotation_text(c, text, scope, 0)
            }
            "binary_operator" => {
                let parts: Vec<Node> = children(node)
                    .into_iter()
                    .filter(|p| p.kind() != "none")
                    .collect();
                match parts[..] {
                    [only] => c.written(self, only, scope),
                    _ => c.local(),
                }
            }
            "subscript" | "generic_type" => {
                let text: String = c.text(node).split_whitespace().collect();
                self.annotation_text(c, &text, scope, 0)
            }
            _ => c.local(),
        }
    }

    fn ordered(&self) -> bool {
        false
    }
}

impl Python {
    fn annotated_name(&self, c: &mut Collector, name: &str, scope: usize) -> u32 {
        let last = name.rsplit('.').next().unwrap_or(name);
        if last == "Any" || c.is_generic(scope, name) {
            c.local()
        } else if last == "Self" {
            let this = c.scopes[scope].this.clone();
            if this.is_empty() {
                c.local()
            } else {
                c.expr(TypeExpr::SelfType(this.to_string()))
            }
        } else {
            // A value annotated `list` may be of a class that extends it,
            // which a `[]` written out cannot be.
            c.named(name)
        }
    }

    /// `Optional[Foo]`, `"Foo | None"`, `list[Foo]` written out.
    fn annotation_text(&self, c: &mut Collector, text: &str, scope: usize, depth: u8) -> u32 {
        if depth > 4 {
            return c.local();
        }
        let text: String = text.split_whitespace().collect();
        let text = text.trim_matches(['"', '\'']);
        let alternatives = top_level(text, '|');
        if alternatives.len() > 1 {
            let mut named: Vec<&str> = alternatives.into_iter().filter(|a| *a != "None").collect();
            return match named.pop() {
                Some(only) if named.is_empty() => self.annotation_text(c, only, scope, depth + 1),
                _ => c.local(),
            };
        }
        let Some((head, rest)) = text.split_once('[') else {
            let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
            return if !text.is_empty() && text.chars().all(word) {
                self.annotated_name(c, text, scope)
            } else {
                c.local()
            };
        };
        let arguments = top_level(rest.strip_suffix(']').unwrap_or(rest), ',');
        let head_name = head.rsplit('.').next().unwrap_or(head);
        match head_name {
            "Optional" | "Annotated" | "Final" | "ClassVar" | "Required" | "NotRequired" => {
                let argument = arguments.first().copied().unwrap_or_default();
                self.annotation_text(c, argument, scope, depth + 1)
            }
            "Union" => {
                let named: Vec<&str> = arguments.into_iter().filter(|a| *a != "None").collect();
                match named[..] {
                    [only] => self.annotation_text(c, only, scope, depth + 1),
                    _ => c.local(),
                }
            }
            "type" | "Type" => {
                let argument = arguments.first().copied().unwrap_or_default().trim();
                let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
                if !argument.is_empty()
                    && argument.chars().all(word)
                    && !c.is_generic(scope, argument)
                {
                    let mut parts = argument.split('.');
                    let first = parts.next().unwrap_or_default();
                    let mut value = c.expr(TypeExpr::Name(first.to_string()));
                    for part in parts {
                        value = c.member_of(value, part);
                    }
                    value
                } else {
                    c.local()
                }
            }
            _ if COLLECTIONS.contains(&head_name) => {
                let element = arguments.first().copied().unwrap_or_default();
                let element = self.annotation_text(c, element, scope, depth + 1);
                c.container(head_name, element)
            }
            "Dict" | "dict" => c.named("dict"),
            _ => self.annotated_name(c, head, scope),
        }
    }

    fn class<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let Some(name) = node.child_by_field_name("name") else {
            return scope;
        };
        let name = c.text(name);
        let outer = c.function_scope(scope);
        if outer != 0 {
            c.bind(outer, name, node.start_byte(), Bind::Unknown);
        }
        let inner = c.scope(scope, ScopeKind::Class(name.into()), node);
        let mut supers = Vec::new();
        if let Some(bases) = node.child_by_field_name("superclasses") {
            for base in children(bases) {
                match base.kind() {
                    "identifier" | "attribute" => {
                        supers.push(self.value(c, base, scope, 0));
                    }
                    "subscript" => {
                        if let Some(value) = base.child_by_field_name("value") {
                            supers.push(self.value(c, value, scope, 0));
                        }
                    }
                    "keyword_argument" => {}
                    _ => supers.push(c.builtin("unknown")),
                }
            }
        }
        let methods: Vec<&str> = node
            .child_by_field_name("body")
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .map(|m| m.child_by_field_name("definition").unwrap_or(m))
            .filter(|m| m.kind() == "function_definition")
            .map(|m| c.field_text(m, "name"))
            .collect();
        c.declare_type(TypeDecl {
            name: name.to_string(),
            line: line(node),
            supers,
            open: methods.contains(&"__getattr__") || methods.contains(&"__getattribute__"),
            ..TypeDecl::default()
        });
        inner
    }

    fn function<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) -> usize {
        let name = c.field_text(node, "name");
        let inner = c.scope(scope, ScopeKind::Function, node);
        let decorators: Vec<&str> = node
            .parent()
            .filter(|p| p.kind() == "decorated_definition")
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.kind() == "decorator")
            .map(|d| c.text(d).trim_start_matches('@').trim())
            .collect();
        let decorated = |wanted: &str| {
            decorators.iter().any(|d| {
                let head = d.split('(').next().unwrap_or(d);
                head.rsplit('.').next() == Some(wanted)
            })
        };
        let fixture = decorated("fixture");
        // Other decorators may wrap the body; explicit return annotations still
        // describe the function's return type, while unannotated wrapped bodies
        // stay unknown.
        let wrapped = decorators.iter().any(|d| {
            let head = d.split('(').next().unwrap_or(d);
            !TRANSPARENT.contains(&head.rsplit('.').next().unwrap_or(head))
        });
        let written = node.child_by_field_name("return_type");
        let returns = match written {
            Some(t) => Returns::Written(t),
            None if !wrapped => Returns::Values(Vec::new()),
            None => Returns::Ready(c.local()),
        };
        let class = match &c.scopes[scope].kind {
            ScopeKind::Class(owner) => Some(owner.clone()),
            _ => None,
        };
        if let Some(owner) = &class {
            if decorated("property") || decorated("cached_property") {
                match written {
                    Some(t) => {
                        let value = c.written(self, t, scope);
                        c.declare_member(owner, name, node, value);
                    }
                    None => {
                        c.declare_property(owner, name, node, inner, Returns::Values(Vec::new()));
                    }
                }
            } else {
                c.declare_method(owner, name, node, inner, returns);
            }
        } else if c.function_scope(scope) == 0 {
            if fixture {
                c.declare_function(&format!("fixture:{name}"), inner, returns);
                let returns = match written {
                    Some(t) => Returns::Written(t),
                    None => Returns::Values(Vec::new()),
                };
                c.declare_function(name, inner, returns);
            } else {
                c.declare_function(name, inner, returns);
            }
        } else {
            c.bind(
                c.function_scope(scope),
                name,
                node.start_byte(),
                Bind::Unknown,
            );
        }

        // Which files pytest passes fixtures into is checked by the search.
        let takes_fixtures = fixture || name.starts_with("test");
        let Some(parameters) = node.child_by_field_name("parameters") else {
            return inner;
        };
        for (at, parameter) in children(parameters).into_iter().enumerate() {
            let (name_node, bind) = match parameter.kind() {
                "identifier" => (Some(parameter), None),
                "typed_parameter" => {
                    let name = parameter.named_child(0);
                    let kind = parameter.child_by_field_name("type");
                    let splat = name.map(|n| n.kind()).unwrap_or_default();
                    let bind = match (splat, kind) {
                        ("list_splat_pattern", _) => Some(Bind::Ready(c.builtin("tuple"))),
                        ("dictionary_splat_pattern", _) => Some(Bind::Ready(c.builtin("dict"))),
                        (_, Some(kind)) => Some(Bind::Type(kind)),
                        _ => None,
                    };
                    let name = name.map(|n| match n.kind() {
                        "identifier" => n,
                        _ => n.named_child(0).unwrap_or(n),
                    });
                    (name, bind)
                }
                "typed_default_parameter" => (
                    parameter.child_by_field_name("name"),
                    parameter.child_by_field_name("type").map(Bind::Type),
                ),
                "default_parameter" => (parameter.child_by_field_name("name"), None),
                "list_splat_pattern" => (
                    parameter.named_child(0),
                    Some(Bind::Ready(c.builtin("tuple"))),
                ),
                "dictionary_splat_pattern" => (
                    parameter.named_child(0),
                    Some(Bind::Ready(c.builtin("dict"))),
                ),
                _ => (None, None),
            };
            let Some(name_node) = name_node.filter(|n| n.kind() == "identifier") else {
                continue;
            };
            let text = c.text(name_node);
            let bind = match bind {
                Some(bind) => bind,
                // The first parameter of a method is the instance or class.
                None if at == 0 && class.is_some() && !decorated("staticmethod") => {
                    let owner = class.as_deref().unwrap_or_default().to_string();
                    let value = if decorated("classmethod") || name == "__init_subclass__" {
                        c.expr(TypeExpr::SelfClass(owner))
                    } else {
                        c.expr(TypeExpr::SelfType(owner))
                    };
                    Bind::Ready(value)
                }
                None if takes_fixtures && parameter.kind() == "identifier" => {
                    // The fixture of the name, not a local of its own.
                    let fixture = c.expr(TypeExpr::Fixture(text.to_string()));
                    c.alias(inner, text, name_node.start_byte(), Bind::Ready(fixture));
                    continue;
                }
                None => Bind::Unknown,
            };
            c.local_name(name_node, inner);
            c.bind(inner, text, name_node.start_byte(), bind);
        }
        inner
    }

    fn assignment<'t>(&self, c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        let kind = node.child_by_field_name("type");
        // `a = b = value` gives both the value.
        let mut value = node.child_by_field_name("right");
        while let Some(chained) = value.filter(|v| v.kind() == "assignment") {
            value = chained.child_by_field_name("right");
        }
        let bind = kind
            .map(Bind::Type)
            .or(value.map(Bind::Value))
            .unwrap_or(Bind::Unknown);
        let class = match &c.scopes[scope].kind {
            ScopeKind::Class(owner) => Some(owner.clone()),
            _ => None,
        };
        match left.kind() {
            "identifier" => {
                let name = c.text(left);
                if c.is_global(scope, name) {
                    // The value may name the function's own locals, so only
                    // that the module's name can change is recorded.
                    c.bind(0, name, left.start_byte(), Bind::Unknown);
                    return;
                }
                if class.is_none() {
                    c.local_name(left, scope);
                }
                if let Some(owner) = &class {
                    match kind {
                        Some(kind) => {
                            let value = c.written(self, kind, scope);
                            c.declare_member(owner, name, node, value);
                        }
                        None => c.assign_field(owner, name, node, bind, scope),
                    }
                }
                c.bind(scope, name, left.start_byte(), bind);
            }
            "attribute" => {
                let object = left.child_by_field_name("object");
                let attribute = left.child_by_field_name("attribute");
                let (Some(object), Some(attribute)) = (object, attribute) else {
                    return;
                };
                if !matches!(c.text(object), "self" | "cls") {
                    return;
                }
                if let Some((_, owner)) = c.owner(scope) {
                    let name = c.text(attribute);
                    match kind {
                        Some(kind) => {
                            let value = c.written(self, kind, scope);
                            c.declare_member(&owner, name, node, value);
                        }
                        None => c.assign_field(&owner, name, node, bind, scope),
                    }
                }
            }
            "pattern_list" | "tuple_pattern" | "list_pattern" => {
                bind_names(c, left, scope, Bind::Unknown);
            }
            _ => {}
        }
    }
}

/// Splits at `separator` outside brackets.
fn top_level(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (at, c) in text.char_indices() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            _ if c == separator && depth == 0 => {
                parts.push(&text[start..at]);
                start = at + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

fn bind_loop<'t>(c: &mut Collector<'_, 't>, left: Node<'t>, scope: usize, bind: Bind<'t>) {
    if left.kind() == "identifier" {
        c.bind(scope, c.text(left), left.start_byte(), bind);
    } else {
        bind_names(c, left, scope, Bind::Unknown);
    }
}

fn bind_names<'t>(c: &mut Collector<'_, 't>, pattern: Node<'t>, scope: usize, bind: Bind<'t>) {
    let mut pending = vec![pattern];
    while let Some(part) = pending.pop() {
        match part.kind() {
            "identifier" => c.bind(scope, c.text(part), part.start_byte(), bind),
            "attribute" | "subscript" => {}
            _ => pending.extend(children(part)),
        }
    }
}

fn import<'t>(c: &mut Collector<'_, 't>, node: Node<'t>, scope: usize) {
    let from = node
        .child_by_field_name("module_name")
        .map(|m| c.text(m).split_whitespace().collect::<String>());
    if child_of(node, &["wildcard_import"]).is_some() {
        if let Some(from) = from {
            c.facts.stars.push(from);
        }
        return;
    }
    let mut cursor = node.walk();
    let names: Vec<Node> = node.children_by_field_name("name", &mut cursor).collect();
    for name in names {
        let (imported, alias) = match name.kind() {
            "aliased_import" => (
                name.child_by_field_name("name"),
                name.child_by_field_name("alias"),
            ),
            _ => (Some(name), None),
        };
        let Some(imported) = imported else {
            continue;
        };
        let path = c.text(imported);
        // The imported name is the module's.
        if let (Some(from), Some(last)) = (
            &from,
            imported.named_child(imported.named_child_count().saturating_sub(1)),
        ) {
            let module = c.expr(TypeExpr::Import(from.clone(), String::new()));
            c.access(last, Receiver::Ready(module), scope);
        }
        let (local, value) = match (&from, alias) {
            (Some(from), alias) => {
                let local = alias.map_or(path, |a| c.text(a));
                let value = TypeExpr::Import(from.clone(), path.to_string());
                (local, value)
            }
            (None, Some(alias)) => (
                c.text(alias),
                TypeExpr::Import(path.to_string(), String::new()),
            ),
            (None, None) => {
                let first = path.split('.').next().unwrap_or(path);
                (first, TypeExpr::Import(first.to_string(), String::new()))
            }
        };
        let value = c.expr(value);
        if scope == 0 {
            c.declare_name(local, value);
        } else {
            c.alias(scope, local, 0, Bind::Ready(value));
        }
    }
}
