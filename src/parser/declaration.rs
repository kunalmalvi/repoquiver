//! Signature, doc, and modifier rules shared by the languages the previous
//! release read line by line.

use tree_sitter::Node;

use super::text::leading_doc_comment;
use super::tree::{children, end_line, start_line, symbol, Builder, Source};

/// Longest signature, in source lines.
const MAX_SIGNATURE_LINES: usize = 4;

/// One declaration found in the tree.
pub(super) struct Declaration<'a, 't> {
    /// The whole declaration, including modifiers and annotations.
    pub node: Node<'t>,
    pub name: &'a str,
    pub name_node: Node<'t>,
    pub kind: &'a str,
    pub parent: &'a str,
    pub exported: bool,
    /// Where the signature stops.
    pub body: Option<Node<'t>>,
    /// Line comment markers that introduce a doc comment.
    pub comments: &'a [&'a str],
}

impl Declaration<'_, '_> {
    /// Adds the symbol; `export` also lists its name in the file's exports.
    pub fn emit(self, source: &Source, export: bool, out: &mut Builder) {
        let first = first_token(self.node, self.name_node.start_position().row);
        let mut signature = signature(source, first, self.node, self.body);
        // A method without a body ends in a semicolon.
        if self.body.is_none() && matches!(self.kind, "method" | "function") {
            signature.truncate(signature.trim_end_matches(';').len());
        }
        // The comment sits above the declaration line, or above annotations
        // that span several lines.
        let mut doc = String::new();
        for at in [first, self.node] {
            if doc.is_empty() && source.starts_line(at) {
                doc = leading_doc_comment(&source.lines, start_line(at) - 1, self.comments);
            }
        }
        if export {
            out.add_export(self.name);
        }
        let parent = Some(self.parent);
        let entry = symbol(self.name, self.kind, parent, self.exported, signature, doc);
        out.push(entry, start_line(self.name_node), end_line(self.node));
    }
}

/// The first token that is not an annotation or comment on an earlier line than
/// the name.
fn first_token(node: Node<'_>, name_row: usize) -> Node<'_> {
    let leading = |n: &Node| {
        n.end_position().row < name_row
            && (n.is_extra()
                || matches!(
                    n.kind(),
                    "annotation" | "marker_annotation" | "attribute_list" | "attribute"
                ))
    };
    for child in children(node).into_iter().filter(|c| !leading(c)) {
        if child.kind() != "modifiers" {
            return child;
        }
        if let Some(modifier) = children(child).into_iter().find(|m| !leading(m)) {
            return modifier;
        }
    }
    node
}

/// From `first` to the body (or the end of `node`), at most four lines.
fn signature(source: &Source, first: Node, node: Node, body: Option<Node>) -> String {
    let start = first.start_byte();
    let mut end = body.map_or(node.end_byte(), |b| b.start_byte()).max(start);
    let text = source.slice(start, end);
    if let Some((at, _)) = text.match_indices('\n').nth(MAX_SIGNATURE_LINES - 1) {
        end = start + at;
    }
    source.snippet(start, end)
}

/// Whether a modifier of the declaration is one of `words`.
pub(super) fn has_modifier(source: &Source, node: Node, words: &[&str]) -> bool {
    children(node).into_iter().any(|child| match child.kind() {
        "modifiers" => children(child)
            .into_iter()
            .any(|m| words.contains(&source.of(m))),
        "modifier" | "visibility_modifier" => words.contains(&source.of(child)),
        _ => false,
    })
}

/// The text between the quotes of a string literal.
pub(super) fn unquote(text: &str) -> &str {
    text.trim_matches(['"', '\'', '<', '>'])
}
