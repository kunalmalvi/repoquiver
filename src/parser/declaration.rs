//! Signature, doc, and modifier rules shared by the languages the previous
//! release read line by line.

use tree_sitter::Node;

use super::text::leading_doc_comment;
use super::tree::{
    children, end_line, start_line, symbol, Builder, Source, MAX_SIGNATURE_BYTES,
};
use super::Lang;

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
        let c = matches!(source.lang, Lang::C | Lang::Cpp);
        let start = if c {
            source.decorated_start(first)
        } else {
            first.start_byte()
        };
        let mut signature = signature(source, start, self.node, self.body);
        // A method without a body ends in a semicolon.
        if self.body.is_none() && matches!(self.kind, "method" | "function") {
            signature.truncate(signature.trim_end_matches(';').len());
        }
        // The comment sits above the declaration line, or above annotations
        // that span several lines.
        let mut doc = String::new();
        for at in [first, self.node] {
            let leads = source.starts_line(at) || c && source.decorated_start(at) < at.start_byte();
            if doc.is_empty() && leads {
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

/// From `start` to the body (or the end of `node`), at most four lines.
fn signature(source: &Source, start: usize, node: Node, body: Option<Node>) -> String {
    let mut end = body.map_or(node.end_byte(), |b| b.start_byte()).max(start);
    // Only what a signature can hold is searched, so that nested declarations
    // do not each read their whole body.
    let head = source.text.as_bytes().get(start..end).unwrap_or_default();
    let head = &head[..head.len().min(MAX_SIGNATURE_BYTES)];
    let mut newlines = head.iter().enumerate().filter(|(_, &b)| b == b'\n');
    if let Some((at, _)) = newlines.nth(MAX_SIGNATURE_LINES - 1) {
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
