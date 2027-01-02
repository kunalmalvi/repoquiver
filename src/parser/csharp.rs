//! C#.

use tree_sitter::Node;

use super::declaration::{has_modifier, Declaration};
use super::tree::{children, field, named, preorder, Builder, Source};

const COMMENTS: &[&str] = &["///", "//"];

#[derive(Clone, Copy, Default)]
struct Scope<'t> {
    class: &'t str,
    /// Directly inside a type body.
    member: bool,
    /// Directly inside an interface body, where members default to public.
    interface: bool,
}

pub(super) fn extract<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    // Methods at the top level only occur when a fragment is parsed on its own,
    // where the grammar reads them as local functions.
    let top = Scope {
        class: "",
        member: true,
        interface: false,
    };
    preorder(root, top, |node, scope, next| {
        let kind = node.kind();
        let mut inner = match kind {
            "compilation_unit"
            | "global_statement"
            | "declaration_list"
            | "ERROR"
            | "namespace_declaration"
            | "file_scoped_namespace_declaration"
            | "preproc_if"
            | "preproc_else"
            | "preproc_elif"
            | "preproc_region" => scope,
            _ => Scope {
                member: false,
                interface: false,
                ..scope
            },
        };
        match kind {
            "using_directive" => using(source, node, out),
            "class_declaration"
            | "interface_declaration"
            | "struct_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "record_struct_declaration" => {
                if let Some(name_node) = field(node, "name") {
                    let exported = has_modifier(source, node, &["public"]);
                    let name = source.of(name_node);
                    let found = Declaration {
                        node,
                        name,
                        name_node,
                        kind: match kind {
                            "class_declaration" => "class",
                            "interface_declaration" => "interface",
                            "struct_declaration" => "struct",
                            "enum_declaration" => "enum",
                            _ => "record",
                        },
                        parent: scope.class,
                        exported,
                        body: field(node, "body"),
                        comments: COMMENTS,
                    };
                    found.emit(source, exported && scope.class.is_empty(), out);
                    inner = Scope {
                        class: name,
                        member: true,
                        interface: kind == "interface_declaration",
                    };
                }
            }
            "method_declaration" | "constructor_declaration" => method(source, node, scope, out),
            "local_function_statement" if scope.member => method(source, node, scope, out),
            _ => {}
        }
        next.extend(named(node).into_iter().map(|c| (c, inner)));
    });
}

fn method(source: &Source, node: Node, scope: Scope, out: &mut Builder) {
    let Some(name_node) = field(node, "name") else {
        return;
    };
    let exported = has_modifier(source, node, &["public"])
        || (scope.interface && !has_modifier(source, node, &["private", "protected", "internal"]));
    let found = Declaration {
        node,
        name: source.of(name_node),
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

/// The namespace or type a `using` names, without alias or type arguments.
fn using(source: &Source, node: Node, out: &mut Builder) {
    let alias = field(node, "name");
    let target = children(node)
        .into_iter()
        .filter(|c| c.is_named() && !c.is_extra())
        .find(|c| Some(*c) != alias);
    let Some(target) = target else { return };
    let text: String = source.of(target).split_whitespace().collect();
    let text = text.split('<').next().unwrap_or(&text);
    out.add_import(text.strip_prefix("global::").unwrap_or(text));
}
