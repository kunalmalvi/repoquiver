//! Recovery for files with syntax errors. An unclosed bracket or a construct
//! the grammar does not know can swallow everything after it, so each line that
//! starts a definition is also parsed as the start of its own segment, and
//! declaration keywords stranded in error nodes are read. The findings are added
//! to what the full parse produced.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Instant;

use regex::Regex;
use tree_sitter::{Node, Point, Range, Tree};

use super::sql::in_spans;
use super::text::normalize_signature;
use super::tree::{
    bounded_name, children, end_line, field, parse, start_line, symbol, traverse, Builder, Source,
};
use super::Lang;
use crate::model::Symbol;

/// The longest block whose end is searched for.
const MAX_BLOCK_LINES: usize = 5_000;
/// The longest segment parsed to keep a body whole.
const MAX_SEGMENT_BYTES: usize = 32 * 1024;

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
        Lang::Python => pattern!(concat!(
            r"^(?:(?:(?:async\s+)?def|class|from|import)\s",
            // A module constant.
            r"|[A-Z][A-Z0-9_]*\s*(?::|=(?:[^=]|$)))",
        )),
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

/// A constructor of `class`, which the grammar cannot read outside its class.
fn constructor<'a>(line: &'a str, class: &str) -> Option<&'a str> {
    let declaration = pattern!(r"^(?:(?:public|private|protected)\s+)?([A-Za-z_]\w*)\s*\(");
    let name = declaration.captures(line)?.get(1)?.as_str();
    (name == class && !line.trim_end().ends_with(';')).then_some(name)
}

/// Methods of classes the grammar could not put together.
fn members(
    source: &Source,
    skip: &[u32],
    wanted: impl Fn(usize) -> bool,
    deadline: Instant,
) -> Vec<Symbol> {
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
                let script = !matches!(source.lang, Lang::Java | Lang::CSharp);
                let found = if script {
                    member(code.trim_end())
                } else {
                    constructor(code, class)
                };
                if let Some(name) = found.filter(|_| wanted(at)) {
                    let public = if script {
                        !code.starts_with("private ") && !name.starts_with('#')
                    } else {
                        code.starts_with("public ")
                    };
                    let header = code.split('{').next().unwrap_or(code);
                    let signature = normalize_signature(header);
                    let doc = source.doc_comment(row, &["//"]);
                    let mut entry = symbol(name, "method", Some(class), public, signature, doc);
                    entry.location.line = row + 1;
                    let end = (Instant::now() < deadline)
                        .then(|| block_end(source, row, &[]))
                        .flatten();
                    entry.location.end_line = end.unwrap_or(row + 1);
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
    let string_lines = match lang {
        Lang::Python => super::python::string_lines(&source.lines),
        _ => Vec::new(),
    };
    let mut starts = Vec::new();
    // Enclosing types of each line that starts a definition, by indentation:
    // header indentation, name, whether the body has opened, and the
    // indentation of the first line inside it.
    let mut containers: Vec<(usize, &str, bool, Option<usize>)> = Vec::new();
    let mut parents: HashMap<usize, &str> = HashMap::new();
    // The same, for lines at the level of the type's own members.
    let mut members_of: HashMap<usize, &str> = HashMap::new();
    // Where each line's code starts.
    let mut offsets = Vec::with_capacity(source.lines.len());
    let mut offset = 0;
    for (row, line) in source.lines.iter().enumerate() {
        let code = line.trim_start();
        let indent = line.len() - code.len();
        let at = offset + indent;
        offset += line.len() + 1;
        offsets.push(at);
        if at < from || at >= to || code.is_empty() || in_spans(skip, at) {
            continue;
        }
        // Text in a string says nothing about where a class ends.
        let closes = !code.starts_with(['{', ')', ']', '#', '*'])
            && !code.starts_with("//")
            && !string_lines.get(row).is_some_and(|&inside| inside);
        while closes
            && containers
                .last()
                .is_some_and(|&(outer, ..)| outer >= indent)
        {
            containers.pop();
        }
        let opens = match lang {
            Lang::Python => code.trim_end().ends_with(':'),
            _ => code.contains('{'),
        };
        if let Some((_, name, opened, inside)) = containers.last_mut() {
            if !*opened {
                *opened = opens;
            } else if closes && *inside.get_or_insert(indent) == indent {
                members_of.insert(row + 1, *name);
            }
            // Rust nests members in macros more often than functions in
            // functions; Python the other way round.
            if lang != Lang::Python || members_of.contains_key(&(row + 1)) {
                parents.insert(row + 1, *name);
            }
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
        // A type closed on its own line holds nothing further down.
        let closed = code.contains('}') && code.matches('{').count() <= code.matches('}').count();
        if let Some(name) = container(lang, code).filter(|_| !closed) {
            containers.push((indent, name, opens, None));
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

    // For each start, the next one that is not indented further.
    let mut siblings = vec![starts.len(); starts.len()];
    let mut pending: Vec<usize> = Vec::new();
    for (index, start) in starts.iter().enumerate() {
        while let Some(&open) = pending.last() {
            if starts[open].point.column < start.point.column {
                break;
            }
            siblings[open] = index;
            pending.pop();
        }
        pending.push(index);
    }

    let mut found = out.empty();
    for (index, start) in starts.iter().enumerate().filter(|(_, s)| s.wanted) {
        if Instant::now() >= deadline {
            break;
        }
        // Up to the next definition at this indentation or less, so that
        // bodies stay whole; if that does not parse, up to the next one of
        // any kind, then the line alone.
        let mut ends = Vec::with_capacity(3);
        let sibling = siblings[index];
        if starts.get(sibling).map_or(to, |n| n.offset) - start.offset <= MAX_SEGMENT_BYTES {
            ends.push(
                starts
                    .get(sibling)
                    .map_or((to, end_point), |n| (n.offset, n.point)),
            );
        }
        let next = starts.get(index + 1);
        ends.push(next.map_or((to, end_point), |n| (n.offset, n.point)));
        let row = start.point.row;
        let line = source.lines.get(row).map_or(0, |l| l.len());
        let line_end = start.offset + line.saturating_sub(start.point.column);
        let column = line;
        let line_end = line_end.min(to);
        ends.push((line_end, Point { row, column }));
        ends.dedup_by_key(|&mut (end, _)| end);

        let mut segment = out.empty();
        for (end_byte, end_point) in ends {
            let range = Range {
                start_byte: start.offset,
                end_byte,
                start_point: start.point,
                end_point,
            };
            let mut ranges: Vec<Range> = open_tag
                .filter(|t| t.end_byte <= range.start_byte)
                .into_iter()
                .collect();
            ranges.push(range);
            let Some(tree) = parse(lang, buffer, &ranges, deadline) else {
                continue;
            };
            let mut read = out.empty();
            super::extract(source, tree.root_node(), &mut read);
            let starts_here = |s: &Symbol| s.location.line == row + 1;
            // A definition read whole beats one known by its keyword alone.
            let whole = read.result.symbols.iter().any(starts_here);
            for symbol in error_definitions(source, tree.root_node()) {
                read.result.symbols.push(symbol);
            }
            let better = !segment.result.symbols.iter().any(starts_here)
                && read.result.symbols.iter().any(starts_here);
            let cut = end_byte == line_end;
            if whole && !cut || better || segment.result.symbols.is_empty() {
                segment = read;
            }
            if whole || !tree.root_node().has_error() {
                break;
            }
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
            // Further lines of the segment are only trusted as direct members.
            if symbol.location.line == start.point.row + 1 {
                adopt(&mut symbol, &parents);
            } else if matches!(lang, Lang::Java | Lang::CSharp) {
                adopt(&mut symbol, &members_of);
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
    if matches!(
        lang,
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx | Lang::Java | Lang::CSharp
    ) {
        found
            .result
            .symbols
            .extend(members(source, skip, is_broken, deadline));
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
    // The full parse may have lost the class around a member.
    for symbol in &mut out.result.symbols {
        let line = symbol.location.line;
        let value = matches!(symbol.kind.as_str(), "variable" | "constant" | "export");
        // Java has no free functions, so a member read as one lost its class.
        let orphan = lang == Lang::Java && symbol.kind == "function";
        if !value && members_of.contains_key(&line) && (orphan || is_broken(offsets[line - 1])) {
            // Indentation says more about Python than a tree with errors does.
            if lang == Lang::Python {
                symbol.parent.clear();
            }
            adopt(symbol, &members_of);
        }
    }
    merge(found, loose, out);
    stop_at_siblings(source, &starts, &siblings, out);
    for symbol in &mut out.result.symbols {
        if Instant::now() >= deadline {
            break;
        }
        let row = symbol.location.line.saturating_sub(1);
        let has_body = match symbol.kind.as_str() {
            "class" | "interface" | "enum" | "trait" | "record" | "module" | "object" => true,
            // `struct T values[] = {` opens a value, not the type's body.
            "struct" => !symbol.signature.contains('='),
            _ => false,
        };
        if has_body && offsets.get(row).is_some_and(|&at| is_broken(at)) {
            if let Some(end) = block_end(source, row, &string_lines) {
                symbol.location.end_line = symbol.location.end_line.max(end);
            }
        }
    }
}

/// The last line of the block that opens at `row`, going by indentation in
/// Python and by braces elsewhere. A tree with errors may cut it short.
fn block_end(source: &Source, row: usize, string_lines: &[bool]) -> Option<usize> {
    let lines = source.lines.get(row..)?;
    let lines = &lines[..lines.len().min(MAX_BLOCK_LINES)];
    let header = lines.first()?;
    let indent = header.len() - header.trim_start().len();

    if source.lang == Lang::Python {
        let mut end = None;
        for (at, line) in lines.iter().enumerate().skip(1) {
            let code = line.trim_start();
            if code.is_empty() || code.starts_with('#') {
                continue;
            }
            let quoted = string_lines.get(row + at).is_some_and(|&inside| inside);
            if !quoted && line.len() - code.len() <= indent && !code.starts_with([')', ']', ':']) {
                break;
            }
            end = Some(row + at + 1);
        }
        return end;
    }
    // Only a body closed by a brace in the header's column is trusted, so that
    // a missing or stray brace cannot stretch it over the rest of the file.
    let mut depth = 0usize;
    let mut opened = false;
    for (at, line) in lines.iter().enumerate() {
        let code = line.trim_start();
        if code.starts_with("//") || code.starts_with('*') || code.starts_with("/*") {
            continue;
        }
        let mut quote = None;
        let mut escaped = false;
        let mut previous = ' ';
        for c in code.chars() {
            match quote {
                Some(open) => {
                    if c == open && !escaped {
                        quote = None;
                    }
                    escaped = c == '\\' && !escaped;
                }
                None => match c {
                    '"' | '`' => quote = Some(c),
                    // A Rust lifetime is no quote.
                    '\'' if source.lang != Lang::Rust => quote = Some(c),
                    '/' if previous == '/' => break,
                    // `struct T;` and prototypes have no body.
                    ';' if !opened && depth == 0 => return None,
                    '{' => {
                        depth += 1;
                        opened = true;
                    }
                    '}' => depth = depth.checked_sub(1)?,
                    _ => {}
                },
            }
            previous = c;
        }
        if opened && depth == 0 {
            let closes = code.starts_with('}') && line.len() - code.len() == indent;
            return closes.then_some(row + at + 1);
        }
    }
    None
}

/// An unfinished header, such as `func Broken(`, can take in the declarations
/// that follow it. When a signature runs into the next definition indented no
/// further, the symbol and its signature end before that definition.
fn stop_at_siblings(source: &Source, starts: &[Start], siblings: &[usize], out: &mut Builder) {
    let comment = |line: &str| {
        let line = line.trim_start();
        line.is_empty()
            || ["//", "/*", "*", "#", "@"]
                .iter()
                .any(|mark| line.starts_with(mark))
    };
    // For the last definition looked at: its row, the start of its line, and
    // the row after the last code before it. Many symbols can share one, and
    // reading it again for each would be quadratic.
    let mut last: Option<(usize, String, usize)> = None;
    for symbol in &mut out.result.symbols {
        let row = symbol.location.line.saturating_sub(1);
        let at = starts.partition_point(|s| s.point.row < row);
        if starts.get(at).is_none_or(|s| s.point.row != row) {
            continue;
        }
        let Some(next) = siblings.get(at).and_then(|&i| starts.get(i)) else {
            continue;
        };
        if next.point.row >= symbol.location.end_line {
            continue;
        }
        if last.as_ref().is_none_or(|l| l.0 != next.point.row) {
            let following = source.lines.get(next.point.row).map_or("", |l| l.trim());
            let following = normalize_signature(crate::util::take_chars(following, 24));
            let mut end = next.point.row;
            while end > 0 && source.lines.get(end - 1).is_some_and(|l| comment(l)) {
                end -= 1;
            }
            last = Some((next.point.row, following, end));
        }
        let Some((_, following, code_end)) = &last else {
            continue;
        };
        let Some(cut) = symbol.signature.find(following).filter(|&c| c > 0) else {
            continue;
        };
        symbol.signature = normalize_signature(&symbol.signature[..cut]);
        symbol.location.end_line = (*code_end).max(row + 1).max(symbol.location.line);
    }
}

/// Gives a member recovered on its own the type it sits in.
fn adopt(symbol: &mut Symbol, parents: &HashMap<usize, &str>) {
    if !symbol.parent.is_empty() {
        return;
    }
    let Some(parent) = parents.get(&symbol.location.line) else {
        return;
    };
    symbol.parent = bounded_name(parent).to_string();
    match symbol.kind.as_str() {
        "function" => symbol.kind = "method".to_string(),
        "async_function" => symbol.kind = "async_method".to_string(),
        _ => {}
    }
}

/// Appends what `out` lacks, in the order: segment findings, then stranded
/// keywords. Symbols are the same when name and line agree.
pub(super) fn merge(found: Builder, loose: Vec<Symbol>, out: &mut Builder) {
    let mut seen: HashMap<(String, usize), usize> = out
        .result
        .symbols
        .iter()
        .enumerate()
        .map(|(at, s)| ((s.name.clone(), s.location.line), at))
        .collect();
    let before = out.result.symbols.len();
    for mut symbol in found.result.symbols.into_iter().chain(loose) {
        match seen.entry((symbol.name.clone(), symbol.location.line)) {
            Entry::Vacant(free) => {
                free.insert(out.result.symbols.len());
                symbol.location.file.clone_from(&out.result.file);
                out.result.symbols.push(symbol);
            }
            // A broken class body can leave a member looking like a free
            // function in one reading; the other knows its type.
            Entry::Occupied(at) => {
                let known = &mut out.result.symbols[*at.get()];
                if known.parent.is_empty() && !symbol.parent.is_empty() {
                    known.parent = symbol.parent;
                    known.kind = symbol.kind;
                }
            }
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
        (TypeScript | Tsx, "enum" | "type") => "type",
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
            let doc = source.doc_comment(index, &["///", "//", "#"]);
            let script = matches!(lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx);
            // Such as `pub type Opaque;`, which the Rust grammar rejects.
            let public = at > 0 && parts[at - 1].kind() == "visibility_modifier";
            let declared = matches!(lang, Lang::Java | Lang::CSharp | Lang::Php);
            let exported = public
                || exported_by_name(lang, name)
                || (script && signature.starts_with("export "))
                || (declared && signature.starts_with("public "))
                || (lang == Lang::Rust && signature.starts_with("pub "));
            let mut entry = symbol(name, kind, None, exported, signature, doc);
            entry.location.line = line;
            entry.location.end_line = end_line(node).max(line);
            out.push(entry);
        }
        true
    });
    out
}
