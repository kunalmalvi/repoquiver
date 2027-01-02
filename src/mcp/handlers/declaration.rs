//! What a declaration promises to those who use it, to tell a changed one from
//! an edit that concerns no one else.

use crate::model::Symbol;

/// The part of `symbol`'s signature that its users depend on, with the layout
/// taken out: not the value of a constant or variable, nor a body written on
/// the line of its function. `language` is that of the parser.
pub(super) fn declaration(symbol: &Symbol, language: &str) -> String {
    let signature = symbol.signature.as_str();
    if let Some(definition) = signature.strip_prefix("#define ") {
        return format!("#define {}", macro_head(definition.trim_start()));
    }
    // CommonJS `exports.foo = function(a)` / `exports.foo = (a) =>` carry
    // `kind == "export"`, whose RHS is a callable signature rather than a value.
    let callable_export = symbol.kind == "export" && is_callable_assignment(signature);
    let value = matches!(symbol.kind.as_str(), "constant" | "variable")
        || (symbol.kind == "export" && !callable_export);
    let track_angles = matches!(
        language,
        "ts" | "rs" | "cpp" | "java" | "cs" | "kt" | "swift"
    );
    let mut depth = 0usize;
    let mut angles = 0usize;
    let mut out = String::new();
    let mut space = false;
    let mut chars = signature.char_indices().peekable();
    let mut previous = ' ';
    while let Some((at, c)) = chars.next() {
        if c.is_whitespace() {
            space = true;
            previous = c;
            continue;
        }
        let next = chars.peek().map_or(' ', |&(_, c)| c);
        let ends = depth == 0
            && angles == 0
            && match c {
                // `=`, but not as part of `==`, `=>`, `<=`, `>=` or `!=`.
                '=' if value || language == "kt" => {
                    !matches!(next, '=' | '>') && !matches!(previous, '=' | '!' | '<' | '>')
                }
                // Arrow function expression body in a CommonJS export: keep parameters.
                '=' if callable_export && next == '>' => false,
                // The end of a Python header.
                ':' => language == "py" && !value,
                // `def f(a) = a` and `def f(a); a; end`, unlike `def x=(a)`.
                '=' => language == "rb" && previous == ' ' && next == ' ',
                ';' => language == "rb",
                _ => false,
            };
        if ends {
            break;
        }
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            '<' if track_angles && previous != '<' && !matches!(next, '<' | '=' | '-') => {
                angles += 1;
            }
            '>' if track_angles && !matches!(previous, '=' | '-') => {
                angles = angles.saturating_sub(1);
            }
            _ => {}
        }
        // A trailing comma comes and goes with the layout.
        if matches!(c, ')' | ']' | '}' | '>') && out.ends_with(',') {
            out.pop();
        }
        if space && is_word(c) && out.ends_with(is_word) {
            out.push(' ');
        }
        space = false;
        let prev_char = previous;
        previous = c;
        out.push(c);
        // Stop right after `=>` for callable CommonJS arrow exports so body
        // edits on single-line arrows don't look like signature changes.
        if callable_export && depth == 0 && angles == 0 && prev_char == '=' && c == '>' {
            break;
        }
        // A string is copied whole, whatever it holds. In Rust a lone quote
        // names a lifetime, and in C++ `1'000` is a digit separator.
        let quoted = match c {
            '"' | '`' => true,
            '\'' => match language {
                "rs" => is_rust_char_literal(&signature[at + 1..]),
                "cpp" => !prev_char.is_ascii_alphanumeric(),
                _ => true,
            },
            _ => false,
        };
        if quoted {
            let mut escaped = false;
            for (_, inner) in chars.by_ref() {
                out.push(inner);
                if inner == c && !escaped {
                    break;
                }
                escaped = inner == '\\' && !escaped;
            }
        }
    }
    out
}

/// Whether `signature` assigns a function or arrow function after its top-level `=`.
fn is_callable_assignment(signature: &str) -> bool {
    let Some((_, rhs)) = signature.split_once('=') else {
        return false;
    };
    let rhs = rhs.trim_start();
    if rhs.starts_with("function")
        || rhs.starts_with("async function")
        || rhs.starts_with("async (")
        || rhs.starts_with("async(")
    {
        return true;
    }
    if rhs.starts_with('(') {
        return rhs.contains("=>");
    }
    // Single-parameter arrow: `exports.f = x => ...` or `async x => ...`.
    let candidate = rhs.strip_prefix("async ").map_or(rhs, str::trim_start);
    let ident_end = candidate
        .find(|c: char| !is_word(c))
        .unwrap_or(candidate.len());
    ident_end > 0 && candidate[ident_end..].trim_start().starts_with("=>")
}

/// Whether `after_quote` (immediately following `'`) begins a Rust char literal
/// such as `'a'`, `'\n'`, `'\''`, `'\x7f'`, or `'\u{1F600}'`, rather than a
/// lifetime like `'a, 'b`.
fn is_rust_char_literal(after_quote: &str) -> bool {
    let mut chars = after_quote.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first == '\\' {
        // Escaped char literal: look for closing `'` after the escape sequence.
        let Some(esc) = chars.next() else {
            return false;
        };
        return match esc {
            'x' => chars.nth(2) == Some('\''),
            'u' => {
                if chars.next() != Some('{') {
                    return false;
                }
                let mut digits = 0;
                for c in chars.by_ref() {
                    if c == '}' {
                        return digits > 0 && chars.next() == Some('\'');
                    }
                    if !c.is_ascii_hexdigit() && c != '_' {
                        return false;
                    }
                    digits += 1;
                    if digits > 12 {
                        return false;
                    }
                }
                false
            }
            _ => chars.next() == Some('\''),
        };
    }
    first != '\'' && chars.next() == Some('\'')
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The name of a C macro, with its parameters if it takes any.
fn macro_head(definition: &str) -> &str {
    let name = definition
        .find(|c: char| !is_word(c))
        .unwrap_or(definition.len());
    let parameters = match definition[name..].strip_prefix('(') {
        Some(rest) => rest.find(')').map_or(rest.len() + 1, |at| at + 2),
        None => 0,
    };
    &definition[..name + parameters]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Location;

    fn of(kind: &str, language: &str, signature: &str) -> String {
        let symbol = Symbol {
            name: String::new(),
            kind: kind.to_string(),
            signature: signature.to_string(),
            doc: String::new(),
            parent: String::new(),
            exported: true,
            location: Location::default(),
        };
        declaration(&symbol, language)
    }

    #[test]
    fn values_and_bodies_are_left_out() {
        for (kind, language, before, after) in [
            (
                "variable",
                "ts",
                "export const a: number = 1;",
                "export const a: number = 2;",
            ),
            (
                "variable",
                "ts",
                "export let f: (a: A) => B = x;",
                "export let f: (a: A) => B = y;",
            ),
            ("constant", "go", "const Max = 1", "const Max = 2"),
            (
                "constant",
                "rs",
                "const S: &'static str = \"a\"",
                "const S: &'static str = \"b\"",
            ),
            ("constant", "py", "LIMIT: int = 1", "LIMIT: int = 2"),
            ("constant", "c", "#define MAX 1", "#define MAX (2)"),
            (
                "macro",
                "c",
                "#define SQ(x) ((x) * (x))",
                "#define SQ(x) (x * x)",
            ),
            (
                "function",
                "py",
                "def f(a: int = 1) -> int: return 1",
                "def f(a: int = 1) -> int: return 2",
            ),
            ("method", "rb", "def f(a) = a + 1", "def f(a) = a + 2"),
            (
                "method",
                "rb",
                "def f(a); a + 1; end",
                "def f(a); a + 2; end",
            ),
            (
                "function",
                "kt",
                "fun f(a: Int) = a + 1",
                "fun f(a: Int) = a + 2",
            ),
            (
                "function",
                "ts",
                "export function f( a: A, b: B, ): C",
                "export function f(a: A, b: B): C",
            ),
        ] {
            assert_eq!(
                of(kind, language, before),
                of(kind, language, after),
                "{before}"
            );
        }
    }

    #[test]
    fn what_users_depend_on_is_kept() {
        for (kind, language, before, after) in [
            (
                "variable",
                "ts",
                "export const a: number = 1;",
                "export const a: string = 1;",
            ),
            (
                "variable",
                "ts",
                "export let f: (a: A) => B = x;",
                "export let f: (a: C) => B = x;",
            ),
            (
                "constant",
                "rs",
                "const S: &'static str = \"\"",
                "const S: &'static [u8] = \"\"",
            ),
            ("macro", "c", "#define SQ(x) x", "#define SQ(x, y) x"),
            (
                "function",
                "py",
                "def f(a): return 1",
                "def f(a, b): return 1",
            ),
            (
                "function",
                "py",
                "def f(a=\" \"): pass",
                "def f(a=\"\"): pass",
            ),
            (
                "function",
                "py",
                "def f(a={\"k\": 1})",
                "def f(a={\"k\": 2})",
            ),
            ("method", "rb", "def f(a, b = 1) = a", "def f(a, b = 2) = a"),
            ("method", "rb", "def value=(v)", "def value=(other)"),
            (
                "function",
                "kt",
                "fun f(a: Int = 1) = a",
                "fun f(a: Int = 2) = a",
            ),
            (
                "function",
                "ts",
                "export function f(a: A): C",
                "export function f(a: A): D",
            ),
            (
                "type",
                "ts",
                "export type Id = string;",
                "export type Id = number;",
            ),
        ] {
            assert_ne!(
                of(kind, language, before),
                of(kind, language, after),
                "{before}"
            );
        }
    }
}
