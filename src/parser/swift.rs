//! Swift.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use tree_sitter::Node;

use super::declaration::{has_modifier, Declaration};
use super::tree::{child_of_kind, field, named, preorder, Builder, Source};

const COMMENTS: &[&str] = &["///", "//"];

/// A module selector, `Module::`, which the grammar does not know.
static SELECTOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)[A-Za-z_][0-9A-Za-z_]*::").expect("valid pattern")
});

/// Blanks module selectors, keeping offsets.
pub(super) fn mask_selectors(text: &str) -> Cow<'_, str> {
    SELECTOR.replace_all(text, |found: &Captures| " ".repeat(found[0].len()))
}

pub(super) fn extract<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    // The scope is the name of the innermost enclosing type.
    preorder(root, "", |node, class: &'t str, next| {
        let mut inner = class;
        match node.kind() {
            "import_declaration" => {
                if let Some(name) = child_of_kind(node, "identifier") {
                    out.add_import(source.of(name));
                }
            }
            "class_declaration" | "protocol_declaration" => {
                if let Some(name_node) = field(node, "name") {
                    // Also covers struct, enum, actor, and extension.
                    let kind = source.text_of(field(node, "declaration_kind"));
                    let name = source.of(name_node);
                    let name = name.split('<').next().unwrap_or(name).trim();
                    emit(
                        source,
                        node,
                        name_node,
                        name,
                        kind,
                        class,
                        field(node, "body"),
                        out,
                    );
                    inner = name;
                }
            }
            "function_declaration" | "protocol_function_declaration" => {
                // Operator functions have no identifier to search for.
                let name_node = field(node, "name").filter(|n| n.kind() == "simple_identifier");
                if let Some(name_node) = name_node {
                    let kind = if class.is_empty() {
                        "function"
                    } else {
                        "method"
                    };
                    let name = source.of(name_node).trim_matches('`');
                    emit(
                        source,
                        node,
                        name_node,
                        name,
                        kind,
                        class,
                        field(node, "body"),
                        out,
                    );
                }
            }
            _ => {}
        }
        next.extend(named(node).into_iter().map(|c| (c, inner)));
    });
}

#[allow(clippy::too_many_arguments)]
fn emit<'t>(
    source: &Source,
    node: Node<'t>,
    name_node: Node<'t>,
    name: &str,
    kind: &str,
    parent: &str,
    body: Option<Node<'t>>,
    out: &mut Builder,
) {
    let exported = !has_modifier(source, node, &["private", "fileprivate"]);
    let found = Declaration {
        node,
        name,
        name_node,
        kind,
        parent,
        exported,
        body,
        comments: COMMENTS,
    };
    // An extension adds to a type declared elsewhere.
    found.emit(
        source,
        exported && parent.is_empty() && kind != "extension",
        out,
    );
}
