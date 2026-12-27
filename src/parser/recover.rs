//! Recovery for files with syntax errors. An unclosed bracket or a construct
//! the grammar does not know can swallow everything after it, so each line that
//! starts a definition is also parsed as the start of its own segment, and
//! declaration keywords stranded in error nodes are read. The findings are added
//! to what the full parse produced.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Instant;

use regex::Regex;
use tree_sitter::{Node, Point, Range, Tree};

use super::sql::in_spans;
use super::text::leading_doc_comment;
use super::tree::{
    children, end_line, field, parse, start_line, symbol, traverse, Builder, Source,
};
use super::Lang;
use crate::model::Symbol;

macro_rules! pattern {
    ($text:expr) => {{
        static PATTERN: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($text).expect("valid pattern"));
        &PATTERN
    }};
}

/// Matches the trimmed start of a line that begins a definition or import.
fn definition_start(lang: Lang) -> &'static Regex {
    match lang {
        Lang::Go => pattern!(r"^(?:func|type|var|const|import)\b"),
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => pattern!(concat!(
            r"^(?:(?:export|declare|default|abstract|async)\s+)*",
            r"(?:function\b|(?:class|interface|enum|type|namespace|const|let|var|import)\s",
            r"|export\b|(?:module\.)?exports\.)",
        )),
        Lang::Python => pattern!(r"^(?:(?:async\s+)?def|class|from|import)\s"),
        Lang::Rust => pattern!(concat!(
            r"^(?:pub(?:\s*\([^)]*\))?\s+)?",
            r#"(?:(?:async|unsafe|const|default|extern(?:\s+"[^"]*")?)\s+)*"#,
            r"(?:fn|struct|enum|trait|impl|mod|use|type|union|static|const|macro_rules!)",
            r"(?:\s|<|$)",
        )),
        Lang::Java | Lang::CSharp => pattern!(concat!(
            r"^(?:(?:public|private|protected|internal|static|final|abstract|sealed|partial",
            r"|virtual|override|async|synchronized|readonly|unsafe|default|native)\s+",
            r"|(?:class|interface|enum|record|struct|import|using)\s)",
        )),
        Lang::Kotlin => pattern!(concat!(
            r"^(?:(?:public|private|protected|internal|open|final|abstract|sealed|data|enum",
            r"|inline|value|annotation|inner|override|suspend|operator|infix|tailrec",
            r"|external|expect|actual|companion)\s+)*(?:fun|class|object|interface|import)\b",
        )),
        Lang::Swift => pattern!(concat!(
            r"^(?:(?:public|private|internal|fileprivate|open|final|static|class|override",
            r"|mutating|nonmutating|indirect|required|@\w+)\s+)*",
            r"(?:func|class|struct|enum|protocol|extension|actor|import)\s",
        )),
        Lang::Php => pattern!(concat!(
            r"^(?:(?:public|private|protected|static|final|abstract|readonly)\s+)*",
            r"(?:function|class|interface|trait|enum|use|require|require_once|include",
            r"|include_once)\b",
        )),
        Lang::Ruby => pattern!(r"^(?:def|class|module|require|require_relative)\b"),
        Lang::Proto => pattern!(r"^(?:message|service|enum|rpc|import)\s"),
        Lang::GraphQl => pattern!(
            r"^(?:extend\s+)?(?:type|interface|input|enum|union|scalar|schema|directive|query|mutation|subscription|fragment)\b"
        ),
        Lang::C | Lang::Cpp => pattern!(concat!(
            r"^(?:#\s*include|(?:template|class|struct|enum|namespace|typedef)\b",
            r"|[A-Za-z_][\w \t*&:<>,~\[\]]*\()",
        )),
    }
}

/// Languages whose definitions in broken code are only trusted at column 0.
fn top_level_only(lang: Lang) -> bool {
    matches!(lang, Lang::Go | Lang::C | Lang::Cpp | Lang::GraphQl)
}

/// The name of the type whose members follow `line`.
fn container(lang: Lang, line: &str) -> Option<&str> {
    let types = pattern!(concat!(
        r"^(?:[\w()]+\s+)*?",
        r"(class|struct|trait|interface|module|object|extension|protocol|actor|message|service|enum)",
        r"\s+([A-Za-z_][\w.]*)",
    ));
    let implementation = pattern!(concat!(
        r"^(?:(?:pub(?:\([^)]*\))?|unsafe)\s+)*(impl|trait)\b(?:\s*<(?:[^<>]|<[^<>]*>)*>)?",
        r"(?:[^{]*\sfor\s)?[\s&]*(?:'\w+\s+)?(?:mut\s+)?(?:dyn\s+)?(?:\w+::)*([A-Za-z_]\w*)",
    ));
    let found = match lang {
        Lang::Go | Lang::GraphQl | Lang::C => return None,
        Lang::Rust => implementation.captures(line)?,
        _ => types.captures(line)?,
    };
    found.get(2).map(|name| name.as_str())
}

/// The byte ranges, in order, of the outermost nodes with errors. Preprocessor
/// conditionals are looked into, as one often wraps a whole file.
fn broken_ranges(root: Node) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    traverse(root, |node| {
        if !node.has_error() && !node.is_missing() {
            return false;
        }
        let transparent = node == root && !node.is_error() || node.kind().starts_with("preproc_");
        if !transparent {
            // A missing token is empty; its line still counts.
            ranges.push((
                node.start_byte(),
                node.end_byte().max(node.start_byte() + 1),
            ));
        }
        transparent
    });
    ranges
}

/// A class member line in JavaScript or TypeScript: a method, or a field
/// holding an arrow function. Broken classes leave no other trace of them.
fn member(line: &str) -> Option<&str> {
    let method = pattern!(concat!(
        r"^(?:(?:public|private|protected|static|async|readonly|override|get|set|abstract)\s+)*",
        r"\*?([A-Za-z_$#][\w$]*)\s*(?:<[^>]*>)?\s*\(",
    ));
    let arrow = pattern!(concat!(
        r"^(?:(?:public|private|protected|static|readonly)\s+)*([A-Za-z_$#][\w$]*)\s*",
        r"(?::[^=]+)?=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$][\w$]*)\s*(?::\s*[^=]+)?=>",
    ));
    if let Some(found) = arrow.captures(line) {
        return found.get(1).map(|name| name.as_str());
    }
    let name = method.captures(line)?.get(1)?.as_str();
    let statement = matches!(
        name,
        "if" | "for"
            | "while"
            | "switch"
            | "catch"
            | "function"
            | "return"
            | "else"
            | "do"
            | "try"
            | "with"
    ) || (line.ends_with(';') && !line.starts_with("abstract "));
    (!statement).then_some(name)
}

/// Methods of classes the grammar could not put together.
fn members(source: &Source, skip: &[u32], wanted: impl Fn(usize) -> bool) -> Vec<Symbol> {
    let mut out = Vec::new();
    // The open classes: header indentation, name, and member indentation.
    let mut classes: Vec<(usize, &str, Option<usize>)> = Vec::new();
    let mut offset = 0;
    for (row, line) in source.lines.iter().enumerate() {
        let code = line.trim_start();
        let indent = line.len() - code.len();
        let at = offset + indent;
        offset += line.len() + 1;
        if code.is_empty() || in_spans(skip, at) {
            continue;
        }
        if !code.starts_with(['{', ')', ']']) {
            while classes.last().is_some_and(|&(outer, ..)| outer >= indent) {
                classes.pop();
            }
        }
        if let Some((_, class, level)) = classes.last_mut() {
            if *level.get_or_insert(indent) == indent {
                if let Some(name) = member(code.trim_end()).filter(|_| wanted(at)) {
                    let public = !code.starts_with("private ") && !name.starts_with('#');
                    let header = code.split('{').next().unwrap_or(code);
                    let signature = super::text::normalize_signature(header);
                    let doc = leading_doc_comment(&source.lines, row, &["//"]);
                    let mut entry = symbol(name, "method", Some(class), public, signature, doc);
                    entry.location.line = row + 1;
                    entry.location.end_line = row + 1;
                    out.push(entry);
                }
            }
        }
        if let Some(class) = container(source.lang, code) {
            classes.push((indent, class, None));
        }
    }
    out
}

/// A line that starts a segment.
struct Start {
    offset: usize,
    point: Point,
    /// Whether to parse it; others only end the segment before them.
    wanted: bool,
}

/// Adds what the full parse missed, between the byte offsets of `bounds`.
/// `buffer` is what gets parsed, `tree` the full parse if there is one, and
/// `skip` the comments and literals in which no definition can start.
pub(super) fn recover(
    source: &Source,
    buffer: &str,
    tree: Option<&Tree>,
    bounds: &[Range],
    skip: &[u32],
    out: &mut Builder,
    deadline: Instant,
) {
    let lang = source.lang;
    let (from, to) = bounds
        .first()
        .map_or((0, buffer.len()), |b| (b.start_byte, b.end_byte));
    let pattern = definition_start(lang);
    // Only definitions in or after broken code can have been missed.
    let broken = tree.map(|t| broken_ranges(t.root_node()));
    let is_broken = |at: usize| {
        broken.as_ref().is_none_or(|ranges| {
            let next = ranges.partition_point(|&(_, end)| end <= at);
            ranges.get(next).is_some_and(|&(start, _)| start <= at)
        })
    };
    let mut starts = Vec::new();
    // Enclosing types of each line that starts a definition, by indentation.
    let mut containers: Vec<(usize, &str)> = Vec::new();
    let mut parents: HashMap<usize, &str> = HashMap::new();
    let mut offset = 0;
    for (row, line) in source.lines.iter().enumerate() {
        let code = line.trim_start();
        let indent = line.len() - code.len();
        let at = offset + indent;
        offset += line.len() + 1;
        if at < from || at >= to || code.is_empty() || in_spans(skip, at) {
            continue;
        }
        let closes = !code.starts_with(['{', ')', ']', '#', '*']) && !code.starts_with("//");
        while closes && containers.last().is_some_and(|&(outer, _)| outer >= indent) {
            containers.pop();
        }
        if let Some(&(_, name)) = containers.last() {
            parents.insert(row + 1, name);
        }
        if (indent == 0 || !top_level_only(lang)) && pattern.is_match(code) {
            let wanted = is_broken(at);
            starts.push(Start {
                offset: at,
                point: Point {
                    row,
                    column: indent,
                },
                wanted,
            });
        }
        if let Some(name) = container(lang, code) {
            containers.push((indent, name));
        }
    }

    let end_point = bounds.first().map_or_else(
        || Point {
            row: source.lines.len() - 1,
            column: source.lines.last().map_or(0, |l| l.len()),
        },
        |b| b.end_point,
    );
    // A PHP fragment is only PHP after an opening tag.
    let open_tag = (lang == Lang::Php).then(|| php_tag(source)).flatten();

    let mut found = out.empty();
    for (index, start) in starts.iter().enumerate().filter(|(_, s)| s.wanted) {
        if Instant::now() >= deadline {
            break;
        }
        let next = starts.get(index + 1);
        let range = Range {
            start_byte: start.offset,
            end_byte: next.map_or(to, |n| n.offset),
            start_point: start.point,
            end_point: next.map_or(end_point, |n| n.point),
        };
        let mut ranges: Vec<Range> = open_tag
            .filter(|t| t.end_byte <= range.start_byte)
            .into_iter()
            .collect();
        ranges.push(range);
        let Some(tree) = parse(lang, buffer, &ranges, deadline) else {
            continue;
        };
        let mut segment = out.empty();
        super::extract(source, tree.root_node(), &mut segment);
        for symbol in error_definitions(source, tree.root_node()) {
            segment.result.symbols.push(symbol);
        }
        let indented = start.point.column > 0;
        for mut symbol in segment.result.symbols {
            // A fragment cannot tell locals from module values.
            if indented
                && lang != Lang::Rust
                && matches!(symbol.kind.as_str(), "variable" | "constant" | "export")
            {
                continue;
            }
            if symbol.location.line == start.point.row + 1 {
                adopt(&mut symbol, &parents);
            }
            found.result.symbols.push(symbol);
        }
        for name in &segment.result.imports {
            found.add_import(name);
        }
        for name in &segment.result.sub_imports {
            found.add_sub_import(name);
        }
        if !indented {
            for name in &segment.result.exports {
                found.add_export(name);
            }
        }
    }
    if matches!(lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx) {
        found
            .result
            .symbols
            .extend(members(source, skip, is_broken));
    }

    let mut loose = tree.map_or_else(Vec::new, |t| error_definitions(source, t.root_node()));
    for symbol in &mut loose {
        adopt(symbol, &parents);
    }
    // Module-level names found by keyword alone are exports too. Rust goes by
    // `pub` wherever the item is.
    for symbol in found.result.symbols.clone().iter().chain(&loose) {
        let line = source.lines.get(symbol.location.line.saturating_sub(1));
        let top = line.is_some_and(|l| !l.starts_with([' ', '\t']));
        if (top || lang == Lang::Rust) && symbol.exported && symbol.parent.is_empty() {
            found.add_export(&symbol.name);
        }
    }
    merge(found, loose, out);
}

/// Gives a member recovered on its own the type it sits in.
fn adopt(symbol: &mut Symbol, parents: &HashMap<usize, &str>) {
    if !symbol.parent.is_empty() {
        return;
    }
    let Some(parent) = parents.get(&symbol.location.line) else {
        return;
    };
    symbol.parent = parent.to_string();
    match symbol.kind.as_str() {
        "function" => symbol.kind = "method".to_string(),
        "async_function" => symbol.kind = "async_method".to_string(),
        _ => {}
    }
}

/// Appends what `out` lacks, in the order: segment findings, then stranded
/// keywords. Symbols are the same when name and line agree.
pub(super) fn merge(found: Builder, loose: Vec<Symbol>, out: &mut Builder) {
    let mut seen: HashSet<(String, usize)> = out
        .result
        .symbols
        .iter()
        .map(|s| (s.name.clone(), s.location.line))
        .collect();
    let before = out.result.symbols.len();
    for mut symbol in found.result.symbols.into_iter().chain(loose) {
        if seen.insert((symbol.name.clone(), symbol.location.line)) {
            symbol.location.file.clone_from(&out.result.file);
            out.result.symbols.push(symbol);
        }
    }
    let added = out.result.symbols.len() > before;
    if added {
        out.result.symbols.sort_by_key(|s| s.location.line);
    }
    for name in &found.result.imports {
        out.add_import(name);
    }
    for name in &found.result.sub_imports {
        out.add_sub_import(name);
    }
    for name in &found.result.exports {
        out.add_export(name);
    }
    // Keep exports in the order of their declarations.
    if added {
        let mut first: HashMap<&str, usize> = HashMap::new();
        for s in &out.result.symbols {
            first.entry(&s.name).or_insert(s.location.line);
        }
        out.result
            .exports
            .sort_by_key(|name| first.get(name.as_str()).copied());
    }
}

fn php_tag(source: &Source) -> Option<Range> {
    let at = source.text.find("<?php")?;
    let row = source.text[..at].matches('\n').count();
    let column = at - source.text[..at].rfind('\n').map_or(0, |n| n + 1);
    Some(Range {
        start_byte: at,
        end_byte: at + 5,
        start_point: Point { row, column },
        end_point: Point {
            row,
            column: column + 5,
        },
    })
}

/// The kind declared by a keyword token.
fn keyword_kind(lang: Lang, keyword: &str) -> Option<&'static str> {
    use Lang::*;
    Some(match (lang, keyword) {
        (Python, "def") => "function",
        (JavaScript | TypeScript | Tsx | Php, "function") => "function",
        (Go | Swift, "func") => "function",
        (Rust, "fn") => "function",
        (Kotlin, "fun") => "function",
        (Ruby, "def") => "function",
        (Python | JavaScript | TypeScript | Tsx | Java | CSharp, "class") => "class",
        (Cpp | C | Kotlin | Swift | Php | Ruby, "class") => "class",
        (Java | CSharp | Kotlin | TypeScript | Tsx | Php, "interface") => "interface",
        (Java | CSharp | Php | Rust | Swift | C | Cpp | Proto | GraphQl, "enum") => "enum",
        (TypeScript | Tsx, "enum") => "type",
        (CSharp | Rust | Swift | C | Cpp, "struct") => "struct",
        (Java | CSharp, "record") => "record",
        (Go, "type") => "type",
        (Rust, "trait") | (Php, "trait") => "trait",
        (Rust, "type") => "type",
        (Rust, "const" | "static") => "constant",
        (Kotlin, "object") => "object",
        (Swift, "protocol") => "protocol",
        (Swift, "actor") => "actor",
        (Swift, "extension") => "extension",
        (Ruby, "module") => "module",
        (Proto, "message") => "message",
        (Proto, "service") => "service",
        (Proto, "rpc") => "rpc",
        (GraphQl, "type") => "type",
        (GraphQl, "interface") => "interface",
        (GraphQl, "input") => "input",
        (GraphQl, "union") => "union",
        (GraphQl, "scalar") => "scalar",
        _ => return None,
    })
}

/// Whether a symbol known only by its keyword and name is exported.
fn exported_by_name(lang: Lang, name: &str) -> bool {
    match lang {
        Lang::Go => name.starts_with(char::is_uppercase),
        Lang::Python | Lang::Ruby => !name.starts_with('_'),
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx | Lang::Rust => false,
        Lang::Java | Lang::CSharp | Lang::Php => false,
        _ => true,
    }
}

/// Declarations the grammar saw but could not assemble. Their file is filled in
/// when merged.
fn error_definitions(source: &Source, root: Node) -> Vec<Symbol> {
    let lang = source.lang;
    let mut out = Vec::new();
    if !root.has_error() {
        return out;
    }
    traverse(root, |node| {
        if !node.is_error() {
            return node.has_error();
        }
        let parts = children(node);
        for (at, part) in parts.iter().enumerate() {
            let (kind, name) = if part.is_named() {
                // JavaScript reads a stranded declaration as an expression.
                match part.kind() {
                    "function_expression" => ("function", field(*part, "name")),
                    "class" => ("class", field(*part, "name")),
                    _ => continue,
                }
            } else {
                let Some(kind) = keyword_kind(lang, part.kind()) else {
                    continue;
                };
                let name = parts.get(at + 1).copied().filter(|n| {
                    let kind = n.kind();
                    n.is_named()
                        && (kind.ends_with("identifier")
                            || kind.ends_with("name")
                            || kind == "name"
                            || kind == "constant")
                });
                (kind, name)
            };
            let Some(name_node) = name else { continue };
            let name = source.of(name_node);
            if name.contains(char::is_whitespace) {
                continue;
            }
            let is_async = at > 0 && parts[at - 1].kind() == "async";
            let kind = if is_async && lang == Lang::Python {
                "async_function"
            } else {
                kind
            };
            let line = start_line(name_node);
            let index = line - 1;
            let signature = if lang == Lang::Python {
                super::python::signature(source, index)
            } else {
                source.line_signature(name_node)
            };
            let doc = leading_doc_comment(&source.lines, index, &["///", "//", "#"]);
            let script = matches!(lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx);
            // Such as `pub type Opaque;`, which the Rust grammar rejects.
            let public = at > 0 && parts[at - 1].kind() == "visibility_modifier";
            let exported = public
                || exported_by_name(lang, name)
                || (script && signature.starts_with("export "));
            let mut entry = symbol(name, kind, None, exported, signature, doc);
            entry.location.line = line;
            entry.location.end_line = end_line(node).max(line);
            out.push(entry);
        }
        true
    });
    out
}
