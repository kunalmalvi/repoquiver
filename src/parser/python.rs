//! Python.

use tree_sitter::Node;

use super::text::clean_doc_comment;
use super::tree::{
    child_of_kind, field, named, preorder, start_line, symbol, Builder, Source, MAX_NAME_BYTES,
};

/// Lines read for one `def` or `class` header.
const MAX_HEADER_LINES: usize = 40;

#[derive(Clone, Copy, Default)]
struct Scope<'t> {
    /// Class whose body is being walked.
    class: &'t str,
    /// Inside a function or class body.
    local: bool,
}

pub(super) fn extract<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    preorder(root, Scope::default(), |node, scope, next| {
        match node.kind() {
            "import_statement" => {
                for child in named(node) {
                    out.add_import(imported_name(source, child));
                }
            }
            "future_import_statement" => out.add_import("__future__"),
            "import_from_statement" => from_import(source, node, out),
            "class_definition" => {
                let name_node = field(node, "name");
                let name = source.text_of(name_node);
                let body = field(node, "body");
                let exported = !scope.local && !name.starts_with('_');
                let entry = symbol(
                    name,
                    "class",
                    Some(scope.class),
                    exported,
                    signature(source, start_line(node) - 1),
                    docstring(source, body),
                );
                out.add_symbol(entry, node, name_node);
                if exported {
                    out.add_export(name);
                }
                let inner = Scope {
                    class: name,
                    local: true,
                };
                next.extend(body.into_iter().flat_map(named).map(|c| (c, inner)));
            }
            "function_definition" => {
                let name_node = field(node, "name");
                let name = source.text_of(name_node);
                let body = field(node, "body");
                let mut kind = if scope.class.is_empty() {
                    "function"
                } else {
                    "method"
                };
                if child_of_kind(node, "async").is_some() {
                    kind = if scope.class.is_empty() {
                        "async_function"
                    } else {
                        "async_method"
                    };
                }
                let exported = !name.starts_with('_');
                let entry = symbol(
                    name,
                    kind,
                    Some(scope.class),
                    exported,
                    signature(source, start_line(node) - 1),
                    docstring(source, body),
                );
                out.add_symbol(entry, node, name_node);
                if !scope.local && exported {
                    out.add_export(name);
                }
                let inner = Scope {
                    class: "",
                    local: true,
                };
                next.extend(body.into_iter().flat_map(named).map(|c| (c, inner)));
            }
            "assignment" => {
                let left = field(node, "left").filter(|l| l.kind() == "identifier");
                let name = source.text_of(left);
                if !scope.local && is_constant(name) {
                    out.add_export(name);
                    let doc = source.doc_comment(start_line(node) - 1, &["#"]);
                    let signature = source.snippet(node.start_byte(), node.end_byte());
                    let entry = symbol(name, "constant", None, true, signature, doc);
                    out.add_symbol(entry, node, left);
                }
            }
            // `if`, `try`, and `with` blocks do not open a scope in Python.
            _ => next.extend(named(node).into_iter().map(|c| (c, scope))),
        }
    });
}

/// An imported name without its `as alias` part.
fn imported_name<'a>(source: &Source<'a>, node: Node) -> &'a str {
    if node.kind() == "aliased_import" {
        return source.text_of(field(node, "name"));
    }
    source.of(node)
}

fn from_import(source: &Source, node: Node, out: &mut Builder) {
    let module: String = source
        .text_of(field(node, "module_name"))
        .split_whitespace()
        .collect();
    out.add_import(&module);
    if module.len() > MAX_NAME_BYTES {
        return; // no such module, and every name would copy it
    }
    let mut cursor = node.walk();
    for child in node.children_by_field_name("name", &mut cursor) {
        if !child.is_named() {
            continue;
        }
        let name = imported_name(source, child);
        // Relative dot-only imports name modules; otherwise the name may be a
        // submodule.
        if module.trim_matches('.').is_empty() {
            out.add_import(&format!("{module}{name}"));
        } else {
            out.add_sub_import(&format!("{module}.{name}"));
        }
    }
}

fn docstring(source: &Source, body: Option<Node>) -> String {
    let Some(mut first) = body.and_then(|b| named(b).into_iter().next()) else {
        return String::new();
    };
    if first.kind() == "expression_statement" {
        if let [only] = named(first)[..] {
            first = only;
        }
    }
    if first.kind() != "string" {
        return String::new();
    }
    let text = source
        .of(first)
        .trim_start_matches(['r', 'R', 'u', 'U', 'b', 'B', 'f', 'F']);
    clean_doc_comment(text.trim_matches(['"', '\'']))
}

/// Upper-case module constants such as `MAX_SIZE`.
fn is_constant(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('_')
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// The lexical state that spans lines: an open string, open brackets, and a
/// trailing backslash.
#[derive(Default)]
struct Scanner {
    /// Delimiter of the open string.
    quote: Option<&'static str>,
    depth: usize,
    backslash: bool,
}

impl Scanner {
    /// Whether the next line belongs to the current statement.
    fn continuing(&self) -> bool {
        self.quote.is_some() || self.depth > 0 || self.backslash
    }

    /// Advances over one line and returns its length without any comment.
    fn scan(&mut self, line: &str) -> usize {
        let bytes = line.as_bytes();
        let mut end = bytes.len();
        let mut at = 0;
        while at < bytes.len() {
            let byte = bytes[at];
            if let Some(quote) = self.quote {
                if byte == b'\\' {
                    at += 1;
                } else if bytes[at..].starts_with(quote.as_bytes()) {
                    at += quote.len() - 1;
                    self.quote = None;
                }
                at += 1;
                continue;
            }
            match byte {
                b'#' => {
                    end = at;
                    break;
                }
                b'"' | b'\'' => {
                    let (single, triple) = if byte == b'"' {
                        ("\"", "\"\"\"")
                    } else {
                        ("'", "'''")
                    };
                    if bytes[at..].starts_with(triple.as_bytes()) {
                        self.quote = Some(triple);
                        at += 2;
                    } else {
                        self.quote = Some(single);
                    }
                }
                b'(' | b'[' | b'{' => self.depth += 1,
                b')' | b']' | b'}' => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
            at += 1;
        }
        let continued = end == bytes.len() && line.ends_with('\\');
        if self.quote.is_some_and(|q| q.len() == 1) && !continued {
            self.quote = None; // unterminated single-quoted string
        }
        self.backslash = continued && self.quote.is_none();
        end
    }
}

/// The lines that lie inside a triple-quoted string that does close.
pub(super) fn string_lines(lines: &[&str]) -> Vec<bool> {
    let mut inside = vec![false; lines.len()];
    let mut scanner = Scanner::default();
    let mut opened = None;
    for (row, line) in lines.iter().enumerate() {
        scanner.scan(line);
        let open = scanner.quote.is_some_and(|q| q.len() == 3);
        match opened {
            Some(from) if !open => {
                inside[from + 1..=row].fill(true);
                opened = None;
            }
            None if open => opened = Some(row),
            _ => {}
        }
    }
    inside
}

/// The `def` or `class` statement starting on line `start`, without comments.
pub(super) fn signature(source: &Source, start: usize) -> String {
    source.header(start, || header(source, start))
}

fn header(source: &Source, start: usize) -> String {
    let mut parts = Vec::new();
    let mut scanner = Scanner::default();
    for line in source.lines.iter().skip(start).take(MAX_HEADER_LINES) {
        let line = line.trim();
        let code = scanner.scan(line);
        let line = line.get(..code).unwrap_or(line).trim();
        parts.push(line.strip_suffix('\\').unwrap_or(line));
        if !scanner.continuing() {
            break;
        }
    }
    let header = parts.join(" ");
    super::text::normalize_signature(header.strip_prefix('\u{feff}').unwrap_or(&header))
}
