//! PHP.

use tree_sitter::Node;

use super::declaration::{has_modifier, unquote, Declaration};
use super::tree::{child_of_kind, field, named, preorder, Builder, Source, MAX_NAME_BYTES};

const COMMENTS: &[&str] = &["///", "//", "#"];

pub(super) fn extract<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    // The scope is the name of the innermost enclosing type.
    preorder(root, "", |node, class: &'t str, next| {
        let mut inner = class;
        match node.kind() {
            "namespace_use_declaration" => namespace_use(source, node, out),
            // A trait used by a class.
            "use_declaration" => {
                for name in named(node) {
                    if matches!(name.kind(), "name" | "qualified_name") {
                        out.add_import(source.of(name));
                    }
                }
            }
            "include_expression"
            | "include_once_expression"
            | "require_expression"
            | "require_once_expression" => include(source, node, out),
            "class_declaration"
            | "interface_declaration"
            | "trait_declaration"
            | "enum_declaration" => {
                if let Some(name_node) = field(node, "name") {
                    let kind = node.kind().trim_end_matches("_declaration");
                    emit(source, node, name_node, kind, class, out);
                    inner = source.of(name_node);
                }
            }
            "function_definition" | "method_declaration" => {
                if let Some(name_node) = field(node, "name") {
                    let kind = if class.is_empty() {
                        "function"
                    } else {
                        "method"
                    };
                    emit(source, node, name_node, kind, class, out);
                }
            }
            _ => {}
        }
        next.extend(named(node).into_iter().map(|c| (c, inner)));
    });
}

fn emit<'t>(
    source: &Source,
    node: Node<'t>,
    name_node: Node<'t>,
    kind: &str,
    parent: &str,
    out: &mut Builder,
) {
    // Top-level PHP types and functions cannot carry a visibility modifier and
    // are always visible; class/interface/trait methods default to public
    // unless explicitly `private` or `protected`.
    let exported = if parent.is_empty() {
        true
    } else {
        !has_modifier(source, node, &["private", "protected"])
    };
    let found = Declaration {
        node,
        name: source.of(name_node),
        name_node,
        kind,
        parent,
        exported,
        body: field(node, "body"),
        comments: COMMENTS,
    };
    found.emit(source, exported && parent.is_empty(), out);
}

/// `use A\B;`, `use A\B as C;`, and `use A\{B, C};`.
fn namespace_use(source: &Source, node: Node, out: &mut Builder) {
    let group = child_of_kind(node, "namespace_use_group");
    let prefix = source.text_of(child_of_kind(node, "namespace_name"));
    if group.is_some() && prefix.len() > MAX_NAME_BYTES {
        return; // no such namespace, and every name would copy it
    }
    for clause in named(group.unwrap_or(node)) {
        if clause.kind() != "namespace_use_clause" {
            continue;
        }
        let name = named(clause)
            .into_iter()
            .find(|c| matches!(c.kind(), "name" | "qualified_name" | "namespace_name"));
        let name = source.text_of(name);
        if group.is_some() && !prefix.is_empty() {
            out.add_import(&format!("{prefix}\\{name}"));
        } else {
            out.add_import(name);
        }
    }
}

/// Includes of a literal path.
fn include(source: &Source, node: Node, out: &mut Builder) {
    let mut argument = named(node).into_iter().find(|c| !c.is_extra());
    // `'dir/' . $name . '.php'` is listed by its leading literal, as before.
    while let Some(wrapped) =
        argument.filter(|a| matches!(a.kind(), "parenthesized_expression" | "binary_expression"))
    {
        argument = named(wrapped).into_iter().find(|c| !c.is_extra());
    }
    if let Some(path) = argument.filter(|a| matches!(a.kind(), "string" | "encapsed_string")) {
        out.add_import(unquote(source.of(path)));
    }
}
