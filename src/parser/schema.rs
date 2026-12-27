//! Protobuf and GraphQL.

use tree_sitter::Node;

use super::declaration::unquote;
use super::text::{clean_doc_comment, leading_doc_comment};
use super::tree::{
    child_of_kind, end_line, field, named, preorder, start_line, symbol, Builder, Source,
};

pub(super) fn extract_proto<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    // The scope is the name of the innermost enclosing message or service.
    preorder(root, "", |node, parent: &'t str, next| {
        let mut inner = parent;
        if node.is_named() {
            let kind = node.kind();
            match kind {
                "import" => {
                    if let Some(path) = field(node, "path") {
                        out.add_import(unquote(source.of(path)));
                    }
                }
                "message" | "service" | "enum" => {
                    if let Some(name_node) = child_of_kind(node, &format!("{kind}_name")) {
                        let name = source.of(name_node);
                        proto_symbol(source, node, name, kind, parent, out);
                        out.add_export(name);
                        inner = name;
                    }
                }
                "rpc" => {
                    if let Some(name_node) = child_of_kind(node, "rpc_name") {
                        proto_symbol(source, node, source.of(name_node), kind, parent, out);
                    }
                }
                _ => {}
            }
        }
        next.extend(named(node).into_iter().map(|c| (c, inner)));
    });
}

/// The signature of a proto declaration is its first line.
fn proto_symbol(
    source: &Source,
    node: Node,
    name: &str,
    kind: &str,
    parent: &str,
    out: &mut Builder,
) {
    let line = start_line(node);
    let end = source.first_line_end(node);
    let doc = leading_doc_comment(&source.lines, line - 1, &["///", "//"]);
    let signature = source.snippet(node.start_byte(), end);
    let entry = symbol(name, kind, Some(parent), true, signature, doc);
    out.push(entry, line, end_line(node));
}

pub(super) fn extract_graphql<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    preorder(root, (), |node, (), next| {
        let kind = match node.kind() {
            "object_type_definition" | "object_type_extension" => "type",
            "interface_type_definition" | "interface_type_extension" => "interface",
            "input_object_type_definition" | "input_object_type_extension" => "input",
            "enum_type_definition" | "enum_type_extension" => "enum",
            "union_type_definition" | "union_type_extension" => "union",
            "scalar_type_definition" | "scalar_type_extension" => "scalar",
            _ => {
                next.extend(named(node).into_iter().map(|c| (c, ())));
                return;
            }
        };
        graphql_type(source, node, kind, out);
    });
}

fn graphql_type(source: &Source, node: Node, kind: &str, out: &mut Builder) {
    let Some(name_node) = child_of_kind(node, "name") else {
        return;
    };
    let name = source.of(name_node);
    // The line of the declaration, after any description string.
    let line = start_line(name_node);
    let mut doc = leading_doc_comment(&source.lines, line - 1, &["///", "//", "#"]);
    if doc.is_empty() {
        let description = source.text_of(child_of_kind(node, "description"));
        doc = clean_doc_comment(description.trim_matches('"'));
    }
    let signature = source.line_signature(name_node);
    out.push(
        symbol(name, kind, None, true, signature, doc),
        line,
        end_line(node),
    );
    out.add_export(name);
}
