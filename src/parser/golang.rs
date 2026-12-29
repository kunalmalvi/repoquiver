//! Go extraction matching what the previous `go/ast` parser produced: top-level
//! declarations only, with `go/doc` comment rules.

use tree_sitter::Node;

use super::text::clean_doc_comment;
use super::tree::{children, field, named, start_line, symbol, Builder, Source};

/// A declaration with the comment group documenting it.
struct Documented<'t> {
    node: Node<'t>,
    doc: String,
}

/// Pairs each non-comment named child of `node` with its lead comment: the
/// comment group ending on the line above it that does not trail other code.
fn documented<'t>(source: &Source, node: Node<'t>) -> Vec<Documented<'t>> {
    let mut out = Vec::new();
    let mut group: Vec<Node> = Vec::new();
    let mut code_row: Option<usize> = None;
    for child in children(node) {
        let row = child.start_position().row;
        if child.kind() == "comment" {
            if code_row == Some(row) {
                // A trailing comment; so is anything else starting on its line.
                code_row = Some(child.end_position().row);
                continue;
            }
            if group
                .last()
                .is_some_and(|last| row > last.end_position().row + 1)
            {
                group.clear();
            }
            group.push(child);
            continue;
        }
        if child.is_named() {
            let lead = group
                .last()
                .is_some_and(|last| last.end_position().row + 1 == row);
            let doc = if lead {
                clean_doc_comment(&comment_text(source, &group))
            } else {
                String::new()
            };
            out.push(Documented { node: child, doc });
        }
        if !source.of(child).trim().is_empty() {
            code_row = Some(child.end_position().row);
            group.clear();
        }
    }
    out
}

/// `go/ast`'s `CommentGroup.Text`: comment markers and directives removed.
fn comment_text(source: &Source, group: &[Node]) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for comment in group {
        let raw = source.of(*comment);
        let body = if let Some(body) = raw.strip_prefix("//") {
            if let Some(stripped) = body.strip_prefix(' ') {
                stripped
            } else if is_directive(body) {
                continue;
            } else {
                body
            }
        } else {
            let body = raw.strip_prefix("/*").unwrap_or(raw);
            body.strip_suffix("*/").unwrap_or(body)
        };
        lines.extend(body.split('\n').map(str::trim_end));
    }
    lines.join("\n")
}

/// Such as `//go:noinline` or `//export name`.
fn is_directive(text: &str) -> bool {
    if ["line ", "extern ", "export "]
        .iter()
        .any(|p| text.starts_with(p))
    {
        return true;
    }
    let Some(colon) = text.find(':') else {
        return false;
    };
    let bytes = text.as_bytes();
    colon > 0
        && colon + 1 < bytes.len()
        && (0..=colon + 1)
            .filter(|&i| i != colon)
            .all(|i| bytes[i].is_ascii_lowercase() || bytes[i].is_ascii_digit())
}

fn is_exported(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

/// Whether the file starts with a package clause. Without one the previous
/// parser gave up and reported nothing.
pub(super) fn has_package(root: Node) -> bool {
    named(root).iter().any(|n| n.kind() == "package_clause")
}

pub(super) fn extract(source: &Source, root: Node, out: &mut Builder) {
    // A syntax error can leave declarations inside ERROR nodes.
    let mut pending = vec![root];
    while let Some(container) = pending.pop() {
        let mut errors = Vec::new();
        for Documented { node, doc } in documented(source, container) {
            match node.kind() {
                "import_declaration" => imports(source, node, out),
                "function_declaration" | "method_declaration" => function(source, node, doc, out),
                "type_declaration" | "const_declaration" | "var_declaration" => {
                    general(source, node, &doc, out)
                }
                "ERROR" => errors.push(node),
                _ => {}
            }
        }
        pending.extend(errors.into_iter().rev());
    }
}

fn imports(source: &Source, declaration: Node, out: &mut Builder) {
    let mut specs = named(declaration);
    if let Some(list) = specs
        .iter()
        .copied()
        .find(|n| n.kind() == "import_spec_list")
    {
        specs = named(list);
    }
    for spec in specs.into_iter().filter(|n| n.kind() == "import_spec") {
        let path = source.text_of(field(spec, "path")).trim_matches(['"', '`']);
        // Repeated imports are kept, as before.
        out.push_import(path);
    }
}

fn function(source: &Source, node: Node, doc: String, out: &mut Builder) {
    let name = source.text_of(field(node, "name"));
    if name.is_empty() {
        return;
    }
    let method = node.kind() == "method_declaration";
    let parent = if method {
        receiver_type(source, node)
    } else {
        ""
    };
    let end = field(node, "body").map_or(node.end_byte(), |b| b.start_byte());
    let exported = is_exported(name);
    let kind = if method { "method" } else { "function" };
    let signature = source.snippet(node.start_byte(), end);
    out.add_symbol(
        symbol(name, kind, Some(parent), exported, signature, doc),
        node,
        None,
    );
    if !method && exported {
        out.push_export(name);
    }
}

/// The receiver's type name without pointer or type parameters.
fn receiver_type<'a>(source: &Source<'a>, method: Node) -> &'a str {
    let parameter = field(method, "receiver").and_then(|list| {
        named(list)
            .into_iter()
            .find(|n| n.kind() == "parameter_declaration")
    });
    let mut current = parameter.and_then(|p| field(p, "type"));
    while let Some(node) = current {
        current = match node.kind() {
            "pointer_type" => named(node).into_iter().find(|n| n.kind() != "comment"),
            "generic_type" => field(node, "type"),
            "type_identifier" => return source.of(node),
            _ => None,
        };
    }
    ""
}

/// `type`, `const`, and `var` declarations, grouped or not.
fn general(source: &Source, declaration: Node, declaration_doc: &str, out: &mut Builder) {
    let mut specs = documented(source, declaration);
    if let Some(at) = specs.iter().position(|d| d.node.kind() == "var_spec_list") {
        specs = documented(source, specs[at].node);
    }
    for Documented { node, mut doc } in specs {
        if doc.is_empty() {
            doc = declaration_doc.to_string();
        }
        match node.kind() {
            "type_spec" | "type_alias" => type_spec(source, node, doc, out),
            "const_spec" => values(source, node, "constant", "const", doc, out),
            "var_spec" => values(source, node, "variable", "var", doc, out),
            _ => {}
        }
    }
}

fn type_spec(source: &Source, node: Node, doc: String, out: &mut Builder) {
    let name = source.text_of(field(node, "name"));
    let (kind, signature) = match field(node, "type").map(|t| t.kind()) {
        Some("struct_type") => ("struct", format!("type {name} struct")),
        Some("interface_type") => ("interface", format!("type {name} interface")),
        _ => (
            "type",
            source.prefixed_snippet("type ", node.start_byte(), node.end_byte()),
        ),
    };
    let exported = is_exported(name);
    out.add_symbol(
        symbol(name, kind, None, exported, signature, doc),
        node,
        None,
    );
    if exported {
        out.push_export(name);
    }
    if kind == "interface" {
        if let Some(body) = field(node, "type") {
            interface_methods(source, body, name, out);
        }
    }
}

/// The methods an interface declares, as `Interface.method`.
fn interface_methods(source: &Source, body: Node, interface: &str, out: &mut Builder) {
    for Documented { node, doc } in documented(source, body) {
        if node.kind() != "method_elem" {
            continue; // an embedded type
        }
        let name = source.text_of(field(node, "name"));
        let signature = source.snippet(node.start_byte(), node.end_byte());
        let entry = symbol(
            name,
            "method",
            Some(interface),
            is_exported(name),
            signature,
            doc,
        );
        out.add_symbol(entry, node, None);
    }
}

/// One symbol per name of a constant or variable spec.
fn values(source: &Source, spec: Node, kind: &str, keyword: &str, doc: String, out: &mut Builder) {
    let signature =
        source.prefixed_snippet(&format!("{keyword} "), spec.start_byte(), spec.end_byte());
    let mut cursor = spec.walk();
    let names: Vec<Node> = spec.children_by_field_name("name", &mut cursor).collect();
    for node in names {
        let name = source.of(node);
        if node.kind() != "identifier" || name == "_" {
            continue;
        }
        let exported = is_exported(name);
        if exported {
            out.push_export(name);
        }
        let entry = symbol(name, kind, None, exported, signature.clone(), doc.clone());
        out.push(entry, start_line(node), spec.end_position().row + 1);
    }
}
