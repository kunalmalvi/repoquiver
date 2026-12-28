//! Ruby. As before, repeated requires and reopened types are listed each time.

use std::borrow::Cow;

use tree_sitter::Node;

use super::declaration::unquote;
use super::text::leading_doc_comment;
use super::tree::{field, named, preorder, start_line, symbol, Builder, Source};

/// Blanks what the grammar cannot take: `=begin` … `=end` comments, which it
/// loses track of inside some bodies, and `<<` before an over-long heredoc
/// terminator. Returns the text and the blanked comments.
pub(super) fn mask(text: &str) -> (Cow<'_, str>, Vec<(usize, usize)>) {
    let marks = |line: &str, word: &str| {
        line.strip_prefix(word)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
    };
    let mut ranges = Vec::new();
    let mut open = None;
    let mut offset = 0;
    for line in text.split('\n') {
        let end = offset + line.len();
        if open.is_none() && marks(line, "=begin") {
            open = Some(offset);
        } else if marks(line, "=end") {
            if let Some(start) = open.take() {
                ranges.push((start, end));
            }
        }
        offset = end + 1;
    }
    let heredocs = overlong_heredocs(text);
    if ranges.is_empty() && heredocs.is_empty() {
        return (text.into(), ranges);
    }
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for &(start, end) in &ranges {
        out.push_str(&text[done..start]);
        out.extend(
            text[start..end]
                .bytes()
                .map(|b| if b == b'\n' { '\n' } else { ' ' }),
        );
        done = end;
    }
    out.push_str(&text[done..]);
    for at in heredocs {
        out.replace_range(at..at + 2, "  ");
    }
    (out.into(), ranges)
}

/// The longest heredoc terminator passed on. The grammar's scanner stores the
/// length in a byte and aborts the process when it does not fit.
const MAX_TERMINATOR: usize = 200;

/// The offsets of `<<` openers whose terminator is too long for the grammar,
/// which runs to the closing quote even across lines.
fn overlong_heredocs(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let word = |b: &u8| *b == b'_' || b.is_ascii_alphanumeric() || *b >= 0x80;
    let openers = text.match_indices("<<").map(|(at, _)| at);
    openers
        .filter(|&at| {
            let mut from = at + 2;
            from += usize::from(matches!(bytes.get(from), Some(b'-' | b'~')));
            let rest = bytes.get(from..).unwrap_or_default();
            match rest.first() {
                Some(&quote @ (b'"' | b'\'' | b'`')) => {
                    !rest[1..].iter().take(MAX_TERMINATOR).any(|&b| b == quote)
                }
                _ => {
                    rest.iter()
                        .take(MAX_TERMINATOR + 1)
                        .take_while(|b| word(b))
                        .count()
                        > MAX_TERMINATOR
                }
            }
        })
        .collect()
}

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
        // As before, an interpolation holding quotes ends the path there.
        let path = unquote(source.of(path));
        let path = path.split(['"', '\'']).next().unwrap_or(path);
        if !path.is_empty() {
            out.push_import(path);
        }
    }
}
