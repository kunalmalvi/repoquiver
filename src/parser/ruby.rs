//! Ruby. As before, repeated requires and reopened types are listed each time.

use tree_sitter::Node;

use super::declaration::unquote;
use super::text::leading_doc_comment;
use super::tree::{field, named, preorder, start_line, symbol, Builder, Source};

pub(super) fn extract<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    // The scope is the name of the innermost enclosing class or module.
    preorder(root, "", |node, class: &'t str, next| {
        let mut inner = class;
        match node.kind() {
            "call" => require(source, node, out),
            "class" | "module" if node.is_named() => {
                if let Some(name_node) = field(node, "name") {
                    let name = source.of(name_node);
                    let header_end = field(node, "superclass");
                    emit(
                        source,
                        node,
                        name_node,
                        node.kind(),
                        class,
                        true,
                        header_end,
                        out,
                    );
                    out.push_export(name);
                    inner = name;
                }
            }
            "method" | "singleton_method" => {
                // Operator methods have no identifier to search for.
                let name_node = field(node, "name").filter(|n| n.kind() != "operator");
                if let Some(name_node) = name_node {
                    let name = source.of(name_node);
                    let kind = if class.is_empty() {
                        "function"
                    } else {
                        "method"
                    };
                    let exported = !name.starts_with('_');
                    let header_end = field(node, "parameters");
                    emit(
                        source, node, name_node, kind, class, exported, header_end, out,
                    );
                    if class.is_empty() {
                        out.push_export(name);
                    }
                }
            }
            _ => {}
        }
        next.extend(named(node).into_iter().map(|c| (c, inner)));
    });
}

/// The signature is the first line, extended to the end of `header_end`.
#[allow(clippy::too_many_arguments)]
fn emit(
    source: &Source,
    node: Node,
    name_node: Node,
    kind: &str,
    parent: &str,
    exported: bool,
    header_end: Option<Node>,
    out: &mut Builder,
) {
    let start = node.start_byte();
    let line_end = source.first_line_end(node);
    let end = header_end.map_or(line_end, |h| h.end_byte().max(line_end));
    let doc = leading_doc_comment(&source.lines, start_line(node) - 1, &["#"]);
    let name = source.of(name_node);
    let entry = symbol(
        name,
        kind,
        Some(parent),
        exported,
        source.snippet(start, end),
        doc,
    );
    out.add_symbol(entry, node, Some(name_node));
}

/// `require` and `require_relative` of a literal path.
fn require(source: &Source, node: Node, out: &mut Builder) {
    if field(node, "receiver").is_some()
        || !matches!(
            source.text_of(field(node, "method")),
            "require" | "require_relative"
        )
    {
        return;
    }
    let argument = field(node, "arguments").and_then(|a| named(a).into_iter().next());
    if let Some(path) = argument.filter(|a| a.kind() == "string") {
        let path = unquote(source.of(path));
        if !path.is_empty() {
            out.push_import(path);
        }
    }
}
