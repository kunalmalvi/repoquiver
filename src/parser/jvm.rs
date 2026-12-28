//! Java and Kotlin.

use tree_sitter::Node;

use super::declaration::{has_modifier, Declaration};
use super::tree::{child_of_kind, children, field, named, preorder, Builder, Source};

const COMMENTS: &[&str] = &["///", "//", "#"];

#[derive(Clone, Copy, Default)]
struct Scope<'t> {
    /// Innermost enclosing type.
    class: &'t str,
    /// Directly inside a type body, where methods are declarations.
    member: bool,
}

pub(super) fn extract_java<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    // Methods at the top level only occur when a fragment is parsed on its own.
    let top = Scope {
        class: "",
        member: true,
    };
    preorder(root, top, |node, scope, next| {
        let inner = match node.kind() {
            "program" | "enum_body" | "enum_body_declarations" | "ERROR" => scope,
            _ => Scope {
                member: false,
                ..scope
            },
        };
        match node.kind() {
            "import_declaration" => java_import(source, node, out),
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration" => {
                let Some(name_node) = field(node, "name") else {
                    return;
                };
                let name = source.of(name_node);
                let body = field(node, "body");
                let exported = has_modifier(source, node, &["public"]);
                let kind = match node.kind() {
                    "class_declaration" => "class",
                    "enum_declaration" => "enum",
                    "record_declaration" => "record",
                    _ => "interface",
                };
                let found = Declaration {
                    node,
                    name,
                    name_node,
                    kind,
                    parent: scope.class,
                    exported,
                    body,
                    comments: COMMENTS,
                };
                found.emit(source, exported && scope.class.is_empty(), out);
                let members = Scope {
                    class: name,
                    member: true,
                };
                next.extend(body.into_iter().flat_map(named).map(|c| (c, members)));
                return;
            }
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
                if scope.member =>
            {
                let Some(name_node) = field(node, "name") else {
                    return;
                };
                let name = source.of(name_node);
                let exported = has_modifier(source, node, &["public"]);
                let found = Declaration {
                    node,
                    name,
                    name_node,
                    kind: if scope.class.is_empty() {
                        "function"
                    } else {
                        "method"
                    },
                    parent: scope.class,
                    exported,
                    body: field(node, "body"),
                    comments: COMMENTS,
                };
                found.emit(source, exported && scope.class.is_empty(), out);
            }
            _ => {}
        }
        next.extend(named(node).into_iter().map(|c| (c, inner)));
    });
}

/// `a.b.C`, `a.b.*`, or a static member.
fn java_import(source: &Source, node: Node, out: &mut Builder) {
    let parts = named(node);
    let Some(name) = parts
        .iter()
        .find(|n| matches!(n.kind(), "identifier" | "scoped_identifier"))
    else {
        return;
    };
    let mut path: String = source.of(*name).split_whitespace().collect();
    if parts.iter().any(|n| n.kind() == "asterisk") {
        path.push_str(".*");
    }
    out.add_import(&path);
}

pub(super) fn extract_kotlin<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    // The scope is the name of the innermost enclosing type.
    preorder(root, "", |node, class: &'t str, next| {
        let mut inner = class;
        if node.is_named() {
            match node.kind() {
                "import" => kotlin_import(source, node, out),
                "class_declaration" | "object_declaration" | "companion_object" => {
                    // An unnamed companion object adds to the outer type.
                    if let Some(name_node) = field(node, "name") {
                        let name = unescape(source.of(name_node));
                        let kind = if node.kind() != "class_declaration" {
                            "object"
                        } else if child_of_kind(node, "interface").is_some() {
                            "interface"
                        } else {
                            "class"
                        };
                        let body = child_of_kind(node, "class_body")
                            .or_else(|| child_of_kind(node, "enum_class_body"));
                        emit_kotlin(source, node, name_node, name, kind, class, body, out);
                        inner = name;
                    }
                }
                "function_declaration" => {
                    if let Some(name_node) = field(node, "name") {
                        let name = unescape(source.of(name_node));
                        let kind = if class.is_empty() {
                            "function"
                        } else {
                            "method"
                        };
                        // An expression body belongs to the signature.
                        let body = child_of_kind(node, "function_body")
                            .and_then(|b| child_of_kind(b, "block"));
                        emit_kotlin(source, node, name_node, name, kind, class, body, out);
                    }
                }
                _ => {}
            }
        }
        next.extend(named(node).into_iter().map(|c| (c, inner)));
    });
}

/// Removes the backticks of an escaped identifier.
fn unescape(name: &str) -> &str {
    name.trim_matches('`')
}

#[allow(clippy::too_many_arguments)]
fn emit_kotlin<'t>(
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
    found.emit(source, exported && parent.is_empty(), out);
}

fn kotlin_import(source: &Source, node: Node, out: &mut Builder) {
    let parts = children(node);
    let Some(name) = parts
        .iter()
        .find(|n| matches!(n.kind(), "qualified_identifier" | "identifier"))
    else {
        return;
    };
    let mut path: String = source.of(*name).split_whitespace().collect();
    if parts.iter().any(|n| n.kind() == "*") {
        path.push_str(".*");
    }
    out.add_import(&path);
}
