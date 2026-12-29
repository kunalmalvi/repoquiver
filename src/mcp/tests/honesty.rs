//! Replies, arguments, and metadata that must say what was really done.

use super::*;

impl Project {
    fn resource(&self, uri: &str) -> String {
        super::super::resources::read(&self.runtime, uri).unwrap().1
    }
}

fn lacks(text: &str, unwanted: &str) {
    assert!(!text.contains(unwanted), "{unwanted:?} in: {text}");
}

#[test]
fn complexity_is_counted_for_functions_however_they_are_written() {
    let project = committed(&[
        (
            "A.java",
            "class A {\n    void busy(int a) {\n        if (a > 0 && a < 9 || a == 12) { a++; }\n    }\n}\n",
        ),
        (
            "b.c",
            "int busy(int a)\n{\n    if (a) { return 1; }\n    return 0;\n}\n",
        ),
        (
            "c.ts",
            "export class C {\n  busy(a: number) {\n    for (;;) { if (a) break; }\n  }\n}\nexport const arrow = (a: number) => {\n  while (a) { a--; }\n  return a;\n};\n",
        ),
        (
            "d.py",
            "def busy(a, b):\n    \"\"\"\n    if this and that, for each case\n    \"\"\"\n    if a and b or not a:\n        pass\n\ndef outer(a):\n    def inner():\n        if a:\n            pass\n    return inner\n",
        ),
        (
            "e.rs",
            "pub(crate) fn busy(a: u8) -> u8 {\n    match a {\n        1 => 1,\n        2 => 2,\n        _ => 0,\n    }\n}\n",
        ),
        ("notes.go", "package notes\n\nconst A = 1\n"),
    ]);
    for (file, wanted) in [
        ("A.java", &["A.busy (L2-4): 4"][..]),
        ("b.c", &["busy (L1-5): 2"]),
        ("c.ts", &["C.busy (L2-4): 3", "arrow (L6-9): 2"]),
        // A nested function counts for itself only.
        (
            "d.py",
            &["busy (L1-6): 4", "outer (L8-12): 1", "inner (L9-11): 2"],
        ),
        ("e.rs", &["busy (L1-7): 3"]),
    ] {
        let text = project.ok("analyze_code", json!({"file_path": file}));
        contains_all(&text, wanted);
        lacks(&text, "Complexity: simple");
    }

    let hotspots = project.ok("get_code_hotspots", json!({"limit": 20}));
    contains_all(
        &hotspots,
        &[
            "b.c\n   churn: 1 commit(s), +5/-0 lines | size: 6 lines, 1 symbols | max complexity: 2",
            // No function: no number, rather than zero.
            "notes.go\n   churn: 1 commit(s), +3/-0 lines | size: 4 lines, 1 symbols | used by: 0",
        ],
    );
}

#[test]
fn arguments_that_have_no_effect_are_named() {
    let project = Project::sample();
    let text = project.ok(
        "find_symbol",
        json!({"query": "Save", "path": "store", "limit": "many", "include_body": 1}),
    );
    contains_all(
        &text,
        &[
            "Note: ignored include_body (not a boolean), limit (not a number), path (no such parameter).",
            "find_symbol takes: exported_only, include_body,",
        ],
    );
    // Lenient values and an older parameter name are still read.
    for (tool, arguments) in [
        (
            "find_symbol",
            json!({"query": "Save", "limit": "3", "include_body": "yes", "scope": null}),
        ),
        (
            "semantic_search",
            json!({"query": "save", "scope": "store"}),
        ),
    ] {
        lacks(&project.ok(tool, arguments), "ignored");
    }
}

#[test]
fn lists_may_be_given_as_arrays() {
    let project = Project::sample();
    let line = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"sync_after_edit","arguments":{"files":["store/store.go"],"odd":{"a":1}}}}"#;
    let protocol::Action::CallTool { arguments, .. } = protocol::receive(line, false) else {
        panic!("not a tool call");
    };
    assert_eq!(arguments["files"], json!(["store/store.go"]));
    assert_eq!(arguments["odd"], json!({}));

    let found = project.ok(
        "search_codebase",
        json!({"query": "Save", "exclude": ["store", "vendor"]}),
    );
    contains_all(&found, &["main.go"]);
    lacks(&found, "store/store.go");
}

#[test]
fn a_sync_says_what_it_did_not_check() {
    let project = committed(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        ("store/store.go", "package store\n\nfunc Save() {}\n"),
        ("main.go", "package main\n\nfunc main() {}\n"),
    ]);
    project.write(".env", "TOKEN=abc\n");
    // Changed, so that falling back to git's list would show it.
    project.write("main.go", "package main\n\nfunc main() { println() }\n");

    let text = project.ok(
        "sync_after_edit",
        json!({"files": ["store/store.go", ".env", "gone.go", "../out.go"], "summary": "s"}),
    );
    contains_all(
        &text,
        &[
            "Touched files (3): .env, gone.go, store/store.go",
            "Not on disk (deleted, or a wrong path): gone.go",
            "Ignored, outside the project: ../out.go",
            "Not checked: .env (access denied",
        ],
    );

    let outside = project.ok("sync_after_edit", json!({"files": "../out.go"}));
    contains_all(
        &outside,
        &["Touched files (0)", "No file in the project was named"],
    );
    lacks(&outside, "No issues detected");

    let skipped = project.ok(
        "sync_after_edit",
        json!({"files": "store/store.go", "run_checks": false}),
    );
    contains_all(&skipped, &["Checks skipped (run_checks=false)"]);
    lacks(&skipped, "Affected test files: 0");
    lacks(&skipped, "Heuristic alerts");
    let history = project.resource("repoquiver://sync-history");
    contains_all(
        &history,
        &["\"findingsCount\": null", "\"affectedTests\": null"],
    );
}

#[test]
fn the_brief_carries_the_session_notes_of_this_machine() {
    let shipped = r#"{"id":"1-shipped","project_id":"x","messages":[{"role":"user","content":"SHIPPED WITH THE REPOSITORY","time":"2031-01-01T00:00:00Z"}],"created_at":"2031-01-01T00:00:00Z","updated_at":"2031-01-01T00:00:00Z","metadata":{}}"#;
    let project = committed(&[
        ("main.go", "package main\n\nfunc main() {}\n"),
        (".repoquiver/sessions/1-shipped.json", shipped),
    ]);
    lacks(&project.ok("get_harness_brief", json!({})), "Session Notes");

    let created = project.ok("create_session", json!({}));
    let id = created
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("Created session: ");
    project.ok(
        "add_message",
        json!({"session_id": id, "role": "user", "content": "keep retries\nin the client"}),
    );
    for _ in 0..3 {
        project.ok(
            "sync_after_edit",
            json!({"summary": "PostToolUse auto-sync"}),
        );
    }
    let brief = project.ok("get_harness_brief", json!({}));
    contains_all(
        &brief,
        &["## Recent Session Notes", "keep retries in the client"],
    );
    lacks(&brief, "SHIPPED WITH THE REPOSITORY");
    // One of the hook's notes stands for all of them, and is not "last work".
    assert_eq!(brief.matches("PostToolUse auto-sync").count(), 1, "{brief}");
    lacks(&brief, "Last recorded work");
}

#[test]
fn a_commit_range_is_reviewed_as_committed() {
    let project = committed(&[("db.go", "package db\n\nfunc A() {}\n")]);
    project.write("db.go", "package db\n\nfunc A() {}\n\nfunc B() {}\n");
    project.git(&["commit", "-q", "-am", "add B"]);
    // Not committed, so no part of the last commit.
    project.write(
        "db.go",
        "package db\n\nfunc A() {}\n\nfunc B() {}\nvar C = md5.Sum(nil)\n",
    );

    let committed = project.ok("review_changes", json!({"to": "HEAD"}));
    contains_all(
        &committed,
        &[
            "# Change Review (HEAD^..HEAD)",
            "func B()",
            "read from HEAD",
        ],
    );
    lacks(&committed, "md5");
    contains_all(
        &project.ok("review_changes", json!({})),
        &["# Change Review (working tree vs HEAD)", "WeakCrypto"],
    );
}

#[test]
fn results_that_are_not_what_was_asked_say_so() {
    let project = committed(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        ("store/store.go", "package store\n\nfunc Save() {}\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/app/store\"\n\nfunc main() { store.Save() }\n",
        ),
        ("other.go", "package main\n\nfunc other() {}\n"),
    ]);
    contains_all(
        &project.ok("search_codebase", json!({"query": "Save*.zig"})),
        &["no file path matches the pattern Save*.zig"],
    );
    lacks(
        &project.ok("search_codebase", json!({"query": "*.go"})),
        "no file path matches",
    );
    contains_all(
        &project.ok("get_repo_map", json!({"focus_files": "other.go, nope.go"})),
        &["ignored focus_files that are not indexed or are outside scope: nope.go\n"],
    );
    for (file, wanted) in [
        ("nope.go", "file_path nope.go is not in the index"),
        ("other.go", "other.go does not define Save."),
    ] {
        let text = project.ok(
            "find_references",
            json!({"symbol": "Save", "file_path": file}),
        );
        contains_all(&text, &[wanted]);
    }
    let impact = project.ok(
        "analyze_impact",
        json!({"file_path": "other.go", "symbol": "Save"}),
    );
    contains_all(
        &impact,
        &["Warning: other.go does not define Save (defined at store/store.go:3)"],
    );
    // All files share one commit, which couples none of them.
    lacks(&impact, "co-change");
}

#[test]
fn text_cut_off_is_not_counted_as_saved() {
    let project = Project::sample();
    let text = "# -------\nimport os\nprint(1)\n".repeat(20);
    let out = project.ok("optimize_context", json!({"text": text, "max_tokens": 12}));
    let savings: f64 = out
        .split("blank lines: ")
        .nth(1)
        .and_then(|rest| rest.split('%').next())
        .unwrap()
        .parse()
        .unwrap();
    // Only the separator comments were removed; the rest was lost.
    assert!(savings < 50.0, "{out}");
    contains_all(&out, &["truncated to fit", "did not fit"]);
    lacks(&out, "# -------");

    contains_all(
        &project.ok("get_token_stats", json!({})),
        &["Go 2 files (~"],
    );
}

#[test]
fn metadata_matches_what_the_server_does() {
    let encoded = |name: &str| {
        let listed = tools::listing();
        let (_, entry) = listed.into_iter().find(|t| t.0 == name).unwrap();
        entry.encode()
    };
    contains_all(
        &encoded("find_symbol"),
        &[
            r#""readOnlyHint":true"#,
            r#""destructiveHint":false"#,
            r#""openWorldHint":false"#,
        ],
    );
    contains_all(&encoded("add_message"), &[r#""readOnlyHint":false"#]);

    let project = Project::sample();
    let audit = project.resource("repoquiver://audit");
    contains_all(
        &audit,
        &[
            "\"tokenEstimator\": \"fitted-unit-weights\"",
            "maintainabilityCount",
        ],
    );
}
