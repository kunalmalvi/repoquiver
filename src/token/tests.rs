use super::*;

#[test]
fn optimize_text_enforces_the_budget() {
    let compressor = CodeCompressor::new();
    let text = "func example() { return value }\n\n\n".repeat(500);
    for budget in [1, 10, 100, 1000] {
        let optimized = compressor.optimize_text(&text, budget, "medium");
        assert!(
            compressor.estimate_tokens(&optimized) <= budget,
            "budget {budget}"
        );
    }
    assert_eq!(compressor.optimize_text(&text, 0, "medium"), "");
    assert_eq!(compressor.truncate_to_tokens("abc", usize::MAX), "abc");
}

#[test]
fn estimates_count_characters() {
    let compressor = CodeCompressor::new();
    for (text, tokens) in [
        ("", 0),
        ("a", 1),
        ("abcd", 1),
        ("abcde", 2),
        ("日本語日本", 2),
    ] {
        assert_eq!(compressor.estimate_tokens(text), tokens, "{text}");
    }
}

#[test]
fn truncation_keeps_characters_whole_and_prefers_lines() {
    let compressor = CodeCompressor::new();
    let text = "héllo wörld 日本語 ".repeat(200);
    assert_eq!(compressor.truncate_to_tokens(&text, 7).chars().count(), 28);
    assert_eq!(compressor.truncate_to_tokens("abcdef\nghij", 2), "abcdef");
    assert_eq!(
        compressor.truncate_to_tokens("ab\ncdefghij", 2),
        "ab\ncdefg"
    );
}

#[test]
fn compress_levels() {
    let compressor = CodeCompressor::new();
    let source = "#!/usr/bin/env python\n// ======\n// keep me\n\n\n\ncode()\n//go:build linux\n";
    let medium = compressor.compress(source, " Medium ");
    assert_eq!(
        medium,
        "#!/usr/bin/env python\n// keep me\n\ncode()\n//go:build linux"
    );
    assert_eq!(compressor.compress(source, ""), medium);
    let high = compressor.compress(source, "high");
    assert_eq!(high, "#!/usr/bin/env python\n\ncode()\n//go:build linux");
    let low = compressor.compress("a  \r\n\r\n\r\n// =====\r\n", "low");
    assert_eq!(low, "a\n\n// =====");
}

#[test]
fn optimize_context_prefers_priority() {
    let compressor = CodeCompressor::new();
    let item = |path: &str, content: String, priority| ContextItem {
        file_path: path.into(),
        content,
        priority,
        ..ContextItem::default()
    };
    let items = [
        item("low", "x".repeat(400), 1),
        item("high", "y".repeat(400), 9),
        item("empty", String::new(), 0),
    ];
    let kept = compressor.optimize_context(&items, 100);
    let paths: Vec<&str> = kept.iter().map(|i| i.file_path.as_str()).collect();
    assert_eq!(paths, ["high", "empty"]);
    assert!(compressor.optimize_context(&items, 0).is_empty());
}

#[test]
fn compress_keeps_code_that_looks_like_comments() {
    let compressor = CodeCompressor::new();
    let source = "#include <x.h>\n#define N 4\n/**\n * doc\n */\nint f(int *out) {\n    *out = N;\n    \
        int v = 1; /* starts here\n     * and ends here */\n    /* c */ *out += v;\n    /* open\n    \
        */ *out += 1;\n    return 0;\n}\n# Heading\n* bullet\n";
    let high = compressor.compress(source, "high");
    for kept in [
        "#include <x.h>",
        "#define N 4",
        "    *out = N;",
        "starts here",
        "     * and ends here */",
        "/* c */ *out += v;",
        "    *out += 1;",
        "# Heading",
        "* bullet",
    ] {
        assert!(
            high.contains(kept),
            "high compression lost {kept:?}:\n{high}"
        );
    }
    assert!(!high.contains("doc") && !high.contains("/**"), "{high}");
    let medium = compressor.compress(source, "medium");
    assert!(medium.contains("/**\n * doc\n */"), "{medium}");
    let python =
        "import os\n# comment\ndef f():\n    s = \"\"\"\n# not a comment\n\"\"\"\n    return s\n";
    let got = compressor.compress(python, "high");
    assert!(
        !got.contains("# comment") && got.contains("# not a comment"),
        "{got}"
    );
}

#[test]
fn detects_hash_comment_languages() {
    for yes in [
        "#!/bin/sh\nx",
        "def run(a):\r\n  pass",
        "from a.b import c",
        "if x\nfi\n",
    ] {
        assert!(uses_hash_comments(yes), "{yes:?}");
    }
    for no in [
        "#!/usr/bin/shx",
        "# Title\n```\nend\n```",
        "x = 1;\nend",
        "def f\u{e9}:",
        "int x",
    ] {
        assert!(!uses_hash_comments(no), "{no:?}");
    }
}

#[test]
fn deduplicates_when_enabled() {
    let optimizer = TokenOptimizer::new(true);
    assert_eq!(optimizer.deduplicate("a"), ("a", false));
    assert_eq!(optimizer.deduplicate("a"), ("", true));
    optimizer.reset();
    assert_eq!(optimizer.deduplicate("a"), ("a", false));
    let off = TokenOptimizer::new(false);
    off.deduplicate("a");
    assert_eq!(off.deduplicate("a"), ("a", false));
}
