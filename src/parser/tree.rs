//! Parsing with per-thread parsers, iterative tree traversal, and the builder
//! that collects a `ParseResult`. Nothing here recurses, so deeply nested input
//! cannot overflow the stack.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Instant;

use tree_sitter::{Node, ParseOptions, ParseState, Parser, Point, Range, Tree, TreeCursor};

use super::text::{leading_doc_comment, normalize_signature};
use super::Lang;
use crate::model::{Location, ParseResult, Symbol};

/// Bounds the text read for one signature; far above what is kept.
pub(super) const MAX_SIGNATURE_BYTES: usize = 2048;

/// The longest name copied into each of many results, such as the type of a
/// member or the module of an imported name. A file can hold one name of half
/// its size and tens of thousands of users of it.
pub(super) const MAX_NAME_BYTES: usize = 512;

/// `name`, cut to `MAX_NAME_BYTES`.
pub(super) fn bounded_name(name: &str) -> &str {
    let mut end = name.len().min(MAX_NAME_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

thread_local! {
    static PARSER: RefCell<Parser> = RefCell::new(Parser::new());
}

/// Parses `buffer`, limited to `ranges` when not empty. `None` when the
/// deadline passes first.
pub(super) fn parse(lang: Lang, buffer: &str, ranges: &[Range], deadline: Instant) -> Option<Tree> {
    PARSER.with_borrow_mut(|parser| {
        // A cancelled parse would otherwise resume on the next call.
        parser.reset();
        parser.set_language(&lang.grammar()).ok()?;
        parser.set_included_ranges(ranges).ok()?;
        let bytes = buffer.as_bytes();
        let mut read = |offset: usize, _: Point| bytes.get(offset..).unwrap_or_default();
        let mut expired = |_: &ParseState| Instant::now() >= deadline;
        let options = ParseOptions::new().progress_callback(&mut expired);
        parser.parse_with_options(&mut read, None, Some(options))
    })
}

/// One file: its CRLF-normalized text, split into lines.
pub(super) struct Source<'a> {
    pub lang: Lang,
    pub text: &'a str,
    pub lines: Vec<&'a str>,
    /// The last doc comment read. Many declarations can share a line, and
    /// reading a long one again for each would be quadratic.
    doc: RefCell<Option<Doc>>,
    /// The last statement header read by `header`, for the same reason.
    header: RefCell<Option<(usize, String)>>,
}

/// The line and comment markers a doc comment was read for, and its text.
type Doc = (usize, &'static [&'static str], String);

impl<'a> Source<'a> {
    pub fn new(lang: Lang, text: &'a str) -> Self {
        Source {
            lang,
            text,
            lines: text.split('\n').collect(),
            doc: RefCell::default(),
            header: RefCell::default(),
        }
    }

    /// The comment above line `index`, as `leading_doc_comment` reads it.
    pub fn doc_comment(&self, index: usize, prefixes: &'static [&'static str]) -> String {
        match &*self.doc.borrow() {
            Some((at, marks, doc)) if *at == index && *marks == prefixes => return doc.clone(),
            _ => {}
        }
        let doc = leading_doc_comment(&self.lines, index, prefixes);
        *self.doc.borrow_mut() = Some((index, prefixes, doc.clone()));
        doc
    }

    /// What `read` makes of the statement starting on line `index`, computed
    /// once for all the declarations on that line. There is one reader per file.
    pub fn header(&self, index: usize, read: impl FnOnce() -> String) -> String {
        match &*self.header.borrow() {
            Some((at, header)) if *at == index => return header.clone(),
            _ => {}
        }
        let header = read();
        *self.header.borrow_mut() = Some((index, header.clone()));
        header
    }

    pub fn slice(&self, start: usize, end: usize) -> &'a str {
        self.text.get(start..end).unwrap_or_default()
    }

    /// The source text of a node.
    pub fn of(&self, node: Node) -> &'a str {
        self.slice(node.start_byte(), node.end_byte())
    }

    /// The text of an optional node, or "".
    pub fn text_of(&self, node: Option<Node>) -> &'a str {
        node.map_or("", |n| self.of(n))
    }

    /// Where the node's first line ends, or the node if sooner. Bounded, so that
    /// minified files stay linear.
    pub fn first_line_end(&self, node: Node) -> usize {
        let start = node.start_byte();
        let limit = node.end_byte().min(start + MAX_SIGNATURE_BYTES);
        let head = &self.text.as_bytes()[start..limit.min(self.text.len()).max(start)];
        head.iter()
            .position(|&b| b == b'\n')
            .map_or(limit, |at| start + at)
    }

    /// The normalized source between two offsets.
    pub fn snippet(&self, start: usize, end: usize) -> String {
        self.prefixed_snippet("", start, end)
    }

    /// `snippet` with a keyword in front, counted against the length limit.
    pub fn prefixed_snippet(&self, prefix: &str, start: usize, end: usize) -> String {
        let mut end = end
            .min(self.text.len())
            .min(start.saturating_add(MAX_SIGNATURE_BYTES));
        while end > start && !self.text.is_char_boundary(end) {
            end -= 1;
        }
        let text = self.slice(start, end);
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        normalize_signature(&format!("{prefix}{text}"))
    }

    /// The normalized text of the line the node starts on. A very long line is
    /// read from the node on.
    pub fn line_signature(&self, node: Node) -> String {
        let column = node.start_position().column;
        let line_start = node.start_byte().saturating_sub(column);
        let start = if column < MAX_SIGNATURE_BYTES {
            line_start
        } else {
            node.start_byte()
        };
        let rest = self
            .lines
            .get(node.start_position().row)
            .map_or(0, |l| l.len());
        self.snippet(start, line_start + rest)
    }

    /// Where a C declaration's line starts, if only decorations that the
    /// grammar did not get to see precede the node on it.
    pub fn decorated_start(&self, node: Node) -> usize {
        let start = node.start_byte();
        let column = node.start_position().column;
        if column > MAX_SIGNATURE_BYTES {
            return start;
        }
        let line = start.saturating_sub(column);
        let prefix = self.slice(line, start);
        if prefix.contains([';', '{', '}', '#']) || prefix.contains("*/") || prefix.contains("//") {
            start
        } else {
            line
        }
    }

    /// Whether only whitespace precedes the node on its line.
    pub fn starts_line(&self, node: Node) -> bool {
        let start = node.start_byte();
        let line = self.slice(start.saturating_sub(node.start_position().column), start);
        // From the end, which stops at once after other code: trimming the start
        // of a long blank run for every declaration on it would be quadratic.
        line.trim_start_matches('\u{feff}').trim_end().is_empty()
    }
}

pub(super) fn start_line(node: Node) -> usize {
    node.start_position().row + 1
}

pub(super) fn end_line(node: Node) -> usize {
    let end = node.end_position();
    let line = end.row + 1;
    if end.column == 0 && line > start_line(node) {
        line - 1
    } else {
        line
    }
}

/// All direct children, named and anonymous.
pub(super) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    // Most nodes are leaves, for which a cursor would be allocated in vain.
    if node.child_count() == 0 {
        return Vec::new();
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

/// The named direct children.
pub(super) fn named(node: Node<'_>) -> Vec<Node<'_>> {
    if node.named_child_count() == 0 {
        return Vec::new();
    }
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

pub(super) fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

/// The first direct child, named or not, of the given kind.
pub(super) fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).find(|c| c.kind() == kind);
    found
}

/// Visits a tree in source order with a per-node scope. `visit` queues the
/// children to visit next, in source order, each with its own scope.
pub(super) fn preorder<'t, S>(
    root: Node<'t>,
    scope: S,
    mut visit: impl FnMut(Node<'t>, S, &mut Vec<(Node<'t>, S)>),
) {
    let mut stack = vec![(root, scope)];
    let mut next = Vec::new();
    while let Some((node, scope)) = stack.pop() {
        visit(node, scope, &mut next);
        stack.extend(next.drain(..).rev());
    }
}

/// Visits every node in source order; `visit` returns whether to descend.
pub(super) fn traverse<'t>(root: Node<'t>, mut visit: impl FnMut(Node<'t>) -> bool) {
    let mut cursor: TreeCursor<'t> = root.walk();
    let mut depth = 0usize;
    loop {
        if visit(cursor.node()) && cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        loop {
            if depth == 0 {
                return;
            }
            if cursor.goto_next_sibling() {
                break;
            }
            cursor.goto_parent();
            depth -= 1;
        }
    }
}

/// Node kinds that are comments or literal text. Interpolated code is held in
/// sibling or child nodes of other kinds and stays visible.
fn non_code_kinds(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Go => &[
            "comment",
            "interpreted_string_literal_content",
            "raw_string_literal_content",
            "escape_sequence",
            "rune_literal",
        ],
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => &[
            "comment",
            "html_comment",
            "hash_bang_line",
            "string_fragment",
            "escape_sequence",
            "jsx_text",
            "regex_pattern",
        ],
        Lang::Python => &["comment", "string_content", "escape_sequence"],
        Lang::Rust => &[
            "line_comment",
            "block_comment",
            "string_content",
            "escape_sequence",
            "char_literal",
            "lifetime",
        ],
        Lang::Java => &[
            "line_comment",
            "block_comment",
            "string_fragment",
            "multiline_string_fragment",
            "escape_sequence",
            "character_literal",
        ],
        Lang::C | Lang::Cpp => &[
            "comment",
            "string_content",
            "escape_sequence",
            "char_literal",
            "raw_string_content",
            "system_lib_string",
        ],
        Lang::CSharp => &[
            "comment",
            "string_literal_content",
            "string_content",
            "escape_sequence",
            "character_literal",
            "verbatim_string_literal",
            "raw_string_content",
        ],
        Lang::Ruby => &[
            "comment",
            "string_content",
            "heredoc_content",
            "escape_sequence",
            "character",
            "uninterpreted",
        ],
        Lang::Php => &[
            "comment",
            "string_content",
            "escape_sequence",
            "nowdoc_string",
            "text",
        ],
        Lang::Kotlin => &[
            "line_comment",
            "block_comment",
            "string_content",
            "escape_sequence",
            "character_literal",
        ],
        Lang::Swift => &[
            "comment",
            "multiline_comment",
            "line_str_text",
            "multi_line_str_text",
            "str_escaped_char",
            "raw_str_part",
            "raw_str_end_part",
            "regex_literal",
        ],
        Lang::Proto => &["comment", "string"],
        Lang::GraphQl => &["comment", "string_value"],
    }
}

/// Where the enclosing JavaScript strings seen so far end.
#[derive(Default)]
struct Quoted {
    plain: usize,
    template: usize,
}

/// The length of the first line of a literal that cannot span lines yet does:
/// its closing quote is missing, and the grammar took what follows for text.
fn unterminated_line(source: &Source, node: Node, inside: &Quoted) -> Option<usize> {
    let start = node.start_byte();
    let single_line = match (source.lang, node.kind()) {
        (Lang::Go, "interpreted_string_literal_content") => true,
        (Lang::Java, "string_fragment") => true,
        (Lang::CSharp, "string_literal_content") => true,
        (Lang::C | Lang::Cpp, "string_content") => true,
        (Lang::JavaScript | Lang::TypeScript | Lang::Tsx, "string_fragment") => {
            start < inside.plain || start >= inside.template
        }
        _ => false,
    };
    if !single_line {
        return None;
    }
    let text = source.of(node);
    let mut newlines = text.match_indices('\n').map(|(at, _)| at);
    newlines.find(|&at| !text[..at].ends_with('\\'))
}

/// Start and end byte offsets, in pairs and in order, of the comments and
/// literal text in the tree. The walk visits every node, so it also gathers the
/// outermost Rust paths outside `use` declarations into `paths`.
pub(super) fn non_code_spans<'t>(
    source: &Source,
    root: Node<'t>,
    paths: &mut Vec<Node<'t>>,
) -> Vec<u32> {
    let classes = node_classes(source.lang);
    let mut spans = Vec::new();
    // Where the last path or `use` declaration ends.
    let mut path_end = 0;
    // Kotlin splits "$name" into a "$" fragment followed by a fragment that
    // starts with the name.
    let mut dollar_end = None;
    let mut quoted = Quoted::default();
    traverse(root, |node| {
        // By number: reading the name of every node of a tree costs as much as
        // the rest of the walk.
        let class = classes
            .get(usize::from(node.kind_id()))
            .copied()
            .unwrap_or_default();
        match class {
            NodeClass::Code => return true,
            NodeClass::Path | NodeClass::Use => {
                if node.start_byte() >= path_end {
                    path_end = node.end_byte();
                    if class == NodeClass::Path {
                        paths.push(node);
                    }
                }
                return true;
            }
            NodeClass::String => {
                quoted.plain = node.end_byte();
                return true;
            }
            // Templates nest, so the outermost end still counts after an inner one.
            NodeClass::TemplateString => {
                quoted.template = quoted.template.max(node.end_byte());
                return true;
            }
            NodeClass::NonCode => {}
        }
        let (mut start, mut end) = (node.start_byte(), node.end_byte());
        if let Some(line) = unterminated_line(source, node, &quoted) {
            end = start + line;
        }
        if source.lang == Lang::Kotlin && node.kind() == "string_content" {
            let text = source.of(node);
            if dollar_end == Some(start) {
                let name = |c: char| c == '_' || c.is_alphanumeric();
                start += text.find(|c| !name(c)).unwrap_or(text.len());
            }
            dollar_end = (text == "$").then_some(end);
        }
        if start < end {
            spans.push(start as u32);
            spans.push(end as u32);
        }
        false
    });
    spans
}

/// What a kind of node means to `non_code_spans`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum NodeClass {
    #[default]
    Code,
    NonCode,
    /// A quoted string, which holds `NonCode` nodes.
    String,
    TemplateString,
    /// A Rust `a::b`.
    Path,
    /// A Rust `use`, whose paths are read as imports.
    Use,
}

/// The class of each node kind of a grammar, by kind number.
fn node_classes(lang: Lang) -> &'static [NodeClass] {
    static CLASSES: [OnceLock<Vec<NodeClass>>; Lang::COUNT] =
        [const { OnceLock::new() }; Lang::COUNT];
    CLASSES[lang as usize].get_or_init(|| {
        let grammar = lang.grammar();
        let kinds = non_code_kinds(lang);
        (0..grammar.node_kind_count())
            .map(|id| {
                let id = id as u16;
                let named = grammar.node_kind_is_named(id);
                match grammar.node_kind_for_id(id).unwrap_or_default() {
                    // Protobuf's "string" is the literal itself.
                    kind if named && kinds.contains(&kind) => NodeClass::NonCode,
                    "string" if named => NodeClass::String,
                    "template_string" => NodeClass::TemplateString,
                    "scoped_identifier" | "scoped_type_identifier" if lang == Lang::Rust => {
                        NodeClass::Path
                    }
                    "use_declaration" if lang == Lang::Rust => NodeClass::Use,
                    _ => NodeClass::Code,
                }
            })
            .collect()
    })
}

/// Merges further ranges into ordered `spans`; none overlaps them.
pub(super) fn add_spans(spans: &mut Vec<u32>, more: &[(usize, usize)]) {
    if more.is_empty() {
        return;
    }
    let mut pairs: Vec<(u32, u32)> = spans
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| (p[0], p[1]))
        .collect();
    pairs.extend(more.iter().map(|&(a, b)| (a as u32, b as u32)));
    pairs.sort_unstable();
    *spans = pairs.into_iter().flat_map(|(a, b)| [a, b]).collect();
}

/// Collects a `ParseResult` without duplicate imports or exports.
pub(super) struct Builder {
    pub result: ParseResult,
    imports: HashSet<String>,
    sub_imports: HashSet<String>,
    /// Imports and sub-imports that code needs when it runs.
    values: HashSet<String>,
    /// Those a type checker needs.
    types: HashSet<String>,
    star_exports: HashSet<String>,
    exports: HashSet<String>,
}

impl Builder {
    pub fn new(path: &str, language: &str) -> Self {
        Builder {
            result: ParseResult {
                file: path.to_string(),
                language: language.to_string(),
                ..ParseResult::default()
            },
            imports: HashSet::new(),
            sub_imports: HashSet::new(),
            values: HashSet::new(),
            types: HashSet::new(),
            star_exports: HashSet::new(),
            exports: HashSet::new(),
        }
    }

    /// An empty builder for the same file.
    pub fn empty(&self) -> Self {
        Builder::new(&self.result.file, &self.result.language)
    }

    pub fn add_import(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() {
            self.values.insert(name.to_string());
            self.list_import(name);
        }
    }

    /// An import that only a type checker follows.
    pub fn add_type_import(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() {
            self.note_type(name);
            self.list_import(name);
        }
    }

    fn list_import(&mut self, name: &str) {
        if self.imports.insert(name.to_string()) {
            self.result.imports.push(name.to_string());
        }
    }

    fn note_type(&mut self, name: &str) {
        if self.types.insert(name.to_string()) {
            self.result.type_imports.push(name.to_string());
        }
    }

    pub fn clear_imports(&mut self) {
        self.imports.clear();
        self.values.clear();
        self.types.clear();
        self.result.imports.clear();
        self.result.type_imports.clear();
    }

    pub fn add_sub_import(&mut self, name: &str) {
        if !name.is_empty() {
            self.values.insert(name.to_string());
            self.list_sub_import(name);
        }
    }

    pub fn add_type_sub_import(&mut self, name: &str) {
        if !name.is_empty() {
            self.note_type(name);
            self.list_sub_import(name);
        }
    }

    fn list_sub_import(&mut self, name: &str) {
        if self.sub_imports.insert(name.to_string()) {
            self.result.sub_imports.push(name.to_string());
        }
    }

    pub fn add_star_export(&mut self, module: &str) {
        if !module.is_empty() && self.star_exports.insert(module.to_string()) {
            self.result.star_exports.push(module.to_string());
        }
    }

    /// Takes over the imports of another reading of the same file.
    pub fn merge_imports(&mut self, other: &Builder) {
        let type_only = |name: &str| other.types.contains(name) && !other.values.contains(name);
        for name in &other.result.imports {
            if type_only(name) {
                self.add_type_import(name);
            } else {
                self.add_import(name);
            }
        }
        for name in &other.result.sub_imports {
            if type_only(name) {
                self.add_type_sub_import(name);
            } else {
                self.add_sub_import(name);
            }
        }
        for module in &other.result.star_exports {
            self.add_star_export(module);
        }
    }

    /// The result, once everything has been added.
    pub fn finish(mut self) -> ParseResult {
        let values = &self.values;
        self.result.type_imports.retain(|n| !values.contains(n));
        self.result
    }

    pub fn add_export(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() && self.exports.insert(name.to_string()) {
            self.result.exports.push(name.to_string());
        }
    }

    /// Lists an import even when repeated, as some languages did before.
    pub fn push_import(&mut self, name: &str) {
        self.imports.insert(name.to_string());
        self.result.imports.push(name.to_string());
    }

    /// Lists an export even when repeated, as some languages did before.
    pub fn push_export(&mut self, name: &str) {
        self.exports.insert(name.to_string());
        self.result.exports.push(name.to_string());
    }

    pub fn has_export(&self, name: &str) -> bool {
        self.exports.contains(name)
    }

    /// Records a symbol covering `node`. The line is that of its name, not of
    /// any decorator, so reference search can recognize the definition.
    pub fn add_symbol(&mut self, symbol: Symbol, node: Node, name: Option<Node>) {
        let line = start_line(name.unwrap_or(node));
        self.push(symbol, line, end_line(node));
    }

    /// Records a symbol at explicit lines. Unnamed symbols are ignored.
    pub fn push(&mut self, mut symbol: Symbol, line: usize, end_line: usize) {
        if symbol.name.is_empty() {
            return;
        }
        symbol.location = Location {
            file: self.result.file.clone(),
            line,
            end_line,
            ..Location::default()
        };
        self.result.symbols.push(symbol);
    }
}

/// A symbol without a location.
pub(super) fn symbol(
    name: &str,
    kind: &str,
    parent: Option<&str>,
    exported: bool,
    signature: String,
    doc: String,
) -> Symbol {
    Symbol {
        name: name.to_string(),
        kind: kind.to_string(),
        parent: bounded_name(parent.unwrap_or_default()).to_string(),
        exported,
        signature,
        doc,
        location: Location::default(),
    }
}
