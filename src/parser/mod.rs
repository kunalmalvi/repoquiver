//! Extracts imports, exports, and symbols from source files with tree-sitter.
//!
//! Go, JavaScript, TypeScript, Python, and Rust reproduce the extraction of the
//! previous release. The other languages keep its symbol kinds, naming, import
//! strings, and export rules. SQL is scanned line by line.

mod cfamily;
mod cmacros;
mod component;
mod csharp;
mod declaration;
mod ecmascript;
mod facts;
mod golang;
mod jvm;
mod nesting;
mod php;
mod python;
mod recover;
mod ruby;
mod rust;
mod rust_lines;
mod schema;
mod sql;
mod swift;
mod testpath;
#[cfg(test)]
mod tests;
mod text;
mod tree;

use std::borrow::Cow;
use std::cell::Cell;
use std::time::{Duration, Instant};

use tree_sitter::{Language, Node};

use crate::model::ParseResult;
use crate::util::ext;
use tree::{Builder, Source};

pub use component::is_component;
pub(crate) use nesting::deep_nesting;
pub use testpath::is_test_path;

/// How long the grammar may take on one file.
const PARSE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long recovery from syntax errors may take on top of that.
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(1);

thread_local! {
    static TIME_LIMIT: Cell<Option<Duration>> = const { Cell::new(None) };
}

/// Runs `parse` with `limit`, when there is one, as the time the grammar may
/// take on a file.
pub(crate) fn within<T>(limit: Option<Duration>, parse: impl FnOnce() -> T) -> T {
    let before = TIME_LIMIT.replace(limit);
    let result = parse();
    TIME_LIMIT.set(before);
    result
}

fn parse_timeout() -> Duration {
    TIME_LIMIT.get().unwrap_or(PARSE_TIMEOUT)
}

fn recovery_timeout() -> Duration {
    TIME_LIMIT.get().map_or(RECOVERY_TIMEOUT, |limit| limit / 2)
}

const PARSE_ERROR: &str = "syntax error: structure may be incomplete";

/// How deep unfinished constructs may pile up before the grammar is not asked.
/// Some grammars then need memory quadratic in the depth, gigabytes for a few
/// tens of kilobytes, and cannot be interrupted meanwhile. Real sources stay
/// well below this.
const MAX_NESTING: usize = 1000;

/// Whether brackets, or generic `<` within one statement, nest deeper than
/// `MAX_NESTING`.
fn nests_too_deep(text: &str, lang: Lang) -> bool {
    let track_angles = matches!(
        lang,
        Lang::Rust
            | Lang::TypeScript
            | Lang::Tsx
            | Lang::Java
            | Lang::Kotlin
            | Lang::Cpp
            | Lang::CSharp
            | Lang::Swift
    );
    let bytes = text.as_bytes();
    let (mut brackets, mut angles) = (0usize, 0usize);
    for (i, &byte) in bytes.iter().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => brackets += 1,
            b')' | b']' | b'}' => brackets = brackets.saturating_sub(1),
            b'<' if track_angles => {
                // Ignore shift/comparison/arrow operators (`<<`, `<=`, `<-`).
                let prev = i.checked_sub(1).and_then(|p| bytes.get(p).copied());
                let next = bytes.get(i + 1).copied();
                if prev != Some(b'<') && !matches!(next, Some(b'<' | b'=' | b'-')) {
                    angles += 1;
                }
            }
            b'>' if track_angles => angles = angles.saturating_sub(1),
            _ => {}
        }
        if matches!(byte, b';' | b'{' | b'}') {
            angles = 0;
        }
        if brackets + angles > MAX_NESTING {
            return true;
        }
    }
    false
}

/// The languages read through a grammar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    Go,
    JavaScript,
    TypeScript,
    Tsx,
    Python,
    Rust,
    Java,
    C,
    Cpp,
    CSharp,
    Ruby,
    Php,
    Kotlin,
    Swift,
    Proto,
    GraphQl,
}

impl Lang {
    const COUNT: usize = Lang::GraphQl as usize + 1;

    fn for_path(path: &str) -> Option<Lang> {
        Some(match detect_language(path) {
            "go" => Lang::Go,
            "js" => Lang::JavaScript,
            "ts" if ext(path).eq_ignore_ascii_case(".tsx") => Lang::Tsx,
            "ts" => Lang::TypeScript,
            "py" => Lang::Python,
            "rs" => Lang::Rust,
            "java" => Lang::Java,
            "c" => Lang::C,
            "cpp" => Lang::Cpp,
            "cs" => Lang::CSharp,
            "rb" => Lang::Ruby,
            "php" => Lang::Php,
            "kt" => Lang::Kotlin,
            "swift" => Lang::Swift,
            "proto" => Lang::Proto,
            "graphql" => Lang::GraphQl,
            _ => return None,
        })
    }

    fn grammar(self) -> Language {
        match self {
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::Java => tree_sitter_java::LANGUAGE.into(),
            Lang::C => tree_sitter_c::LANGUAGE.into(),
            Lang::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Lang::Ruby => tree_sitter_ruby::LANGUAGE.into(),
            Lang::Php => tree_sitter_php::LANGUAGE_PHP.into(),
            Lang::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
            Lang::Swift => tree_sitter_swift::LANGUAGE.into(),
            Lang::Proto => tree_sitter_proto::LANGUAGE.into(),
            Lang::GraphQl => tree_sitter_graphql::LANGUAGE.into(),
        }
    }
}

/// The parser key for a path by extension, or "" when unsupported.
pub fn detect_language(path: &str) -> &'static str {
    match ext(path).to_lowercase().as_str() {
        ".go" => "go",
        // A component's `lang="ts"` is only known once it is read.
        ".js" | ".jsx" | ".mjs" | ".cjs" | ".vue" | ".svelte" => "js",
        ".ts" | ".tsx" | ".mts" | ".cts" => "ts",
        ".py" | ".pyi" => "py",
        ".rs" => "rs",
        ".java" => "java",
        ".c" | ".h" => "c",
        ".cc" | ".cpp" | ".cxx" | ".hpp" | ".hh" => "cpp",
        ".cs" => "cs",
        ".rb" => "rb",
        ".php" => "php",
        ".kt" | ".kts" => "kt",
        ".swift" => "swift",
        ".proto" => "proto",
        ".graphql" | ".gql" => "graphql",
        ".sql" => "sql",
        _ => "",
    }
}

/// The `language` of a result, which for some differs from the parser key.
fn language_name(path: &str) -> &'static str {
    match detect_language(path) {
        // Only the lower-case extensions mean TypeScript here, as before.
        "js" | "ts" => match ext(path) {
            ".ts" | ".tsx" | ".mts" | ".cts" => "ts",
            _ => "js",
        },
        "py" => "python",
        "rs" => "rust",
        key => key,
    }
}

/// Parses a file. `None` when the language is unsupported.
///
/// Positions refer to the content after invalid UTF-8 is replaced and CRLF line
/// endings are normalized.
pub fn parse_source(path: &str, content: &[u8]) -> Option<ParseResult> {
    if detect_language(path).is_empty() {
        return None;
    }
    let utf8 = String::from_utf8_lossy(content);
    let text: Cow<'_, str> = if utf8.contains("\r\n") {
        Cow::Owned(utf8.replace("\r\n", "\n"))
    } else {
        utf8
    };
    if is_component(path) {
        return Some(component::parse(path, &text));
    }
    Some(match Lang::for_path(path) {
        Some(lang) => parse_with_grammar(lang, path, &text),
        None => sql::parse(path, &text),
    })
}

fn parse_with_grammar(mut lang: Lang, path: &str, text: &str) -> ParseResult {
    // Many C++ headers are named `.h`; their language stays "c".
    if lang == Lang::C && ext(path).eq_ignore_ascii_case(".h") && cfamily::looks_like_cpp(text) {
        lang = Lang::Cpp;
    }
    let source = Source::new(lang, text);
    // Literals the grammar does not get to see.
    let mut hidden = Vec::new();
    let buffer = match lang {
        Lang::C | Lang::Cpp => {
            let named = cfamily::mask_macros(text);
            let masked = cmacros::mask(&named);
            hidden = masked.literals;
            Cow::Owned(masked.text.into_owned())
        }
        Lang::Ruby => {
            let (masked, comments) = ruby::mask(text);
            hidden = comments;
            masked
        }
        Lang::Swift => swift::mask_selectors(text),
        Lang::Python => {
            let (masked, comments) = python::mask_comment_runs(text);
            hidden = comments;
            masked
        }
        _ => Cow::Borrowed(text),
    };
    let mut out = Builder::new(path, language_name(path));
    let piles_up =
        matches!(lang, Lang::C | Lang::Cpp | Lang::Java) && cmacros::pile_up(&buffer) > MAX_NESTING;
    if piles_up || nests_too_deep(&buffer, lang) {
        out.result.parse_error = PARSE_ERROR.to_string();
        return out.finish();
    }
    let deadline = Instant::now() + parse_timeout();
    let Some(tree) = tree::parse(lang, &buffer, &[], deadline) else {
        // Possibly only a busy machine: keep what short parses find.
        out.result.degraded = true;
        let deadline = Instant::now() + recovery_timeout();
        recover::recover(&source, &buffer, None, &[], &[], &mut out, deadline);
        finish(&source, &mut out);
        if matches!(lang, Lang::C | Lang::Cpp) {
            out.clear_imports();
            cfamily::includes(&source, &[], &mut out);
        }
        return out.finish();
    };
    let root = tree.root_node();
    if lang == Lang::Go && !golang::has_package(root) {
        out.result.parse_error = PARSE_ERROR.to_string();
    } else {
        extract(&source, root, &mut out);
    }
    let mut paths = Vec::new();
    let mut spans = tree::non_code_spans(&source, root, &mut paths);
    rust::qualified_paths(&source, &paths, &mut out);
    tree::add_spans(&mut spans, &hidden);
    if root.has_error() {
        out.result.parse_error = PARSE_ERROR.to_string();
        if lang != Lang::Go || golang::has_package(root) {
            let deadline = Instant::now() + recovery_timeout();
            if matches!(lang, Lang::C | Lang::Cpp) {
                reread_c(&source, &buffer, root, deadline, &mut out);
            }
            recover::recover(
                &source,
                &buffer,
                Some(&tree),
                &[],
                &spans,
                &mut out,
                deadline,
            );
            if lang == Lang::Rust {
                rust_lines::add_to_broken(text, &mut out);
            }
        }
    }
    finish(&source, &mut out);
    if matches!(lang, Lang::C | Lang::Cpp) {
        // Recovery may have added some out of order.
        out.clear_imports();
        cfamily::includes(&source, &spans, &mut out);
    }
    out.result.lexed = true;
    out.result.non_code = spans;
    out.result.facts = facts::extract(&source, root);
    out.finish()
}

/// The symbols of one parsed tree.
fn extract<'t>(source: &Source<'t>, root: Node<'t>, out: &mut Builder) {
    match source.lang {
        Lang::Go => golang::extract(source, root, out),
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => ecmascript::extract(source, root, out),
        Lang::Python => python::extract(source, root, out),
        Lang::Rust => rust::extract(source, root, out),
        Lang::Java => jvm::extract_java(source, root, out),
        Lang::Kotlin => jvm::extract_kotlin(source, root, out),
        Lang::C | Lang::Cpp => {
            let file = &out.result.file;
            let header = [".h", ".hh", ".hpp"]
                .iter()
                .any(|e| ext(file).eq_ignore_ascii_case(e));
            cfamily::extract(source, root, header, out);
        }
        Lang::CSharp => csharp::extract(source, root, out),
        Lang::Ruby => ruby::extract(source, root, out),
        Lang::Php => php::extract(source, root, out),
        Lang::Swift => swift::extract(source, root, out),
        Lang::Proto => schema::extract_proto(source, root, out),
        Lang::GraphQl => schema::extract_graphql(source, root, out),
    }
}

/// Rules that need every symbol of the file.
fn finish(source: &Source, out: &mut Builder) {
    if matches!(source.lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx) {
        ecmascript::finish(source, out);
    }
}

/// Reads a C or C++ file with errors again without preprocessor branches and
/// annotation macros. The cleaner reading decides how a symbol is described;
/// the other only adds what it alone found.
fn reread_c(source: &Source, buffer: &str, first: Node, deadline: Instant, out: &mut Builder) {
    let flat = cfamily::flatten(buffer);
    let Some(tree) = tree::parse(source.lang, &flat, &[], deadline) else {
        return;
    };
    let mut found = out.empty();
    extract(source, tree.root_node(), &mut found);
    if error_count(tree.root_node()) < error_count(first) {
        found.result.parse_error = PARSE_ERROR.to_string();
        std::mem::swap(out, &mut found);
    }
    recover::merge(found, Vec::new(), out);
}

fn error_count(root: Node) -> usize {
    let mut count = 0;
    tree::traverse(root, |node| {
        count += usize::from(node.is_error() || node.is_missing());
        node.has_error()
    });
    count
}

/// Replaces the spans (start/end pairs) with spaces, keeping line and column
/// positions. `content` must be the CRLF-normalized source.
pub fn blank_spans(content: &str, spans: &[u32]) -> String {
    let mut out = content.as_bytes().to_vec();
    for pair in spans.as_chunks::<2>().0 {
        let end = (pair[1] as usize).min(out.len());
        for byte in out.iter_mut().take(end).skip(pair[0] as usize) {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}
