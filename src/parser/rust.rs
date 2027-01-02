//! Rust.

use std::sync::LazyLock;
use std::time::Instant;

use regex::Regex;
use tree_sitter::{Node, Point, Range};

use super::rust_lines;
use super::tree::{
    bounded_name, child_of_kind, field, named, parse, preorder, start_line, symbol, Builder,
    Source, MAX_NAME_BYTES,
};
use super::Lang;

/// How far nested item-wrapping macros are followed.
const MAX_MACRO_DEPTH: usize = 4;
/// How deeply nested `use` groups are expanded.
const MAX_USE_DEPTH: usize = 32;

/// Macro bodies that may declare something.
static ITEM_KEYWORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)(?:fn|struct|enum|trait|impl|mod|use|const|static|type|union)[\t\n\f\r ]")
        .expect("valid pattern")
});

#[derive(Clone, Copy, Default)]
struct Scope<'t> {
    /// Impl target or trait whose body is being walked.
    parent: &'t str,
    /// Enclosing inline modules.
    modules: usize,
    /// Inside a function body.
    local: bool,
    /// Enclosing item-wrapping macros.
    macros: usize,
    /// Inside a `pub trait` or `impl Trait for Type`, where items cannot carry `pub`.
    trait_public: bool,
}

pub(super) fn extract<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    walk(source, root, Scope::default(), out);
}

/// Paths written in full, as in `crate::flags::parse()` or `globset::Glob`,
/// which use a module without a `use` statement.
pub(super) fn qualified_paths(source: &Source, paths: &[Node], out: &mut Builder) {
    for &node in paths {
        let path = source.of(node);
        if path.len() > MAX_NAME_BYTES || !names_a_module(path) {
            continue;
        }
        // Finding a parent walks down from the root, so only for the paths that
        // need to know how deep in `mod` blocks they are.
        let mut nesting = 0;
        let mut at = path.starts_with("super::").then_some(node);
        while let Some(current) = at {
            nesting += usize::from(current.kind() == "mod_item");
            at = current.parent();
        }
        out.add_sub_import(&outside_inline_mods(path, nesting));
    }
}

/// Whether a path starts where a module of the project may: not in the standard
/// library, and not at a type such as `Vec::new`.
fn names_a_module(path: &str) -> bool {
    const STANDARD: [&str; 24] = [
        "std",
        "core",
        "alloc",
        "io",
        "fmt",
        "mem",
        "ptr",
        "env",
        "fs",
        "path",
        "str",
        "cmp",
        "iter",
        "thread",
        "sync",
        "process",
        "time",
        "collections",
        "convert",
        "ops",
        "slice",
        "Self",
        "cell",
        "ffi",
    ];
    let first = path.split("::").next().unwrap_or_default();
    path.contains("::")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')
        && !STANDARD.contains(&first)
        && first.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
}

/// Recursion only happens through macro bodies, at most `MAX_MACRO_DEPTH` deep.
fn walk<'t>(source: &Source<'t>, root: Node<'t>, scope: Scope<'t>, out: &mut Builder) {
    preorder(root, scope, |node, scope, next| {
        let mut inner = None;
        let mut body = None;
        match node.kind() {
            "use_declaration" => {
                let reexport = is_public(node) && scope.modules == 0 && !scope.local;
                let text = use_text(source, field(node, "argument"));
                for (path, exported) in expand_use_entries(&text) {
                    let resolved = outside_inline_mods(&path, scope.modules);
                    out.add_import(&resolved);
                    if reexport {
                        if resolved.ends_with("::*") || resolved == "*" {
                            out.add_star_export(&resolved);
                        } else if let Some(name) = exported.filter(|n| n != "_" && n != "*") {
                            out.add_export(&name);
                        }
                    }
                }
            }
            "mod_item" => {
                let name = source.text_of(field(node, "name"));
                if is_public(node) {
                    out.add_export(name);
                }
                // Only `mod x;` names another file; `mod x {}` is inline.
                match field(node, "body") {
                    None => out.add_import(&format!("mod:{name}")),
                    found => {
                        body = found;
                        inner = Some(Scope {
                            parent: "",
                            modules: scope.modules + 1,
                            trait_public: false,
                            ..scope
                        });
                    }
                }
            }
            "impl_item" => {
                let parent = base_type(source, field(node, "type"));
                let trait_impl = field(node, "trait").is_some();
                body = field(node, "body");
                inner = Some(Scope {
                    parent,
                    trait_public: trait_impl,
                    ..scope
                });
            }
            "trait_item" => {
                let parent = declare(source, node, "trait", Scope::default(), true, out);
                body = field(node, "body");
                inner = Some(Scope {
                    parent,
                    trait_public: is_public(node),
                    ..scope
                });
            }
            "struct_item" | "union_item" => {
                declare(source, node, "struct", Scope::default(), true, out);
            }
            "enum_item" => {
                declare(source, node, "enum", Scope::default(), true, out);
            }
            "type_item" | "associated_type" => {
                declare(source, node, "type", scope, true, out);
            }
            "const_item" | "static_item" => {
                declare(source, node, "constant", scope, false, out);
            }
            "macro_definition" => {
                declare(source, node, "macro", Scope::default(), false, out);
            }
            "function_item" | "function_signature_item" => {
                let kind = if scope.parent.is_empty() {
                    "function"
                } else {
                    "method"
                };
                declare(source, node, kind, scope, true, out);
                body = field(node, "body");
                inner = Some(Scope {
                    parent: "",
                    local: true,
                    trait_public: false,
                    ..scope
                });
            }
            "macro_invocation" => macro_items(source, node, scope, out),
            _ => next.extend(named(node).into_iter().map(|c| (c, scope))),
        }
        if let (Some(body), Some(inner)) = (body, inner) {
            next.extend(named(body).into_iter().map(|c| (c, inner)));
        }
    });
}

fn is_public(node: Node) -> bool {
    child_of_kind(node, "visibility_modifier").is_some()
}

/// Whether `#[macro_export]` appears among the attributes preceding `node`.
fn has_macro_export(source: &Source, node: Node) -> bool {
    let mut prev = node.prev_named_sibling();
    while let Some(attr) = prev {
        match attr.kind() {
            "attribute_item" => {
                let compact: String = source
                    .of(attr)
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                if compact == "#[macro_export]" || compact.ends_with("::macro_export]") {
                    return true;
                }
            }
            "line_comment" | "block_comment" => {}
            _ => break,
        }
        prev = attr.prev_named_sibling();
    }
    false
}

/// Records an item and returns its name. Items without a parent that are `pub`
/// are also exports.
fn declare<'t>(
    source: &Source<'t>,
    node: Node,
    kind: &str,
    scope: Scope,
    use_body: bool,
    out: &mut Builder,
) -> &'t str {
    let name_node = field(node, "name");
    let name = source.text_of(name_node);
    let body = if use_body { field(node, "body") } else { None };
    let mut end = body
        .map(|b| b.start_byte())
        .filter(|&start| start > node.start_byte())
        .unwrap_or(node.end_byte());
    // A broken item may not have been given its body.
    if use_body && node.has_error() {
        if let Some(brace) = source.slice(node.start_byte(), end).find('{') {
            end = node.start_byte() + brace;
        }
    }
    let header = source.snippet(node.start_byte(), end);
    let signature = header.strip_suffix(';').unwrap_or(&header).to_string();
    let exported = is_public(node)
        || scope.trait_public
        || (kind == "macro" && has_macro_export(source, node));
    let doc = source.doc_comment(start_line(node) - 1, &["///", "//"]);
    let entry = symbol(name, kind, Some(scope.parent), exported, signature, doc);
    out.add_symbol(entry, node, name_node);
    if exported && scope.parent.is_empty() {
        out.add_export(name);
    }
    name
}

/// Reads declarations wrapped in an item-level macro, such as
/// `cfg_rt! { pub fn spawn() {} }`.
fn macro_items<'t>(source: &Source<'t>, node: Node, scope: Scope<'t>, out: &mut Builder) {
    let Some(body) = child_of_kind(node, "token_tree") else {
        return;
    };
    if scope.local || scope.macros >= MAX_MACRO_DEPTH {
        return;
    }
    let text = source.of(body);
    if text.len() < 2
        || !text.starts_with('{')
        || !text.ends_with('}')
        || !ITEM_KEYWORD.is_match(text)
    {
        return;
    }
    // Parse the inside of the braces in place, so positions stay those of the
    // file.
    let (start, end) = (body.start_position(), body.end_position());
    let inside = Range {
        start_byte: body.start_byte() + 1,
        end_byte: body.end_byte() - 1,
        start_point: Point {
            row: start.row,
            column: start.column + 1,
        },
        end_point: Point {
            row: end.row,
            column: end.column.saturating_sub(1),
        },
    };
    let deadline = Instant::now() + super::recovery_timeout();
    let Some(tree) = parse(Lang::Rust, source.text, &[inside], deadline) else {
        return;
    };
    let mut found = out.empty();
    if tree.root_node().has_error() {
        // Not plain Rust, as in cfg_if! or bitflags!: read it line by line.
        rust_lines::parse(&text[1..text.len() - 1], &mut found);
        for s in &mut found.result.symbols {
            s.location.line += start.row;
            s.location.end_line += start.row;
            if s.parent.is_empty() {
                s.parent = bounded_name(scope.parent).to_string();
            }
        }
    } else {
        let inner = Scope {
            macros: scope.macros + 1,
            ..scope
        };
        walk(source, tree.root_node(), inner, &mut found);
    }
    let result = found.result;
    // `ref` is lazy_static!'s `static ref NAME`.
    out.result
        .symbols
        .extend(result.symbols.into_iter().filter(|s| s.name != "ref"));
    for name in &result.imports {
        out.add_import(name);
    }
    for name in &result.exports {
        out.add_export(name);
    }
}

/// The argument of a use declaration without comments.
fn use_text(source: &Source, node: Option<Node>) -> String {
    source
        .text_of(node)
        .split('\n')
        .map(|line| line.split("//").next().unwrap_or(line))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Reduces `&'a mut a::B<T>` to `B`.
fn base_type<'a>(source: &Source<'a>, mut node: Option<Node>) -> &'a str {
    while let Some(current) = node {
        node = match current.kind() {
            "generic_type" | "reference_type" => field(current, "type"),
            "scoped_type_identifier" => return source.text_of(field(current, "name")),
            "dynamic_type" => field(current, "trait"),
            _ => return source.of(current),
        };
    }
    ""
}

/// Rewrites leading `super::` segments that only climb out of inline modules
/// (as in `mod tests { use super::*; }`) to `self::`.
pub(super) fn outside_inline_mods(imported: &str, nesting: usize) -> String {
    let mut rest = imported;
    let mut climbed = 0;
    while climbed < nesting {
        let Some(shorter) = rest.strip_prefix("super::") else {
            break;
        };
        rest = shorter;
        climbed += 1;
    }
    if climbed > 0 && !rest.starts_with("super::") {
        return format!("self::{rest}");
    }
    rest.to_string()
}

/// Turns `crate::a::{b, c::{d, e}}` into one path per leaf.
pub(super) fn expand_use(expression: &str) -> Vec<String> {
    expand_use_entries(expression)
        .into_iter()
        .map(|(path, _)| path)
        .collect()
}

/// Turns `crate::a::{self, b::c, d as e}` into `(import_path, exported_name)` pairs.
fn expand_use_entries(expression: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    expand_into(expression, 0, &mut out);
    out
}

fn expand_into(expression: &str, depth: usize, out: &mut Vec<(String, Option<String>)>) {
    let expression = expression.trim();
    let braces = expression
        .find('{')
        .zip(expression.rfind('}'))
        .filter(|(o, e)| e > o);
    let Some((open, close)) = braces.filter(|_| depth < MAX_USE_DEPTH) else {
        let (path, alias) = match expression.split_once(" as ") {
            Some((p, a)) => (p.trim(), Some(a.trim())),
            None => (expression, None),
        };
        let exported = alias
            .or_else(|| path.rsplit("::").next())
            .filter(|n| !n.is_empty())
            .map(str::to_string);
        out.push((path.to_string(), exported));
        return;
    };
    let prefix = expression[..open].trim();
    if prefix.len() > MAX_NAME_BYTES {
        return; // no such path, and every name in the group would copy it
    }
    let inner = &expression[open + 1..close];
    let mut nesting = 0i32;
    let mut start = 0;
    let ends = inner.bytes().enumerate().filter_map(|(at, byte)| {
        match byte {
            b'{' => nesting += 1,
            b'}' => nesting -= 1,
            b',' if nesting == 0 => return Some(at),
            _ => {}
        }
        None
    });
    for end in ends.chain([inner.len()]) {
        let part = inner[start..end].trim();
        start = end + 1;
        if part.is_empty() {
            continue; // trailing comma
        }
        if part == "self" {
            let module = prefix.strip_suffix("::").unwrap_or(prefix);
            if !module.is_empty() {
                let exported = module
                    .rsplit("::")
                    .next()
                    .filter(|n| !n.is_empty())
                    .map(str::to_string);
                out.push((module.to_string(), exported));
            }
        } else if let Some(alias) = part.strip_prefix("self as ") {
            let module = prefix.strip_suffix("::").unwrap_or(prefix);
            if !module.is_empty() {
                let alias = alias.trim();
                let exported = (!alias.is_empty()).then(|| alias.to_string());
                out.push((module.to_string(), exported));
            }
        } else {
            expand_into(&format!("{prefix}{part}"), depth + 1, out);
        }
    }
}
