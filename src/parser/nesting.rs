//! How deeply control flow and callbacks nest, read from the syntax tree: the
//! braces of classes, namespaces and literals do not count.

use std::time::Instant;

use super::{nests_too_deep, parse_timeout, tree, Lang};

/// What a node does to the depth of what is inside it.
enum Kind {
    Deeper,
    /// A named declaration: counting starts again inside it.
    Starts,
    Neither,
}

/// What the node of `name` does, inside a node of `parent`, in which it fills
/// the field `field`.
fn kind(name: &str, parent: &str, field: Option<&str>) -> Kind {
    match name {
        "if_statement" | "if_expression" | "if" | "unless" => {
            // `else if` goes on beside the `if`, not inside it.
            let chained = parent == "else_clause" || parent == name && field == Some("alternative");
            if chained {
                Kind::Neither
            } else {
                Kind::Deeper
            }
        }
        "for_statement"
        | "for_in_statement"
        | "for_expression"
        | "enhanced_for_statement"
        | "foreach_statement"
        | "for_each_statement"
        | "for"
        | "while_statement"
        | "while_expression"
        | "while"
        | "until"
        | "do_statement"
        | "loop_expression"
        | "repeat_while_statement"
        | "switch_statement"
        | "switch_expression"
        | "match_expression"
        | "match_statement"
        | "expression_switch_statement"
        | "type_switch_statement"
        | "select_statement"
        | "when_expression"
        | "case"
        | "try_statement" => Kind::Deeper,
        // A function handed to a call.
        "arrow_function"
        | "function_expression"
        | "generator_function"
        | "lambda"
        | "lambda_expression"
        | "lambda_literal"
        | "closure_expression"
        | "func_literal" => {
            if matches!(parent, "arguments" | "argument_list" | "value_argument") {
                Kind::Deeper
            } else {
                Kind::Neither
            }
        }
        "function_declaration"
        | "function_definition"
        | "function_item"
        | "method_definition"
        | "method_declaration"
        | "method"
        | "singleton_method"
        | "constructor_declaration"
        | "class_declaration"
        | "class_definition"
        | "class_specifier"
        | "class"
        | "impl_item" => Kind::Starts,
        _ => Kind::Neither,
    }
}

/// For each function whose control flow and callbacks nest `threshold` deep or
/// more: the first line where they do, and the deepest it goes. `None` when
/// the file has no grammar or cannot be parsed.
pub fn deep_nesting(path: &str, content: &str, threshold: usize) -> Option<Vec<(usize, usize)>> {
    let lang = Lang::for_path(path)?;
    if nests_too_deep(content, lang) {
        return None;
    }
    let tree = tree::parse(lang, content, &[], Instant::now() + parse_timeout())?;
    let mut found: Vec<(usize, usize)> = Vec::new();
    // For each node above the current one: the depth inside it, where in
    // `found` its function is, and its kind. Asking a node for its parent
    // would search from the root every time.
    let mut above: Vec<(usize, Option<usize>, &str)> = vec![(0, None, "")];
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let (mut depth, mut reported, parent) = above.last().copied().unwrap_or_default();
        if node.is_named() {
            match kind(node.kind(), parent, cursor.field_name()) {
                Kind::Deeper => {
                    depth += 1;
                    if depth >= threshold {
                        match reported {
                            Some(at) => found[at].1 = found[at].1.max(depth),
                            None => {
                                reported = Some(found.len());
                                found.push((node.start_position().row + 1, depth));
                            }
                        }
                    }
                }
                Kind::Starts => (depth, reported) = (0, None),
                Kind::Neither => {}
            }
        }
        if cursor.goto_first_child() {
            above.push((depth, reported, node.kind()));
            continue;
        }
        // What one branch found stays with the function they share.
        let mut carried = reported;
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Some(found);
            }
            let (_, inside, _) = above.pop().unwrap_or_default();
            carried = inside.or(carried);
        }
        if let Some(top) = above.last_mut() {
            top.1 = top.1.or(carried.filter(|_| top.0 > 0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::deep_nesting;

    #[test]
    fn only_control_flow_and_callbacks_count() {
        // A class, a method and literals around four levels of control flow.
        let java = "class A {\n  class B {\n    void f(int x) {\n      if (x > 0) {\n        for (;;) {\n          while (x > 1) {\n            if (x > 2) {\n              Object o = new Object() {};\n            }\n          }\n        }\n      }\n    }\n  }\n}\n";
        assert_eq!(deep_nesting("A.java", java, 5), Some(vec![]));
        assert_eq!(deep_nesting("A.java", java, 4), Some(vec![(7, 4)]));
        let js = "const a = { b: { c: { d: { e: { f: 1 } } } } };\nfunction g(x) {\n  if (x) {\n    x.map(y => {\n      for (const z of y) {\n        try {\n          if (z) {\n            z();\n          }\n        } catch (e) {}\n      }\n    });\n  }\n}\n";
        assert_eq!(deep_nesting("a.js", js, 5), Some(vec![(7, 5)]));
        // A chain of `else if` is one level.
        let go = "package a\nfunc f(x int) {\n\tif x == 1 {\n\t} else if x == 2 {\n\t} else if x == 3 {\n\t} else if x == 4 {\n\t} else if x == 5 {\n\t}\n}\n";
        assert_eq!(deep_nesting("a.go", go, 2), Some(vec![]));
        let ts = "if (a) {} else if (b) {} else if (c) {} else if (d) {}\n";
        assert_eq!(deep_nesting("a.ts", ts, 2), Some(vec![]));
        let python = "def f(x):\n    for a in x:\n        if a:\n            while a:\n                with a:\n                    try:\n                        if a:\n                            pass\n                    except E:\n                        pass\n";
        assert_eq!(deep_nesting("a.py", python, 5), Some(vec![(7, 5)]));
    }
}
