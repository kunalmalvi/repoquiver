//! JavaScript, TypeScript, and TSX.

use std::collections::HashMap;

use tree_sitter::Node;

use super::tree::{
    child_of_kind, children, field, named, preorder, start_line, symbol, traverse, Builder, Source,
};

/// A line this long holding this many declarations is generated code.
const BUNDLE_LINE_BYTES: usize = 500;
const BUNDLE_LINE_SYMBOLS: usize = 5;

#[derive(Clone, Default)]
struct Scope<'t> {
    /// Class whose body is being walked.
    class: &'t str,
    /// Inside a function body.
    local: bool,
    /// Directly under `export`.
    exported: bool,
    /// The statement carrying the doc comment and `export` keyword.
    outer: Option<Node<'t>>,
    /// Set on a variable declarator: its statement, and whether that statement
    /// declares several names.
    statement: Option<(Node<'t>, bool)>,
}

impl Scope<'_> {
    /// The scope for the contents of a declaration.
    fn inner(&self) -> Self {
        Scope {
            local: self.local,
            ..Scope::default()
        }
    }

    fn local_only() -> Self {
        Scope {
            local: true,
            ..Scope::default()
        }
    }
}

type Queue<'t> = Vec<(Node<'t>, Scope<'t>)>;

pub(super) fn extract<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    preorder(root, Scope::default(), |node, scope, next| {
        visit(source, node, scope, next, out)
    });
    collect_imports(source, root, out);
}

/// Applied once all symbols are known: drops minified names and marks symbols
/// exported by a later `export { name }` or `export default name`.
pub(super) fn finish(source: &Source, out: &mut Builder) {
    let mut per_line: HashMap<usize, usize> = HashMap::new();
    for s in &out.result.symbols {
        *per_line.entry(s.location.line).or_default() += 1;
    }
    out.result.symbols.retain(|s| {
        let line = s.location.line;
        per_line[&line] <= BUNDLE_LINE_SYMBOLS
            || source
                .lines
                .get(line - 1)
                .is_none_or(|text| text.len() <= BUNDLE_LINE_BYTES)
    });
    let mut symbols = std::mem::take(&mut out.result.symbols);
    for s in &mut symbols {
        if s.parent.is_empty() && out.has_export(&s.name) {
            s.exported = true;
        }
    }
    out.result.symbols = symbols;
}

/// Imports wherever they appear: statements, `require` in an `extends` clause,
/// or `import()` in a type.
fn collect_imports(source: &Source, root: Node, out: &mut Builder) {
    traverse(root, |node| {
        match node.kind() {
            "import_statement" if node.is_named() => {
                let from = field(node, "source").or_else(|| {
                    child_of_kind(node, "import_require_clause").and_then(|c| field(c, "source"))
                });
                add_import(out, string_value(source, from), type_only(node));
            }
            "export_statement" => {
                let from = string_value(source, field(node, "source"));
                add_import(out, from, type_only(node));
            }
            "import_type" => {
                out.add_type_import(string_value(source, child_of_kind(node, "string")));
            }
            "call_expression" => {
                let function = field(node, "function");
                if source.text_of(function) == "require"
                    || function.is_some_and(|f| f.kind() == "import")
                {
                    let argument = field(node, "arguments")
                        .and_then(|a| named(a).into_iter().find(|n| n.kind() != "comment"));
                    add_import(out, string_value(source, argument), in_type_query(node));
                }
            }
            _ => {}
        }
        true
    });
}

fn add_import(out: &mut Builder, from: &str, type_only: bool) {
    if type_only {
        out.add_type_import(from);
    } else {
        out.add_import(from);
    }
}

/// Whether an import or re-export is erased with the types: `import type`, or a
/// list in which every name is marked `type`.
fn type_only(statement: Node) -> bool {
    let marked = |node: Node| children(node).iter().any(|c| c.kind() == "type");
    if marked(statement) {
        return true;
    }
    let list = if let Some(clause) = child_of_kind(statement, "import_clause") {
        // A default or namespace import beside the list is a value.
        match named(clause)[..] {
            [only] if only.kind() == "named_imports" => only,
            _ => return false,
        }
    } else if let Some(clause) = child_of_kind(statement, "export_clause") {
        clause
    } else {
        return false;
    };
    let specifiers: Vec<Node> = named(list)
        .into_iter()
        .filter(|c| c.kind() != "comment")
        .collect();
    !specifiers.is_empty() && specifiers.into_iter().all(marked)
}

/// `typeof import("./x")` in a type.
fn in_type_query(call: Node) -> bool {
    let mut at = call.parent();
    while let Some(node) = at {
        match node.kind() {
            "type_query" => return true,
            "member_expression" | "call_expression" | "subscript_expression" => at = node.parent(),
            _ => break,
        }
    }
    false
}

/// The contents of a plain string literal.
fn string_value<'a>(source: &Source<'a>, node: Option<Node>) -> &'a str {
    match node {
        Some(n) if n.kind() == "string" => source.of(n).trim_matches(['"', '\'']),
        _ => "",
    }
}

/// Records a declaration. `outer` is the statement that carries the doc comment
/// and `export` keyword, `node` the declaration itself.
#[allow(clippy::too_many_arguments)]
fn declare(
    source: &Source,
    out: &mut Builder,
    name: Option<Node>,
    kind: &str,
    parent: &str,
    exported: bool,
    outer: Option<Node>,
    node: Node,
    body: Option<Node>,
) {
    let outer = outer.unwrap_or(node);
    let doc = source.doc_comment(start_line(outer) - 1, &["//"]);
    let signature = signature(source, outer, name, body);
    let entry = symbol(
        source.text_of(name),
        kind,
        Some(parent),
        exported,
        signature,
        doc,
    );
    out.add_symbol(entry, node, name);
}

/// Starts on the line of the name, so decorators do not crowd out the
/// declaration.
fn signature(source: &Source, outer: Node, name: Option<Node>, body: Option<Node>) -> String {
    let (mut start, mut end) = (outer.start_byte(), outer.end_byte());
    if let Some(name) = name {
        if outer.kind() != "variable_declarator" {
            let line_start = name.start_byte() - name.start_position().column;
            start = start.max(line_start);
        }
    }
    if let Some(body) = body {
        if body.start_byte() > start {
            end = body.start_byte();
        }
    }
    source.snippet(start, end)
}

fn queue_named<'t>(node: Option<Node<'t>>, scope: &Scope<'t>, next: &mut Queue<'t>) {
    if let Some(node) = node {
        next.extend(named(node).into_iter().map(|c| (c, scope.clone())));
    }
}

fn is_function_value(node: Option<Node>) -> bool {
    node.is_some_and(|n| {
        matches!(
            n.kind(),
            "arrow_function" | "function_expression" | "generator_function"
        )
    })
}

fn is_private(source: &Source, node: Node, name: &str) -> bool {
    name.starts_with('#')
        || source.text_of(child_of_kind(node, "accessibility_modifier")) == "private"
}

fn visit<'t>(
    source: &Source<'t>,
    node: Node<'t>,
    scope: Scope<'t>,
    next: &mut Queue<'t>,
    out: &mut Builder,
) {
    if !node.is_named() {
        return;
    }
    match node.kind() {
        "export_statement" => export(source, node, &scope, next, out),

        "function_declaration" | "generator_function_declaration" | "function_signature" => {
            let name = field(node, "name");
            let body = field(node, "body");
            declare(
                source,
                out,
                name,
                "function",
                "",
                scope.exported,
                scope.outer,
                node,
                body,
            );
            if scope.exported {
                out.add_export(source.text_of(name));
            }
            next.extend(body.map(|b| (b, Scope::local_only())));
        }

        "class_declaration" | "abstract_class_declaration" | "class" => {
            let name = field(node, "name");
            let body = field(node, "body");
            declare(
                source,
                out,
                name,
                "class",
                "",
                scope.exported,
                scope.outer,
                node,
                body,
            );
            if scope.exported {
                out.add_export(source.text_of(name));
            }
            let members = Scope {
                class: source.text_of(name),
                local: scope.local,
                ..Scope::default()
            };
            queue_named(body, &members, next);
        }

        "interface_declaration" | "type_alias_declaration" | "enum_declaration" => {
            let name = field(node, "name");
            let kind = if node.kind() == "interface_declaration" {
                "interface"
            } else {
                "type"
            };
            let body = field(node, "body");
            declare(
                source,
                out,
                name,
                kind,
                "",
                scope.exported,
                scope.outer,
                node,
                body,
            );
            if scope.exported {
                out.add_export(source.text_of(name));
            }
            if kind == "interface" {
                let members = Scope {
                    class: source.text_of(name),
                    local: scope.local,
                    ..Scope::default()
                };
                queue_named(body, &members, next);
            }
        }

        "lexical_declaration" | "variable_declaration" => {
            let declarators: Vec<Node> = named(node)
                .into_iter()
                .filter(|c| c.kind() == "variable_declarator")
                .collect();
            let several = declarators.len() > 1;
            next.extend(declarators.into_iter().map(|d| {
                (
                    d,
                    Scope {
                        statement: Some((node, several)),
                        ..scope.clone()
                    },
                )
            }));
        }

        "variable_declarator" if scope.statement.is_some() => {
            let name = field(node, "name");
            let value = field(node, "value");
            let function = is_function_value(value);
            // Local variables are noise for navigation; local functions are not.
            let plain = name.is_some_and(|n| n.kind() == "identifier");
            if let Some((statement, several)) = scope.statement {
                if plain && (function || !scope.local || scope.exported) {
                    let (kind, body) = match value {
                        Some(v) if function => ("function", field(v, "body")),
                        _ => ("variable", None),
                    };
                    let (mut at, mut outer) = (statement, scope.outer.unwrap_or(statement));
                    if several {
                        // One statement per signature would repeat it per name.
                        (at, outer) = (node, node);
                    }
                    declare(
                        source,
                        out,
                        name,
                        kind,
                        "",
                        scope.exported,
                        Some(outer),
                        at,
                        body,
                    );
                    if scope.exported {
                        out.add_export(source.text_of(name));
                    }
                }
            }
            next.extend(value.map(|v| (v, scope.inner())));
        }

        "method_definition" | "abstract_method_signature" | "method_signature" => {
            let body = field(node, "body");
            if !scope.class.is_empty() {
                let name = field(node, "name");
                let public = !is_private(source, node, source.text_of(name));
                declare(
                    source,
                    out,
                    name,
                    "method",
                    scope.class,
                    public,
                    None,
                    node,
                    body,
                );
            }
            next.extend(body.map(|b| (b, Scope::local_only())));
        }

        "public_field_definition" | "field_definition" => {
            let name = field(node, "name").or_else(|| field(node, "property"));
            let value = field(node, "value");
            if !scope.class.is_empty() && is_function_value(value) {
                let public = !is_private(source, node, source.text_of(name));
                let body = value.and_then(|v| field(v, "body"));
                declare(
                    source,
                    out,
                    name,
                    "method",
                    scope.class,
                    public,
                    None,
                    node,
                    body,
                );
            }
            next.extend(value.map(|v| (v, Scope::local_only())));
        }

        "arrow_function" | "function_expression" | "generator_function" => {
            queue_named(Some(node), &Scope::local_only(), next)
        }

        "assignment_expression" => {
            common_js_export(source, node, &scope, out);
            if !scope.local {
                module_export(source, node, &scope, out);
                assigned_method(source, node, &scope, out);
            }
            queue_named(Some(node), &scope.inner(), next);
        }

        "call_expression" => queue_named(Some(node), &scope.inner(), next),

        // Variables in control-flow blocks are as local as those in functions.
        "for_statement" | "for_in_statement" | "while_statement" | "do_statement"
        | "if_statement" | "switch_statement" | "try_statement" => {
            queue_named(Some(node), &Scope::local_only(), next)
        }

        // Wrappers such as `declare`, namespaces, and blocks keep the export
        // status of the statement around them.
        kind => {
            if kind == "expression_statement" {
                unclosed_function(source, node, out);
            }
            let mut inner = scope.inner();
            if matches!(kind, "ambient_declaration" | "expression_statement") {
                (inner.exported, inner.outer) = (scope.exported, scope.outer);
            }
            queue_named(Some(node), &inner, next);
        }
    }
}

/// A statement cannot start with a function expression. The grammar reads one
/// there when a declaration lacks its closing brace.
fn unclosed_function(source: &Source, statement: Node, out: &mut Builder) {
    let Some(node) = statement
        .named_child(0)
        .filter(|c| c.kind() == "function_expression")
    else {
        return;
    };
    let name = field(node, "name");
    if name.is_some() {
        let body = field(node, "body");
        declare(source, out, name, "function", "", false, None, node, body);
    }
}

fn export<'t>(
    source: &Source<'t>,
    node: Node<'t>,
    scope: &Scope<'t>,
    next: &mut Queue<'t>,
    out: &mut Builder,
) {
    if let Some(from) = field(node, "source") {
        // `export * from "./x"` passes on whatever that module exports.
        if children(node).iter().any(|c| c.kind() == "*") {
            out.add_star_export(string_value(source, Some(from)));
        }
        if let Some(namespace) = child_of_kind(node, "namespace_export") {
            let name = named(namespace).into_iter().next();
            out.add_export(source.text_of(name).trim_matches(['"', '\'']));
        }
    }
    if let Some(clause) = child_of_kind(node, "export_clause") {
        for spec in named(clause) {
            let name = field(spec, "alias").or_else(|| field(spec, "name"));
            out.add_export(source.text_of(name));
        }
        return;
    }
    let exported = Scope {
        local: scope.local,
        exported: true,
        outer: Some(node),
        ..Scope::default()
    };
    if let Some(declaration) = field(node, "declaration") {
        next.push((declaration, exported));
        return;
    }
    // `export default <value>` or `export = value`.
    for child in children(node).into_iter().filter(Node::is_named) {
        match child.kind() {
            "identifier" => out.add_export(source.of(child)),
            "string" => {}
            _ => next.push((child, exported.clone())),
        }
    }
}

/// A function given to an object or prototype at the top level, as in
/// `res.send = function send() {}` or `View.prototype.render = () => {}`: the
/// methods of code written without classes.
fn assigned_method(source: &Source, node: Node, scope: &Scope, out: &mut Builder) {
    let Some(left) = field(node, "left").filter(|l| l.kind() == "member_expression") else {
        return;
    };
    let mut object = field(left, "object");
    if let Some(of) = object.filter(|o| o.kind() == "member_expression") {
        if source.text_of(field(of, "property")) != "prototype" {
            return;
        }
        object = field(of, "object");
    }
    let Some(object) = object.filter(|o| o.kind() == "identifier") else {
        return;
    };
    let object = source.of(object);
    // `exports.name` is read by `common_js_export`.
    if matches!(
        object,
        "exports" | "module" | "window" | "self" | "globalThis"
    ) {
        return;
    }
    // `a.x = a.y = function () {}` gives both names the function.
    let mut value = field(node, "right");
    while let Some(next) = value.filter(|v| v.kind() == "assignment_expression") {
        value = field(next, "right");
    }
    if !is_function_value(value) {
        return;
    }
    let name = field(left, "property");
    let private = source.text_of(name).starts_with(['#', '_']);
    declare(
        source,
        out,
        name,
        "method",
        object,
        !private,
        scope.outer,
        node,
        value.and_then(|v| field(v, "body")),
    );
}

/// `module.exports = function name() {}` and `module.exports = class Name {}`,
/// perhaps after `exports =`: what a `require` of the module gives.
fn module_export(source: &Source, node: Node, scope: &Scope, out: &mut Builder) {
    if source.text_of(field(node, "left")) != "module.exports" {
        return;
    }
    let Some(value) = field(node, "right") else {
        return;
    };
    let kind = match value.kind() {
        "function_expression" | "generator_function" => "function",
        "class" => "class",
        _ => return,
    };
    let name = field(value, "name");
    if name.is_some() {
        out.add_export(source.text_of(name));
        let body = field(value, "body");
        declare(source, out, name, kind, "", true, scope.outer, node, body);
    }
}

/// `exports.name = …` and `module.exports.name = …`.
fn common_js_export(source: &Source, node: Node, scope: &Scope, out: &mut Builder) {
    let Some(left) = field(node, "left").filter(|l| l.kind() == "member_expression") else {
        return;
    };
    let object = source.text_of(field(left, "object"));
    if object != "exports" && object != "module.exports" {
        return;
    }
    let name = field(left, "property");
    out.add_export(source.text_of(name));
    let body = field(node, "right").and_then(|r| field(r, "body"));
    declare(
        source,
        out,
        name,
        "export",
        "",
        true,
        scope.outer,
        node,
        body,
    );
}
