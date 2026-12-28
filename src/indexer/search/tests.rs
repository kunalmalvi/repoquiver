use std::fs;

use tempfile::TempDir;

use super::*;
use crate::storage::MemoryStorage;

fn project(files: &[(&str, &str)]) -> (TempDir, Indexer) {
    let root = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        let full = root.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let index = Indexer::new(root.path(), 2, Box::new(MemoryStorage::default()));
    index.index("").unwrap();
    (root, index)
}

fn sample() -> (TempDir, Indexer) {
    project(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/app/lib\"\n\nfunc main() { println(lib.Add(1, 2)) }\n",
        ),
        (
            "lib/util.go",
            "package lib\n\n// Add returns the sum of two integers.\nfunc Add(a, b int) int { return a + b }\n",
        ),
        (
            "web/auth.ts",
            "import { hash } from \"./crypto\";\n\nexport function loginUser(user: string, password: string) {\n  return fetch(\"/api/login\", { method: \"POST\" });\n}\n",
        ),
        ("web/crypto.ts", "export function hash(value: string) { return value; }\n"),
    ])
}

fn search(index: &Indexer, query: &str) -> Vec<SearchResult> {
    index.search(&SearchOptions {
        query: query.to_string(),
        ..SearchOptions::default()
    })
}

fn paths(results: &[SearchResult]) -> Vec<&str> {
    results.iter().map(|r| r.file_path.as_str()).collect()
}

#[test]
fn symbol_definitions_rank_first() {
    let (_root, index) = sample();
    let results = search(&index, "Add");
    let first = &results[0];
    assert_eq!(first.file_path, "lib/util.go", "{results:?}");
    assert_eq!((first.symbol.as_str(), first.line), ("Add", 4));
    assert_eq!(first.best_match, "function Add");
    assert!(!first.lines.is_empty());
}

#[test]
fn multi_word_queries() {
    let (_root, index) = sample();
    let results = search(&index, "login user password");
    assert_eq!(results[0].file_path, "web/auth.ts", "{results:?}");
    assert_eq!(results[0].symbol, "loginUser");
}

#[test]
fn scopes_and_globs() {
    let (_root, index) = sample();
    let scoped = |query: &str, scope: &str| {
        index.search(&SearchOptions {
            query: query.to_string(),
            scope: scope.to_string(),
            ..SearchOptions::default()
        })
    };
    assert!(scoped("function", "web")
        .iter()
        .all(|r| r.file_path.starts_with("web/")));
    assert_eq!(paths(&search(&index, "*.ts")).len(), 2);
    assert_eq!(paths(&search(&index, "web/**/*.ts")).len(), 2);
    assert!(scoped("anything", "../outside").is_empty());
}

#[test]
fn punctuation_is_ignored_and_code_that_looks_like_a_glob_is_searched() {
    let (_root, index) = project(&[
        ("limiter.go", "package x\n\n// Limiter throttles.\ntype Limiter struct{}\n"),
        (
            "idx.go",
            "package x\n\nfunc get(m map[string]int, items []int) int { return m[\"a\"] + items[0] }\n",
        ),
    ]);
    for (query, want) in [
        ("limiter.", "limiter.go"),
        ("Limiter.", "limiter.go"),
        ("-limiter-", "limiter.go"),
        ("map[string]", "idx.go"),
        ("items[0]", "idx.go"),
    ] {
        let results = search(&index, query);
        assert_eq!(paths(&results).first(), Some(&want), "{query}: {results:?}");
    }
    let glob = search(&index, "*.go");
    assert_eq!(glob.len(), 2);
    assert_eq!(glob[0].best_match, "file pattern match");
}

#[test]
fn lines_quoting_the_query_come_first() {
    let content = format!(
        "package x\n\n{}func f() {{ checkRequest() }}\n",
        "// check the request\n".repeat(5)
    );
    let (_root, index) = project(&[("guard.go", &content)]);
    let results = search(&index, "checkRequest");
    assert_eq!(results.len(), 1);
    assert!(
        results[0].lines[0].text.contains("checkRequest()"),
        "{results:?}"
    );
}

#[test]
fn edits_are_searchable_and_broken_files_stay_so() {
    let (root, index) = sample();
    assert_eq!(search(&index, "Add")[0].symbol, "Add");
    fs::write(
        root.path().join("lib/util.go"),
        "package lib\n\nfunc Subtract(a, b int) int { return a - b }\n",
    )
    .unwrap();
    fs::write(
        root.path().join("broken.go"),
        "package broken\n\nfunc Working() {}\n\nfunc Broken( {\n\tneedle := 1\n",
    )
    .unwrap();
    index.index("").unwrap();
    assert_eq!(search(&index, "Subtract")[0].file_path, "lib/util.go");
    assert!(search(&index, "Add").iter().all(|r| r.symbol != "Add"));
    assert_eq!(paths(&search(&index, "needle")), ["broken.go"]);
}

#[test]
fn searches_run_during_updates() {
    let (root, index) = sample();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..30 {
                    search(&index, "Add lib");
                }
            });
        }
        for i in 0..10 {
            let file = root.path().join(format!("lib/gen{i}.go"));
            fs::write(&file, format!("package lib\n\nfunc Gen{i}() {{}}\n")).unwrap();
            index.update_files(&[file]).unwrap();
        }
    });
    assert_eq!(search(&index, "Gen9")[0].file_path, "lib/gen9.go");
}

#[test]
fn regular_expressions_respect_filters() {
    let (_root, index) = project(&[
        (
            "lib/util.go",
            "package lib\n\nfunc Add(a, b int) int { return a + b }\n",
        ),
        ("lib/util_test.go", "package lib\n\nfunc Add(t int) {}\n"),
        ("web/add.ts", "function Add() {}\n"),
    ]);
    let options = SearchOptions {
        query: r"func\s+Add\(".to_string(),
        language: "go".to_string(),
        exclude: "*_test.go".to_string(),
        ..SearchOptions::default()
    };
    let hits = index.regex_search(&options).unwrap();
    assert_eq!(paths(&hits), ["lib/util.go"]);
    assert_eq!((hits[0].line, hits[0].symbol.as_str()), (3, "Add"));
    assert_eq!(hits[0].lines[0].symbol, "Add");

    let bad = SearchOptions {
        query: "Add(".to_string(),
        regex: true,
        ..SearchOptions::default()
    };
    let error = index.regex_search(&bad).unwrap_err().to_string();
    assert_eq!(error, "error parsing regexp: missing closing ): `Add(`");
    assert!(index.search(&bad).is_empty());
}

#[test]
fn terms_split_identifiers_and_stem() {
    let (terms, tokens) = build_terms("how are sessions persisted in handleIndexProject", &[]);
    for want in ["session", "persist", "handleindexproject", "index"] {
        assert!(terms.iter().any(|t| t.text == want), "missing {want}");
    }
    assert!(terms.iter().all(|t| t.text != "how" && t.text != "are"));
    assert_eq!(tokens.len(), 3, "{tokens:?}");
}

#[test]
fn identifiers_split_like_go() {
    assert_eq!(
        identifier_parts("handleHTTPServer_v2"),
        ["handle", "http", "server", "v2"]
    );
    assert_eq!(identifier_parts("ÉtatCivil"), ["état", "civil"]);
    assert_eq!(squash("Index_Project"), "indexproject");
    assert_eq!(stem("queries"), "query");
    assert_eq!(stem("classes"), "class");
    assert_eq!(stem("status"), "status");
}

#[test]
fn globs_match_like_go() {
    for (pattern, name, want) in [
        ("*.go", "a.go", true),
        ("*.go", "d/a.go", false),
        ("d/*.go", "d/a.go", true),
        ("a?c", "abc", true),
        ("a?c", "a/c", false),
        ("a[b-d]c", "acc", true),
        ("a[^b-d]c", "acc", false),
        ("a\\*c", "a*c", true),
        ("a[", "a[", false),
        ("a[]b", "a[]b", false),
        ("*[0-9]*", "v2x", true),
        ("*", "", true),
        ("é*", "été", true),
        ("?t?", "été", true),
    ] {
        assert_eq!(path_match(pattern, name), want, "{pattern} {name}");
    }
    assert!(match_double_star("src/**/a.go", "src/x/y/a.go"));
    assert!(match_double_star("src/**/a.go", "src/a.go"));
    assert!(!match_double_star("src/**/a.go", "lib/a.go"));
}
