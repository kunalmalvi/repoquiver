use std::fs;

use tempfile::TempDir;

use super::*;
use crate::storage::MemoryStorage;

fn indexed<S: AsRef<str>>(files: &[(S, S)]) -> (TempDir, Indexer) {
    let root = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        let full = root.path().join(rel.as_ref());
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content.as_ref()).unwrap();
    }
    let index = Indexer::new(root.path(), 2, Box::new(MemoryStorage::default()));
    index.index("").unwrap();
    (root, index)
}

fn project() -> (TempDir, Indexer) {
    let big = format!(
        "package big\n\nfunc Huge() {{}}\n{}func retryBigThing() {{}}\n",
        "// padding line for size\n".repeat(3000)
    );
    indexed(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        (
            "retry/retry.go",
            "package retry\n\n// Retry runs fn with backoff.\nfunc Retry(fn func() error) error { return fn() }\n",
        ),
        (
            "client/client.go",
            "package client\n\nimport \"example.com/app/retry\"\n\n// Get performs an HTTP request with retry.\nfunc Get(url string) error { return retry.Retry(func() error { return nil }) }\n",
        ),
        (
            "unrelated/math.go",
            "package unrelated\n\nfunc Sum(values []int) int { return 0 }\n",
        ),
        ("big/big.go", &big),
    ])
}

fn task(task: &str, budget: usize) -> Request {
    Request {
        task: task.to_string(),
        budget,
        ..Request::default()
    }
}

fn paths(context: &TaskContext) -> Vec<&str> {
    context.entries.iter().map(|e| e.path.as_str()).collect()
}

#[test]
fn build_respects_budget_and_relevance() {
    let (_root, index) = project();
    let context = build(&index, &task("add retry to the http client", 1500)).unwrap();
    assert!(context.used <= context.budget);
    let paths = paths(&context);
    assert!(!paths.contains(&"unrelated/math.go"), "{paths:?}");
    assert!(
        matches!(paths[0], "client/client.go" | "retry/retry.go"),
        "{paths:?}"
    );
}

#[test]
fn anchor_comes_first_with_its_imports() {
    let (_root, index) = project();
    let mut request = Request {
        anchor: "client/client.go".to_string(),
        budget: 4000,
        ..Request::default()
    };
    let context = build(&index, &request).unwrap();
    assert_eq!(paths(&context)[..2], ["client/client.go", "retry/retry.go"]);
    assert_eq!(context.entries[0].mode, Mode::Full);
    assert_eq!(context.entries[0].depends_on, ["retry/retry.go"]);
    request.anchor = "missing.go".to_string();
    assert_eq!(
        build(&index, &request).unwrap_err().to_string(),
        "anchor file is not indexed: missing.go"
    );
}

#[test]
fn large_files_become_excerpts() {
    let (_root, index) = project();
    let request = Request {
        max_files: 1,
        ..task("retryBigThing", 1200)
    };
    let context = build(&index, &request).unwrap();
    assert_eq!(paths(&context), ["big/big.go"]);
    assert_eq!(context.entries[0].mode, Mode::Excerpt);
    assert!(context.entries[0].body.contains("retryBigThing"));
    let rendered = render(&context);
    assert!(
        rendered.contains("```go") && rendered.contains("big/big.go"),
        "{rendered}"
    );
}

#[test]
fn graph_expansion_and_outline_signatures() {
    let (_root, index) = indexed(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        (
            "core/token.go",
            "package core\n\n// IssueToken mints a signed session token.\nfunc IssueToken(userID string) string {\n\treturn \"tok:\" + userID\n}\n",
        ),
        (
            "api/login.go",
            "package api\n\nimport \"example.com/app/core\"\n\nfunc HandleLogin(user string) string {\n\treturn core.IssueToken(user)\n}\n",
        ),
        (
            "api/login_test.go",
            "package api\n\nimport \"testing\"\n\nfunc TestHandleLogin(t *testing.T) { _ = HandleLogin(\"alice\") }\n",
        ),
    ]);
    // Only the handler matches; the hop along the graph adds what it calls.
    let request = Request {
        exclude_tests: true,
        ..task("HandleLogin", 4000)
    };
    let context = build(&index, &request).unwrap();
    let paths = paths(&context);
    assert!(paths.contains(&"core/token.go"), "{paths:?}");
    assert!(!paths.contains(&"api/login_test.go"), "{paths:?}");

    let outline = build_outline(&index.get_file_info("core/token.go").unwrap());
    assert!(
        outline.contains("func IssueToken(userID string) string"),
        "{outline}"
    );
}

#[test]
fn rendered_context_stays_within_budget() {
    let files: Vec<(String, String)> = (0..40)
        .map(|i| {
            let imports: String = (0..40)
                .filter(|&j| j != i)
                .map(|j| {
                    format!(
                        "import {{v{j}}} from \"../module_number_{j}/service_implementation\"\n"
                    )
                })
                .collect();
            let path = format!("src/features/module_number_{i}/service_implementation.ts");
            (path, format!("{imports}export const v{i} = 1 // billing\n"))
        })
        .collect();
    let (_root, index) = indexed(&files);
    for budget in [500, 2000, 8000] {
        let request = Request {
            max_files: 50,
            ..task(&format!("billing {}", "long task ".repeat(100)), budget)
        };
        let context = build(&index, &request).unwrap();
        let actual = estimate_tokens(&render(&context));
        assert!(actual <= budget, "{budget}: {actual}");
        assert_eq!(context.used, actual);
        assert!(!context.entries.is_empty(), "{budget}");
    }
}

#[test]
fn excerpt_shows_the_match_not_just_the_header() {
    let mut content = String::from("package x\n\nimport (\n");
    for i in 0..8 {
        content.push_str(&format!("\t\"example.com/dependency/package{i}\"\n"));
    }
    content.push_str(")\n\n");
    for i in 0..30 {
        content.push_str(&format!("func pad{i}() {{}}\n"));
    }
    content.push_str("func ProcessRefund() {\n");
    for i in 0..70 {
        content.push_str(&format!(
            "\tlog(\"step number {i} of the refund pipeline processing\")\n"
        ));
    }
    content.push_str("}\n");
    for i in 0..400 {
        content.push_str(&format!("func tail{i}() {{ println({i}) }}\n"));
    }
    let (_root, index) = indexed(&[("refund.go", content.as_str())]);
    let context = build(&index, &task("ProcessRefund", 1000)).unwrap();
    assert_eq!(context.entries.len(), 1);
    let body = &context.entries[0].body;
    assert!(body.contains("func ProcessRefund() {"), "{body}");
}

#[test]
fn dependent_reason_says_it_imports_the_hit() {
    let (_root, index) = indexed(&[
        (
            "guard.ts",
            "export function checkRequest() { return true }\n",
        ),
        (
            "server.ts",
            "import {checkRequest} from './guard'\nexport const app = 1\n",
        ),
    ]);
    let out = render(&build(&index, &task("checkRequest", 0)).unwrap());
    let line = out.lines().find(|l| l.starts_with("2. server.ts")).unwrap();
    // The other file is referred to by its number, and only once.
    assert!(line.ends_with("[imports: #1]"), "{out}");
    assert!(!line.contains("guard.ts"), "{out}");
}

#[test]
fn the_budget_is_shared_among_the_best_files() {
    let files: Vec<(String, String)> = (0..8)
        .map(|i| {
            let padding: String = (0..95)
                .map(|j| format!("func invoice{i}x{j}() {{ println({j}) }}\n"))
                .collect();
            let content = format!("package x\n\nfunc ExportInvoice{i}() {{}}\n\n{padding}");
            (format!("export{i}.go"), content)
        })
        .collect();
    let (_root, index) = indexed(&files);
    let context = build(&index, &task("export the invoice", 4000)).unwrap();
    // Not two files whole and a line or two of the rest.
    let shown = context.entries.iter().filter(|e| e.tokens >= 150);
    assert!(shown.count() >= 6, "{:?}", context.entries);
    assert!(context.used <= context.budget);
}

#[test]
fn excerpts_follow_the_rare_words_of_the_task() {
    // "value" is everywhere, "quarantine" in one function far down the file.
    let mut big = String::from("package x\n\n");
    for i in 0..200 {
        big.push_str(&format!("func get{i}(value int) int {{ return value }}\n"));
    }
    big.push_str("\nfunc release() {\n\tquarantine()\n}\n");
    let mut files = vec![("big.go".to_string(), big)];
    for i in 0..8 {
        let content = format!("package x\n\nvar value{i} = 1\n");
        files.push((format!("small{i}.go"), content));
    }
    let (_root, index) = indexed(&files);
    let request = Request {
        anchor: "big.go".to_string(),
        max_files: 1,
        ..task("value is lost in quarantine", 700)
    };
    let context = build(&index, &request).unwrap();
    assert_eq!(context.entries[0].mode, Mode::Excerpt);
    let body = &context.entries[0].body;
    assert!(body.contains("quarantine()"), "{body}");
}

#[test]
fn a_shared_dependency_does_not_push_out_matching_files() {
    let importer = |name: &str| {
        format!("import {{ u }} from './util'\nexport function refund{name}() {{ return u }}\n")
    };
    let (_root, index) = indexed(&[
        ("a.ts", importer("A").as_str()),
        ("b.ts", &importer("B")),
        ("c.ts", &importer("C")),
        ("util.ts", "export const u = 1\n"),
    ]);
    let request = Request {
        max_files: 3,
        ..task("refund", 4000)
    };
    let context = build(&index, &request).unwrap();
    assert_eq!(paths(&context), ["a.ts", "b.ts", "c.ts"]);
    // With room for it, the dependency is still listed.
    let context = build(&index, &task("refund", 4000)).unwrap();
    assert_eq!(paths(&context), ["a.ts", "b.ts", "c.ts", "util.ts"]);
}

#[test]
fn further_files_are_named_one_a_line() {
    let files: Vec<(String, String)> = (0..20)
        .map(|i| {
            let content = format!("def refund_{i}():\n    return {i}\n");
            (format!("pkg/part{i:02}.py"), content)
        })
        .collect();
    let (_root, index) = indexed(&files);
    let request = Request {
        max_files: 2,
        ..task("refund", 4000)
    };
    let context = build(&index, &request).unwrap();
    assert_eq!(context.entries.len(), 2);
    // More than the three candidates per file that are ranked for packing.
    assert_eq!(context.omitted.len(), 18);
    let out = render(&context);
    let named = out.lines().filter(|l| l.starts_with("- pkg/part")).count();
    assert_eq!(named, 18, "{out}");
    assert!(out.contains("- pkg/part02.py (refund_2 L1)\n"), "{out}");
    assert!(context.used <= context.budget);

    // A small budget names fewer of them.
    let request = Request {
        max_files: 2,
        ..task("refund", 1000)
    };
    let context = build(&index, &request).unwrap();
    let out = render(&context);
    let named = out.lines().filter(|l| l.starts_with("- pkg/part")).count();
    assert!(named > 0 && named < 10, "{out}");
    assert!(context.used <= context.budget);
}

#[test]
fn tests_of_the_shown_source_are_named_with_their_setup() {
    let (_root, index) = indexed(&[
        (
            "src/shop/ledger.py",
            "def post_refund(amount):\n    return amount\n",
        ),
        (
            "tests/test_ledger.py",
            "def test_balance(book):\n    assert book\n",
        ),
        ("tests/conftest.py", "def book():\n    return {}\n"),
        ("tests/test_other.py", "def test_nothing():\n    pass\n"),
    ]);
    // Neither test file says any word of the task.
    let context = build(&index, &task("post_refund", 4000)).unwrap();
    assert_eq!(paths(&context), ["src/shop/ledger.py"]);
    let out = render(&context);
    assert!(out.contains("- tests/test_ledger.py (tests #1)\n"), "{out}");
    assert!(
        out.contains("- tests/conftest.py (shared test setup)\n"),
        "{out}"
    );
    assert!(!out.contains("test_other.py"), "{out}");

    let request = Request {
        exclude_tests: true,
        ..task("post_refund", 4000)
    };
    let out = render(&build(&index, &request).unwrap());
    assert!(!out.contains("tests/"), "{out}");
}

#[test]
fn a_class_the_task_names_is_declared_with_its_method() {
    let mut content = String::from("class Invoice:\n    \"\"\"A bill.\n\n");
    for i in 0..20 {
        content.push_str(&format!("    Paragraph {i} of its documentation.\n"));
    }
    content.push_str("    \"\"\"\n\n    number: str\n    # In cents.\n    total: int\n\n");
    for i in 0..90 {
        content.push_str(&format!("    def pad_{i}(self):\n        return {i}\n\n"));
    }
    content.push_str("    def settle(self):\n        return self.total\n");
    let (_root, index) = indexed(&[("billing.py", content.as_str())]);

    let context = build(&index, &task("Invoice.settle fails", 600)).unwrap();
    let body = &context.entries[0].body;
    assert!(body.contains("def settle(self):"), "{body}");
    assert!(body.contains("class Invoice:"), "{body}");
    assert!(body.contains("    number: str\n"), "{body}");
    assert!(body.contains("    total: int\n"), "{body}");
    assert!(!body.contains("Paragraph 7"), "{body}");

    // Not for a task that does not name the class.
    let context = build(&index, &task("settle fails", 600)).unwrap();
    let body = &context.entries[0].body;
    assert!(body.contains("def settle(self):"), "{body}");
    assert!(!body.contains("number: str"), "{body}");
}

#[test]
fn tokens_left_over_go_to_more_code() {
    let files: Vec<(String, String)> = (0..12)
        .map(|i| {
            let body: String = (0..200)
                .map(|j| format!("func refund{i}x{j}() {{ println({j}) }}\n"))
                .collect();
            (format!("refund{i:02}.go"), format!("package x\n\n{body}"))
        })
        .collect();
    let (_root, index) = indexed(&files);
    for budget in [2000, 4000, 8000] {
        let context = build(&index, &task("refund", budget)).unwrap();
        assert!(context.used <= budget, "{budget}: {}", context.used);
        assert!(
            context.used >= budget * 9 / 10,
            "{budget}: {}",
            context.used
        );
    }
}

#[test]
fn compound_spellings_and_neighbor_seeding_produce_excerpts() {
    let padding = "// padding comment line for file size\n".repeat(400);
    let large_dep = format!(
        "package dep\n\n{padding}\n// Exported helper used by caller.\nfunc MintReceipt(id string) string {{ return id }}\n{padding}"
    );
    let large_snake = format!(
        "package web\n\n{padding}\nfunc typed_path(raw string) string {{ return raw }}\n{padding}"
    );
    let (_root, index) = indexed(&[
        ("go.mod", "module ex.com/app\n\ngo 1.23\n"),
        ("dep/dep.go", large_dep.as_str()),
        (
            "caller/caller.go",
            "package caller\n\nimport \"ex.com/app/dep\"\n\nfunc Checkout(id string) string { return dep.MintReceipt(id) }\n",
        ),
        ("web/path.go", large_snake.as_str()),
    ]);
    // Query uses camelCase `typedPath`, large file uses snake_case `typed_path`:
    // compound spelling propagation must produce an Excerpt showing `typed_path`.
    let camel = build(&index, &task("typedPath", 1500)).unwrap();
    let web_entry = camel
        .entries
        .iter()
        .find(|e| e.path == "web/path.go")
        .expect("web/path.go included");
    assert_eq!(web_entry.mode, Mode::Excerpt);
    assert!(web_entry.body.contains("typed_path"), "{}", web_entry.body);

    // Query matches only `Checkout`; its large 1-hop dependency `dep/dep.go` has
    // no direct lexical hit, yet connecting-symbol seeding produces an Excerpt
    // showing `MintReceipt` instead of dropping to a bare outline.
    let neighbor = build(&index, &task("Checkout", 3000)).unwrap();
    let dep_entry = neighbor
        .entries
        .iter()
        .find(|e| e.path == "dep/dep.go")
        .expect("dep/dep.go included");
    assert_eq!(dep_entry.mode, Mode::Excerpt);
    assert!(dep_entry.body.contains("MintReceipt"), "{}", dep_entry.body);
}

#[test]
fn java_src_main_pairs_with_matching_test_package() {
    let (_root, index) = indexed(&[
        (
            "src/main/java/com/shop/Ledger.java",
            "package com.shop;\npublic class Ledger { public void postEntry() {} }\n",
        ),
        (
            "src/test/java/com/shop/LedgerTest.java",
            "package com.shop;\npublic class LedgerTest {}\n",
        ),
        (
            "src/test/java/com/other/LedgerTest.java",
            "package com.other;\npublic class LedgerTest {}\n",
        ),
    ]);
    let ctx = build(&index, &task("postEntry", 4000)).unwrap();
    let test_paths: Vec<&str> = ctx.tests.iter().map(|t| t.path.as_str()).collect();
    assert_eq!(test_paths, ["src/test/java/com/shop/LedgerTest.java"]);
}

#[test]
fn small_gaps_bridge_and_long_symbols_skip_single_line_headers() {
    let mut src = String::from("package billing\n\n");
    src.push_str("func processInvoice(id string) int {\n");
    for i in 0..30 {
        src.push_str(&format!("    init{i} := {i}\n"));
    }
    // Two matches 26 lines apart inside a long function (> MAX_SYMBOL_SNAP):
    // their +/-12 radii leave a 2-line gap that bridges into one contiguous block,
    // and no standalone 1-line header fragment is emitted for `processInvoice`.
    src.push_str("    auditToken := id\n");
    for i in 0..22 {
        src.push_str(&format!("    step{i} := {i}\n"));
    }
    src.push_str("    _ = auditToken\n");
    for i in 22..220 {
        src.push_str(&format!("    pad{i} := {i}\n"));
    }
    src.push_str("    return 0\n}\n");
    let (_root, index) = indexed(&[("billing.go", src.as_str())]);

    let ctx = build(&index, &task("auditToken", 1000)).unwrap();
    let entry = &ctx.entries[0];
    assert_eq!(entry.mode, Mode::Excerpt, "{}", entry.body);
    assert!(entry.body.contains("auditToken := id"), "{}", entry.body);
    assert!(entry.body.contains("_ = auditToken"), "{}", entry.body);
    // No standalone 1-line `// ... lines 3-3` fragment for `func processInvoice`.
    assert!(!entry.body.contains("// ... lines 3-3"), "{}", entry.body);
    // Gap between the two windows was bridged into a single excerpt block.
    assert_eq!(
        entry.body.matches("(function processInvoice)").count(),
        1,
        "{}",
        entry.body
    );
}
