//! Python.

use std::borrow::Cow;
use std::path::Path;

use tree_sitter::Node;

use super::text::clean_doc_comment;
use super::tree::{
    child_of_kind, field, named, preorder, start_line, symbol, traverse, Builder, Source,
    MAX_NAME_BYTES,
};

/// Lines read for one `def` or `class` header.
const MAX_HEADER_LINES: usize = 40;

/// Comment lines left at each end of a long run of them.
const KEPT_COMMENT_LINES: usize = 32;
/// How often the comments of a run may move further left and still be kept
/// there.
const KEPT_OUTDENTS: usize = 32;

#[derive(Clone, Copy, Default)]
struct Scope<'t> {
    /// Class whose body is being walked.
    class: &'t str,
    /// Inside a function or class body.
    local: bool,
    /// Under `if TYPE_CHECKING:`, which never runs.
    type_only: bool,
}

/// What a module says it offers, beyond what it defines.
#[derive(Default)]
struct Api {
    /// The names listed in `__all__`.
    all: Vec<String>,
    /// `__all__` also takes in the lists of other modules.
    combined: bool,
    /// What a package's `__init__.py` imports from the package itself.
    passed_on: Vec<String>,
    /// Modules it imports everything from.
    stars: Vec<String>,
}

pub(super) fn extract<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    let path = Path::new(&out.result.file);
    // The directories of a package, when this file declares it.
    let package: Option<Vec<String>> = path
        .file_name()
        .filter(|name| *name == "__init__.py")
        .and(path.parent())
        .map(|dir| {
            dir.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect()
        });
    let mut api = Api::default();
    preorder(root, Scope::default(), |node, scope, next| {
        match node.kind() {
            "import_statement" => {
                for child in named(node) {
                    let name = imported_name(source, child);
                    if scope.type_only {
                        out.add_type_import(name);
                    } else {
                        out.add_import(name);
                    }
                }
            }
            "future_import_statement" => out.add_import("__future__"),
            "import_from_statement" => {
                from_import(source, node, scope.type_only, out);
                if let Some(package) = package.as_deref().filter(|_| !scope.local) {
                    if !scope.type_only {
                        re_export(source, node, package, &mut api);
                    }
                }
            }
            "if_statement" if is_type_checking(source, node) => {
                let consequence = field(node, "consequence");
                let checked = Scope {
                    type_only: true,
                    ..scope
                };
                next.extend(
                    consequence
                        .into_iter()
                        .flat_map(named)
                        .map(|c| (c, checked)),
                );
                // `elif` and `else` do run.
                let others = named(node).into_iter();
                next.extend(
                    others
                        .filter(|c| matches!(c.kind(), "elif_clause" | "else_clause"))
                        .map(|c| (c, scope)),
                );
            }
            "augmented_assignment" if !scope.local => {
                if source.text_of(field(node, "left")) == "__all__" {
                    listed_names(source, field(node, "right"), &mut api);
                }
            }
            "call"
                if !scope.local
                    && matches!(
                        source.text_of(field(node, "function")),
                        "__all__.extend" | "__all__.append"
                    ) =>
            {
                listed_names(source, field(node, "arguments"), &mut api);
            }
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
                    ..scope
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
                    ..scope
                };
                next.extend(body.into_iter().flat_map(named).map(|c| (c, inner)));
            }
            "assignment" => {
                let left = field(node, "left").filter(|l| l.kind() == "identifier");
                let name = source.text_of(left);
                if !scope.local && name == "__all__" {
                    listed_names(source, field(node, "right"), &mut api);
                }
                // Module globals such as `app = Flask(__name__)` are imported
                // by name like any other definition.
                let constant = is_constant(name);
                let assigned = field(node, "right").is_some() && name != "__all__";
                if !scope.local && !name.is_empty() && (constant || assigned) {
                    let exported = constant || !name.starts_with('_');
                    if exported {
                        out.add_export(name);
                    }
                    let doc = source.doc_comment(start_line(node) - 1, &["#"]);
                    let signature = source.snippet(node.start_byte(), node.end_byte());
                    let kind = if constant { "constant" } else { "variable" };
                    let entry = symbol(name, kind, None, exported, signature, doc);
                    out.add_symbol(entry, node, left);
                }
            }
            // `if`, `try`, and `with` blocks do not open a scope in Python.
            _ => next.extend(named(node).into_iter().map(|c| (c, scope))),
        }
    });

    // `__all__` is the whole interface where there is one.
    for name in &api.all {
        out.add_export(name);
    }
    if api.all.is_empty() {
        for name in &api.passed_on {
            out.add_export(name);
        }
    }
    if api.all.is_empty() || api.combined {
        for module in &api.stars {
            out.add_star_export(module);
        }
    }
}

fn is_type_checking(source: &Source, statement: Node) -> bool {
    let condition = source.text_of(field(statement, "condition"));
    condition == "TYPE_CHECKING" || condition.ends_with(".TYPE_CHECKING")
}

/// The string literals of an `__all__` value.
fn listed_names(source: &Source, value: Option<Node>, api: &mut Api) {
    let Some(value) = value else {
        return;
    };
    traverse(value, |node| match node.kind() {
        "string" => {
            if let Some(content) = child_of_kind(node, "string_content") {
                api.all.push(source.of(content).to_string());
            }
            false
        }
        "attribute" | "identifier" => {
            api.combined = true;
            false
        }
        _ => true,
    });
}

/// Records what `from <this package> import …` passes on to its users.
fn re_export(source: &Source, node: Node, package: &[String], api: &mut Api) {
    let module: String = source
        .text_of(field(node, "module_name"))
        .split_whitespace()
        .collect();
    if module.len() > MAX_NAME_BYTES {
        return;
    }
    let own = module.starts_with('.') || {
        let parts: Vec<&str> = module.split('.').collect();
        (1..=parts.len().min(package.len()))
            .any(|length| package[package.len() - length..] == parts[..length])
    };
    if !own {
        return;
    }
    if child_of_kind(node, "wildcard_import").is_some() {
        api.stars.push(module);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children_by_field_name("name", &mut cursor) {
        let shown = if child.kind() == "aliased_import" {
            source.text_of(field(child, "alias"))
        } else {
            source.of(child)
        };
        if child.is_named() && !shown.starts_with('_') {
            api.passed_on.push(shown.to_string());
        }
    }
}

/// An imported name without its `as alias` part.
fn imported_name<'a>(source: &Source<'a>, node: Node) -> &'a str {
    if node.kind() == "aliased_import" {
        return source.text_of(field(node, "name"));
    }
    source.of(node)
}

fn from_import(source: &Source, node: Node, type_only: bool, out: &mut Builder) {
    let module: String = source
        .text_of(field(node, "module_name"))
        .split_whitespace()
        .collect();
    let import = |out: &mut Builder, name: &str| {
        if type_only {
            out.add_type_import(name);
        } else {
            out.add_import(name);
        }
    };
    import(out, &module);
    if module.len() > MAX_NAME_BYTES {
        return; // no such module, and every name would copy it
    }
    if !type_only && child_of_kind(node, "wildcard_import").is_some() {
        // Marks that the module itself is needed, not only its submodules.
        out.add_sub_import(&format!("{module}:*"));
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
            import(out, &format!("{module}{name}"));
        } else if type_only {
            out.add_type_sub_import(&format!("{module}.{name}"));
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

/// Blanks the middle of each long run of comment lines. The grammar's
/// indentation scanner reads to the end of the run again after every comment in
/// it, so a few thousand lines exhaust the parse timeout. The lines that decide
/// where an indented block ends stay: both ends of a run, and those on either
/// side of a move further left. Returns the text and the blanked comments.
pub(super) fn mask_comment_runs(text: &str) -> (Cow<'_, str>, Vec<(usize, usize)>) {
    let comment = |line: &str| {
        line.trim_start_matches([' ', '\t', '\x0c'])
            .starts_with('#')
    };
    let mut blanked = Vec::new();
    if text.split('\n').filter(|line| comment(line)).count() <= 2 * KEPT_COMMENT_LINES {
        return (text.into(), blanked);
    }
    let mut scanner = Scanner::default();
    // The comment lines of the run so far.
    let mut run: Vec<CommentLine> = Vec::new();
    let mut offset = 0;
    for line in text.split('\n') {
        let in_string = scanner.quote.is_some();
        scanner.scan(line);
        if !in_string && comment(line) {
            let hash = line.find('#').unwrap_or_default();
            // Counted as the grammar does.
            let indent = line[..hash].bytes().fold(0, |width, byte| match byte {
                b' ' => width + 1,
                b'\t' => width + 8,
                _ => 0,
            });
            run.push(CommentLine {
                indent,
                start: offset + hash,
                end: offset + line.len(),
            });
        } else if in_string || !line.trim().is_empty() {
            blank_middle(&run, &mut blanked);
            run.clear();
        }
        offset += line.len() + 1;
    }
    blank_middle(&run, &mut blanked);
    if blanked.is_empty() {
        return (text.into(), blanked);
    }
    let mut masked = String::with_capacity(text.len());
    let mut done = 0;
    for &(start, end) in &blanked {
        masked.push_str(&text[done..start]);
        masked.extend(std::iter::repeat_n(' ', end - start));
        done = end;
    }
    masked.push_str(&text[done..]);
    (masked.into(), blanked)
}

/// A line that holds only a comment: how far in, and where the comment is.
struct CommentLine {
    indent: usize,
    start: usize,
    end: usize,
}

/// Adds the comments of a run that can go.
fn blank_middle(run: &[CommentLine], blanked: &mut Vec<(usize, usize)>) {
    if run.len() <= 2 * KEPT_COMMENT_LINES {
        return;
    }
    let mut kept = vec![false; run.len()];
    kept[..KEPT_COMMENT_LINES].fill(true);
    kept[run.len() - KEPT_COMMENT_LINES..].fill(true);
    let mut least = run[0].indent;
    let mut outdents = 0;
    for (at, line) in run.iter().enumerate().skip(1) {
        if line.indent < least && outdents < KEPT_OUTDENTS {
            least = line.indent;
            outdents += 1;
            kept[at - 1] = true;
            kept[at] = true;
        }
    }
    let rest = run.iter().zip(kept).filter(|(_, kept)| !kept);
    blanked.extend(rest.map(|(line, _)| (line.start, line.end)));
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
