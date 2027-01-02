//! Java and Kotlin.

use std::borrow::Cow;

use tree_sitter::Node;

use super::declaration::{has_modifier, Declaration};
use super::tree::{child_of_kind, children, field, named, preorder, Builder, Source};

const COMMENTS: &[&str] = &["///", "//", "#"];

#[derive(Clone, Default)]
struct Scope<'t> {
    /// Innermost enclosing type.
    class: Cow<'t, str>,
    /// Directly inside a type body, where methods are declarations.
    member: bool,
    /// In an anonymous class, whose members nothing outside names.
    anonymous: bool,
    /// Directly inside an interface or annotation type, where methods default to public.
    interface: bool,
}

/// The name an anonymous class is known by: the type it is made from and the
/// line it is on, as in `Runnable$L12`.
pub(super) fn anonymous_class(source: &Source, creation: Node) -> String {
    let written = field(creation, "type").map_or("", |t| source.of(t));
    let base = written.split('<').next().unwrap_or_default().trim_end();
    let simple = base
        .rsplit(|c: char| c == '.' || c.is_whitespace())
        .next()
        .unwrap_or_default();
    format!("{simple}$L{}", creation.start_position().row + 1)
}

pub(super) fn extract_java<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    // Methods at the top level only occur when a fragment is parsed on its own.
    let top = Scope {
        member: true,
        ..Scope::default()
    };
    preorder(root, top, |node, scope, next| {
        let inner = match node.kind() {
            "program" | "enum_body" | "enum_body_declarations" | "ERROR" => scope.clone(),
            _ => Scope {
                member: false,
                interface: false,
                ..scope.clone()
            },
        };
        // The body of an enum constant or an anonymous class declares methods
        // as a type's does.
        let body = match node.kind() {
            "enum_constant" => field(node, "body").map(|body| (body, scope.class.clone(), false)),
            "object_creation_expression" => child_of_kind(node, "class_body").map(|body| {
                let name = anonymous_class(source, node);
                (body, Cow::Owned(name), true)
            }),
            _ => None,
        };
        if let Some((body, class, anonymous)) = body {
            let members = Scope {
                class,
                member: true,
                anonymous: anonymous || scope.anonymous,
                interface: false,
            };
            next.extend(named(node).into_iter().flat_map(|child| {
                if child == body {
                    let declared = named(body).into_iter();
                    declared.map(|c| (c, members.clone())).collect()
                } else {
                    vec![(child, inner.clone())]
                }
            }));
            return;
        }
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
                    parent: &scope.class,
                    exported,
                    body,
                    comments: COMMENTS,
                };
                found.emit(source, exported && scope.class.is_empty(), out);
                let members = Scope {
                    class: Cow::Borrowed(name),
                    member: true,
                    anonymous: scope.anonymous,
                    interface: matches!(
                        node.kind(),
                        "interface_declaration" | "annotation_type_declaration"
                    ),
                };
                let declared = body.into_iter().flat_map(named);
                next.extend(declared.map(|c| (c, members.clone())));
                return;
            }
            // `static final` fields, and the fields of an interface, which
            // always are, are the constants other code names.
            "field_declaration" | "constant_declaration"
                if scope.member && !scope.anonymous && !scope.class.is_empty() =>
            {
                java_constants(source, node, &scope.class, out);
            }
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "annotation_type_element_declaration"
                if scope.member =>
            {
                let Some(name_node) = field(node, "name") else {
                    return;
                };
                let name = source.of(name_node);
                // Interface methods and annotation elements are public unless
                // explicitly private (Java 9+ private interface methods).
                let exported = !scope.anonymous
                    && (has_modifier(source, node, &["public"])
                        || node.kind() == "annotation_type_element_declaration"
                        || (scope.interface && !has_modifier(source, node, &["private"])));
                let found = Declaration {
                    node,
                    name,
                    name_node,
                    kind: if scope.class.is_empty() {
                        "function"
                    } else {
                        "method"
                    },
                    parent: &scope.class,
                    exported,
                    body: field(node, "body"),
                    comments: COMMENTS,
                };
                found.emit(source, exported && scope.class.is_empty(), out);
            }
            _ => {}
        }
        next.extend(named(node).into_iter().map(|c| (c, inner.clone())));
    });
}

fn java_constants(source: &Source, node: Node, class: &str, out: &mut Builder) {
    let interface = node.kind() == "constant_declaration";
    let has = |modifier| has_modifier(source, node, &[modifier]);
    let constant = interface || has("static") && has("final");
    if !constant {
        return;
    }
    let exported = interface || has_modifier(source, node, &["public"]);
    let mut cursor = node.walk();
    let declarators: Vec<Node> = node
        .children_by_field_name("declarator", &mut cursor)
        .collect();
    for declarator in declarators {
        let Some(name_node) = field(declarator, "name") else {
            continue;
        };
        let found = Declaration {
            node,
            name: source.of(name_node),
            name_node,
            kind: "constant",
            parent: class,
            exported,
            body: field(declarator, "value"),
            comments: COMMENTS,
        };
        found.emit(source, false, out);
    }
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
