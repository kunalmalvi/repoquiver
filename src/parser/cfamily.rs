//! C and C++.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use tree_sitter::Node;

use super::declaration::Declaration;
use super::sql::in_spans;
use super::tree::{
    child_of_kind, children, end_line, field, named, preorder, start_line, symbol, Builder, Source,
};

const COMMENTS: &[&str] = &["///", "//"];

/// Never function names; broken code can look like a definition of one.
const CONTROL_KEYWORDS: &[&str] = &[
    "if",
    "for",
    "while",
    "switch",
    "catch",
    "return",
    "sizeof",
    "typeof",
    "else",
    "do",
    "try",
    "throw",
    "new",
    "delete",
    "using",
    "synchronized",
];

/// An export macro or attribute between `class` and the name of a definition.
static TYPE_MACRO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^([ \t]*(?:template[ \t]*<.*>[ \t]*)?(?:class|struct)[ \t]+)",
        r"((?:[A-Z][A-Z0-9_]{2,}|__declspec\([^)\n]*\)|alignas\([^)\n]*\))[ \t]+)",
        r"([A-Za-z_]\w*[ \t]*(?:final[ \t]*)?(?:$|\{|:[^:]|:$))",
    ))
    .expect("valid pattern")
});

/// An attribute macro after a namespace name, as in the C++ standard library.
static NAMESPACE_MACRO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^([ \t]*(?:inline[ \t]+)?namespace[ \t]+\w+)",
        r"([ \t]+(?:_\w+|[A-Z][A-Z0-9_]{2,})(?:[ \t]*\([^()\n]*\))?)",
    ))
    .expect("valid pattern")
});

/// Lines only C++ would have.
static CPP_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^[ \t]*(?:namespace\b[ \t\w:]*(?:_\w+[ \t]*\([^()\n]*\))?[ \t]*\{?[ \t]*$",
        r"|enum[ \t]+class\b|template[ \t]*<|(?:public|private|protected):",
        r"|class[ \t]+\w+[ \t]*(?:final[ \t]*)?(?::|\{|;|$))",
    ))
    .expect("valid pattern")
});

/// `#include <path>` and `#include "path"`.
static INCLUDE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^#\s*include\s*[<"]([^>"]+)[>"]"#).expect("valid pattern"));

/// Every include outside comments, in source order. A line scan also finds
/// those the grammar cannot place, such as inside a struct or initializer.
pub(super) fn includes(source: &Source, spans: &[u32], out: &mut Builder) {
    let mut offset = 0;
    for line in &source.lines {
        let code = line.trim_start();
        let at = offset + (line.len() - code.len());
        offset += line.len() + 1;
        if code.starts_with('#') && !in_spans(spans, at) {
            if let Some(found) = INCLUDE.captures(code) {
                out.add_import(&found[1]);
            }
        }
    }
}

/// Whether a `.h` file is in fact C++.
pub(super) fn looks_like_cpp(text: &str) -> bool {
    CPP_LINE.is_match(text)
}

/// Annotation macros between a parameter list and its semicolon, such as
/// `__THROW` or `G_GNUC_CONST`.
static TRAILING_MACRO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\)([ \t]*(?:(?:__\w+|[A-Z][A-Z0-9_]{2,})",
        r"(?:[ \t]*\((?:[^()\n]|\((?:[^()\n]|\([^()\n]*\))*\))*\))?[ \t]*)+);",
    ))
    .expect("valid pattern")
});

/// Blanks macros the grammar mistakes for type names. Offsets are unchanged.
pub(super) fn mask_macros(text: &str) -> Cow<'_, str> {
    let masked = TYPE_MACRO.replace_all(text, |found: &Captures| {
        if found[3].starts_with("final") {
            return found[0].to_string();
        }
        format!("{}{}{}", &found[1], " ".repeat(found[2].len()), &found[3])
    });
    if !NAMESPACE_MACRO.is_match(&masked) {
        return masked;
    }
    NAMESPACE_MACRO
        .replace_all(&masked, |found: &Captures| {
            format!("{}{}", &found[1], " ".repeat(found[2].len()))
        })
        .into_owned()
        .into()
}

/// A second reading for files the grammar cannot follow: without preprocessor
/// directives, annotation macros, or Qt keywords, and with only the first
/// branch of conditionals whose branches open or close blocks. Offsets are
/// unchanged.
pub(super) fn flatten(text: &str) -> String {
    let text = TRAILING_MACRO.replace_all(text, |found: &Captures| {
        format!("){};", " ".repeat(found[1].len()))
    });
    let lines: Vec<&str> = text.split('\n').collect();
    let dropped = dropped_lines(&lines);
    let out: Vec<String> = lines
        .iter()
        .zip(dropped)
        .map(|(line, dropped)| {
            let trimmed = line.trim();
            let lone_macro = trimmed.len() > 3
                && trimmed.contains('_')
                && trimmed
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            let qt_section = trimmed.ends_with("slots:") || trimmed == "signals:";
            if dropped || lone_macro || qt_section {
                " ".repeat(line.len())
            } else {
                line.to_string()
            }
        })
        .collect();
    out.join("\n")
}

/// One branch of a preprocessor conditional.
struct Branch {
    first_line: usize,
    end_line: usize,
    /// Braces and parentheses opened minus closed.
    braces: i32,
    parens: i32,
    /// The first and last characters of its code.
    first: Option<char>,
    last: Option<char>,
}

impl Branch {
    fn at(line: usize) -> Self {
        Branch {
            first_line: line,
            end_line: line,
            braces: 0,
            parens: 0,
            first: None,
            last: None,
        }
    }

    fn add(&mut self, code: &str) {
        let count = |open: char| code.matches(open).count() as i32;
        self.braces += count('{') - count('}');
        self.parens += count('(') - count(')');
        self.first = self.first.or_else(|| code.chars().next());
        self.last = code.chars().next_back().or(self.last);
    }

    /// Whether the branch is only a piece of a declaration, so that keeping
    /// its alternatives as well cannot parse.
    fn is_fragment(&self) -> bool {
        self.braces != 0
            || self.parens != 0
            || matches!(self.first, Some('{' | ':' | ',' | ')' | '&' | '|'))
            || !matches!(self.last, None | Some(';' | '{' | '}' | ':' | ')' | '/'))
    }
}

/// Which lines the second reading leaves out.
fn dropped_lines(lines: &[&str]) -> Vec<bool> {
    let mut dropped = vec![false; lines.len()];
    let mut open: Vec<Vec<Branch>> = Vec::new();
    // In the continuation of a directive, and whether that one is dropped.
    let mut continued: Option<bool> = None;
    for (at, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let directive = trimmed
            .strip_prefix('#')
            .map(str::trim_start)
            .filter(|_| continued.is_none());
        if continued.is_some() || directive.is_some() {
            let drop = continued.unwrap_or_else(|| {
                directive
                    .is_some_and(|d| ["if", "el", "endif"].iter().any(|word| d.starts_with(word)))
            });
            dropped[at] |= drop;
            continued = trimmed.ends_with('\\').then_some(drop);
        }
        match directive {
            Some(d) if d.starts_with("if") => open.push(vec![Branch::at(at + 1)]),
            Some(d) if d.starts_with("el") => {
                if let Some(group) = open.last_mut() {
                    if let Some(previous) = group.last_mut() {
                        previous.end_line = at;
                    }
                    group.push(Branch::at(at + 1));
                }
            }
            Some(d) if d.starts_with("endif") => {
                let Some(mut group) = open.pop() else {
                    continue;
                };
                if let Some(last) = group.last_mut() {
                    last.end_line = at;
                }
                if group.iter().any(Branch::is_fragment) {
                    for other in &group[1..] {
                        dropped[other.first_line..other.end_line.max(other.first_line)].fill(true);
                    }
                }
                // What the kept branch leaves open belongs to the outer one.
                if let Some(outer) = open.last_mut().and_then(|g| g.last_mut()) {
                    outer.braces += group[0].braces;
                    outer.parens += group[0].parens;
                    outer.first = outer.first.or(group[0].first);
                    outer.last = group[0].last.or(outer.last);
                }
            }
            Some(_) => {}
            None if continued.is_none() && !trimmed.starts_with('#') => {
                if let Some(current) = open.last_mut().and_then(|g| g.last_mut()) {
                    let code = trimmed.split("//").next().unwrap_or(trimmed);
                    let code = code.split("/*").next().unwrap_or(code).trim_end();
                    if !code.is_empty() && !code.starts_with('*') {
                        current.add(code);
                    }
                }
            }
            None => {}
        }
    }
    dropped
}

#[derive(Clone, Copy, Default)]
struct Scope<'t> {
    /// Enclosing class or struct.
    class: &'t str,
    /// At file, namespace, or type level, where a bare `struct X;` declares X
    /// rather than using it.
    standalone: bool,
}

/// `header` files list their function declarations too: they are the interface.
pub(super) fn extract<'t>(source: &Source<'t>, root: Node<'t>, header: bool, out: &mut Builder) {
    let top = Scope {
        class: "",
        standalone: true,
    };
    let before = out.result.symbols.len();
    let mut typedefs = Vec::new();
    preorder(root, top, |node, scope, next| {
        let mut inner = Scope {
            standalone: false,
            ..scope
        };
        match node.kind() {
            // Read by `includes`.
            "preproc_include" => return,
            "preproc_def" | "preproc_function_def" => {
                macro_definition(source, node, header, out);
                return;
            }
            "friend_declaration" => return,
            "function_definition" => function(source, node, scope.class, out),
            "declaration" | "field_declaration" if header && scope.standalone => {
                function(source, node, scope.class, out);
                inner.standalone = field(node, "declarator").is_none();
            }
            "struct_specifier" | "class_specifier" | "enum_specifier" if node.is_named() => {
                let body = field(node, "body");
                let name_node = field(node, "name").and_then(type_name);
                if let Some(name_node) = name_node {
                    if body.is_some() || scope.standalone {
                        let name = source.of(name_node);
                        type_declaration(source, node, name_node, scope.class, body, out);
                        inner.class = name;
                    }
                }
                inner.standalone = true;
            }
            "type_definition" => {
                anonymous_typedef(source, node, scope.class, out);
                typedefs.push((node, scope.class));
                function_typedef(source, node, scope.class, out);
            }
            "translation_unit"
            | "declaration_list"
            | "field_declaration_list"
            | "preproc_ifdef"
            | "preproc_if"
            | "preproc_else"
            | "preproc_elif"
            | "linkage_specification"
            | "namespace_definition"
            | "template_declaration"
            | "ERROR" => inner.standalone = true,
            // `class Inner;` inside a class.
            "declaration" | "field_declaration" => {
                inner.standalone = field(node, "declarator").is_none();
            }
            _ => {}
        }
        next.extend(named(node).into_iter().map(|c| (c, inner)));
    });
    if typedefs.is_empty() {
        return;
    }
    // After the walk, so that a name follows the type it is another name for.
    for (node, class) in typedefs {
        typedef_names(source, node, class, out);
    }
    out.result.symbols[before..].sort_by_key(|s| s.location.line);
}

/// The identifier of a possibly qualified or specialized type name.
fn type_name(mut node: Node) -> Option<Node> {
    while matches!(node.kind(), "qualified_identifier" | "template_type") {
        node = field(node, "name")?;
    }
    Some(node)
}

fn type_declaration<'t>(
    source: &Source,
    node: Node<'t>,
    name_node: Node<'t>,
    parent: &str,
    body: Option<Node<'t>>,
    out: &mut Builder,
) {
    let kind = match node.kind() {
        "class_specifier" => "class",
        "enum_specifier" => "enum",
        _ => "struct",
    };
    let found = Declaration {
        node,
        name: source.of(name_node),
        name_node,
        kind,
        parent,
        exported: true,
        body,
        comments: COMMENTS,
    };
    found.emit(source, parent.is_empty(), out);
}

/// `typedef struct { … } Name;` is the usual way to name a C struct.
fn anonymous_typedef(source: &Source, node: Node, parent: &str, out: &mut Builder) {
    let Some(specifier) = field(node, "type") else {
        return;
    };
    let body = field(specifier, "body");
    if body.is_none() || field(specifier, "name").is_some() {
        return;
    }
    let kind = match specifier.kind() {
        "struct_specifier" => "struct",
        "enum_specifier" => "enum",
        _ => return,
    };
    let Some(name_node) = field(node, "declarator").filter(|d| d.kind() == "type_identifier")
    else {
        return;
    };
    let found = Declaration {
        node,
        name: source.of(name_node),
        name_node,
        kind,
        parent,
        exported: true,
        body,
        comments: COMMENTS,
    };
    found.emit(source, parent.is_empty(), out);
}

/// The other names a `typedef` declares, such as `node_t` in
/// `typedef struct node { … } node_t;` or `node_p` in `typedef node_t *node_p;`.
fn typedef_names(source: &Source, node: Node, parent: &str, out: &mut Builder) {
    let Some(specifier) = field(node, "type") else {
        return;
    };
    let tag = field(specifier, "name").map(|n| source.of(n));
    let body = field(specifier, "body");
    let kind = match specifier.kind() {
        "struct_specifier" if body.is_some() => "struct",
        "enum_specifier" if body.is_some() => "enum",
        _ => "type",
    };
    let mut cursor = node.walk();
    let declarators: Vec<Node> = node
        .children_by_field_name("declarator", &mut cursor)
        .collect();
    for (at, declarator) in declarators.into_iter().enumerate() {
        let mut name_node = declarator;
        while matches!(name_node.kind(), "pointer_declarator" | "array_declarator") {
            let Some(inner) = field(name_node, "declarator") else {
                break;
            };
            name_node = inner;
        }
        if name_node.kind() != "type_identifier" {
            continue;
        }
        let name = source.of(name_node);
        // Already listed, under its tag or by `anonymous_typedef`.
        let tagged = body.is_some() && tag == Some(name);
        let anonymous = at == 0
            && body.is_some()
            && tag.is_none()
            && declarator.kind() == "type_identifier"
            && matches!(kind, "struct" | "enum");
        if tagged || anonymous {
            continue;
        }
        let signature = match (body, specifier.child(0)) {
            (Some(_), Some(keyword)) => {
                let tag = tag.map(|t| format!(" {t}")).unwrap_or_default();
                format!("typedef {}{tag} {name}", source.of(keyword))
            }
            _ => {
                let mut text = source.snippet(node.start_byte(), node.end_byte());
                text.truncate(text.trim_end_matches(';').len());
                text
            }
        };
        if parent.is_empty() {
            out.add_export(name);
        }
        let doc = source.doc_comment(start_line(node) - 1, COMMENTS);
        let entry = symbol(name, kind, Some(parent), true, signature, doc);
        out.push(entry, start_line(name_node), end_line(node));
    }
}

/// `#define NAME value` and `#define NAME(args) body`. A macro without a value
/// is a flag or an include guard and is not listed.
fn macro_definition(source: &Source, node: Node, header: bool, out: &mut Builder) {
    let (Some(name_node), value) = (field(node, "name"), field(node, "value")) else {
        return;
    };
    let kind = if node.kind() == "preproc_function_def" {
        "macro"
    } else if value.is_some() {
        "constant"
    } else {
        return;
    };
    let name = source.of(name_node);
    let text = source.of(node);
    let first_line = text.find('\n').unwrap_or(text.len());
    let mut signature = source.snippet(node.start_byte(), node.start_byte() + first_line);
    signature.truncate(signature.trim_end_matches(['\\', ' ']).len());
    // A header's macros are part of its interface.
    if header {
        out.add_export(name);
    }
    let doc = source.doc_comment(start_line(node) - 1, COMMENTS);
    let entry = symbol(name, kind, None, header, signature, doc);
    out.push(entry, start_line(node), end_line(node));
}

/// `typedef int handler_t(int);` declares a function type under that name.
/// Pointer typedefs, `(*name)`, are left alone.
fn function_typedef(source: &Source, node: Node, class: &str, out: &mut Builder) {
    let mut declarator = field(node, "declarator");
    while let Some(wrapper) = declarator.filter(|d| d.kind() == "pointer_declarator") {
        declarator = field(wrapper, "declarator");
    }
    let Some(name_node) = declarator
        .filter(|d| d.kind() == "function_declarator")
        .and_then(|d| field(d, "declarator"))
        .filter(|d| d.kind() == "type_identifier")
    else {
        return;
    };
    let found = Declaration {
        node,
        name: source.of(name_node),
        name_node,
        kind: if class.is_empty() {
            "function"
        } else {
            "method"
        },
        parent: class,
        exported: true,
        body: None,
        comments: COMMENTS,
    };
    found.emit(source, class.is_empty(), out);
}

/// What a function declarator names.
struct Named<'t> {
    node: Node<'t>,
    name: String,
    /// The last qualifier of `A::B::name`, here `B`.
    qualifier: Option<Node<'t>>,
    /// Declared through parentheses, as in `int (*name)(int)`.
    pointer: bool,
}

/// The `name` in `MACRO(name) (params) { … }`, as curses headers write it.
fn macro_argument<'t>(source: &Source, invocation: Node<'t>) -> Option<Named<'t>> {
    let parameters = named(field(invocation, "parameters")?);
    let [only] = parameters[..] else { return None };
    let name_node = field(only, "type").filter(|_| named(only).len() == 1)?;
    (name_node.kind() == "type_identifier").then(|| Named {
        node: name_node,
        name: source.of(name_node).to_string(),
        qualifier: None,
        pointer: false,
    })
}

/// Walks through pointer, reference, and parenthesized declarators. Function
/// pointer variables are not functions.
fn function_name<'t>(source: &Source, mut node: Node<'t>, definition: bool) -> Option<Named<'t>> {
    let mut function = false;
    // Parentheses directly inside the parameter list's declarator.
    let mut pointer = false;
    let mut qualifier = None;
    loop {
        match node.kind() {
            "function_declarator" => {
                function = true;
                node = field(node, "declarator")?;
                // Only a macro that builds the name can look like a function
                // returning a function.
                if node.kind() == "function_declarator" {
                    return macro_argument(source, node).filter(|_| definition);
                }
                pointer = node.kind() == "parenthesized_declarator";
                continue;
            }
            "pointer_declarator"
            | "reference_declarator"
            | "parenthesized_declarator"
            | "attributed_declarator" => {
                node = field(node, "declarator")
                    .or_else(|| named(node).into_iter().rev().find(|c| !c.is_extra()))?;
            }
            "qualified_identifier" => {
                qualifier = field(node, "scope").and_then(type_name).or(qualifier);
                node = field(node, "name")?;
            }
            "template_function" | "template_method" => node = field(node, "name")?,
            "identifier" | "field_identifier" | "destructor_name" | "operator_name" if function => {
                let name = source.of(node).to_string();
                return Some(Named {
                    node,
                    name,
                    qualifier,
                    pointer,
                });
            }
            "operator_cast" => {
                let target = source.text_of(field(node, "type"));
                let name = format!("operator {target}");
                return Some(Named {
                    node,
                    name,
                    qualifier,
                    pointer: false,
                });
            }
            _ => return None,
        }
    }
}

fn function(source: &Source, node: Node, class: &str, out: &mut Builder) {
    // Deleted and defaulted functions have no body to navigate to.
    if child_of_kind(node, "delete_method_clause").is_some()
        || child_of_kind(node, "default_method_clause").is_some()
    {
        return;
    }
    let definition = node.kind() == "function_definition";
    let declarator = field(node, "declarator");
    let Some(found) = declarator.and_then(|d| function_name(source, d, definition)) else {
        return;
    };
    if found.pointer && !definition {
        return;
    }
    let name = found.name.as_str();
    let qualifier = found.qualifier.map(|q| source.of(q));
    let parent = qualifier.unwrap_or(class);
    // Only constructors, destructors, and conversions lack a return type;
    // anything else without one is a macro invocation followed by a block.
    let special = matches!(found.node.kind(), "destructor_name" | "operator_cast")
        || (!parent.is_empty() && parent == name);
    if (field(node, "type").is_none() && !special) || CONTROL_KEYWORDS.contains(&name) {
        return;
    }
    let is_static = children(node)
        .into_iter()
        .any(|c| c.kind() == "storage_class_specifier" && source.of(c) == "static");
    let declaration = Declaration {
        node,
        name,
        name_node: found.node,
        kind: if parent.is_empty() {
            "function"
        } else {
            "method"
        },
        parent,
        exported: !is_static,
        body: field(node, "body").or_else(|| child_of_kind(node, "try_statement")),
        comments: COMMENTS,
    };
    declaration.emit(source, !is_static && parent.is_empty(), out);
}
