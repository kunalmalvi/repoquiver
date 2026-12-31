mod honesty;

use super::protocol;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::unbounded;
use serde_json::{json, Value};
use tempfile::TempDir;

use super::*;
use crate::config::Config;

fn write_file(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

/// A runtime over temporary directories, which live as long as it does.
struct Project {
    runtime: Arc<Runtime>,
    root: PathBuf,
    _dirs: (TempDir, TempDir),
}

impl Project {
    fn open(dir: TempDir, subdirectory: &str, lsp: bool) -> Project {
        let history = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let config = Config {
            project_path: root.join(subdirectory),
            workers: 2,
            history_dir: Some(history.path().join("history")),
            refresh_interval: Some(Duration::ZERO),
            lsp,
            ..Config::default()
        };
        Project {
            runtime: Arc::new(Runtime::new(&config).unwrap()),
            root,
            _dirs: (dir, history),
        }
    }

    /// A two-package Go module.
    fn sample() -> Project {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(root, "go.mod", "module example.com/app\n\ngo 1.23\n");
        write_file(root, "main.go", "package main\n\nimport \"example.com/app/store\"\n\nfunc main() { store.Save(\"x\") }\n");
        write_file(root, "store/store.go", "package store\n\n// Save persists a record to the database.\nfunc Save(record string) error { return nil }\n");
        Project::open(dir, "", false)
    }

    fn call(&self, tool: &str, arguments: Value) -> (String, bool) {
        let Value::Object(arguments) = arguments else {
            panic!("arguments must be an object");
        };
        let result = self.runtime.call_tool(tool, &arguments);
        (result.text, result.is_error)
    }

    fn ok(&self, tool: &str, arguments: Value) -> String {
        let (text, is_error) = self.call(tool, arguments);
        assert!(!is_error, "{tool}: {text}");
        text
    }

    fn fails(&self, tool: &str, arguments: Value) -> String {
        let (text, is_error) = self.call(tool, arguments);
        assert!(is_error, "{tool} succeeded: {text}");
        text
    }

    fn write(&self, rel: &str, content: &str) {
        write_file(&self.root, rel, content);
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let closed = self.runtime.close();
        if !thread::panicking() {
            closed.expect("close");
        }
    }
}

fn contains_all(text: &str, wanted: &[&str]) {
    for part in wanted {
        assert!(text.contains(part), "missing {part:?} in:\n{text}");
    }
}

fn git(repo: &Path, args: &[&str]) {
    let identity = [
        "-c",
        "user.name=Dev",
        "-c",
        "user.email=dev@example.com",
        "-c",
        "commit.gpgsign=false",
    ];
    let output = Command::new("git")
        .args(identity)
        .args(args)
        .current_dir(repo)
        .output()
        .expect("git is needed");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn tool_surface() {
    let names = tool_names();
    let distinct: std::collections::HashSet<_> = names.iter().collect();
    assert_eq!(distinct.len(), 36);
    assert_eq!(names[0], "get_repo_map");
    assert_eq!(names[35], "get_harness_brief");
    let listed: Vec<&str> = tools::listing().iter().map(|t| t.0).collect();
    assert_eq!(listed.len(), 36);
    assert!(listed.is_sorted());
}

#[test]
fn queries_see_file_changes_without_reindexing() {
    let project = Project::sample();
    contains_all(
        &project.ok("search_codebase", json!({"query": "Save"})),
        &["store/store.go"],
    );
    project.write("store/cache.go", "package store\n\nfunc WarmCache() {}\n");
    contains_all(
        &project.ok("search_codebase", json!({"query": "WarmCache"})),
        &["store/cache.go"],
    );
    std::fs::remove_file(project.root.join("store/cache.go")).unwrap();
    let (text, _) = project.call("search_codebase", json!({"query": "WarmCache"}));
    assert!(!text.contains("store/cache.go"), "{text}");
}

#[test]
fn paths_outside_the_project_are_rejected() {
    let project = Project::sample();
    let outside = tempfile::tempdir().unwrap();
    write_file(outside.path(), "secret.go", "package secret\n");
    let outside = outside.path().join("secret.go");
    for tool in [
        "get_code_summary",
        "analyze_code",
        "detect_patterns",
        "get_file_context",
    ] {
        for path in ["../escape.go", outside.to_str().unwrap()] {
            project.fails(tool, json!({"file_path": path}));
        }
    }
    project.fails("search_codebase", json!({"query": "x", "scope": "../"}));
}

#[test]
fn session_flow() {
    let project = Project::sample();
    let created = project.ok("create_session", json!({}));
    let id = created
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("Created session: "))
        .unwrap()
        .to_string();
    project.ok(
        "add_message",
        json!({"session_id": id, "role": "user", "content": "working on Save"}),
    );
    project.fails(
        "add_message",
        json!({"session_id": id, "role": "robot", "content": "x"}),
    );
    contains_all(
        &project.ok("get_conversation_history", json!({"session_id": id})),
        &["working on Save"],
    );
    contains_all(
        &project.ok("list_sessions", json!({})),
        &[&id, "working on Save"],
    );
    project.fails("get_session", json!({"session_id": "missing"}));
    contains_all(&project.ok("list_projects", json!({})), &["Sessions: 1"]);
}

#[test]
fn project_activity_lists_sessions_with_custom_labels() {
    let project = Project::sample();
    let labelled = project.ok("create_session", json!({"project_id": "billing rewrite"}));
    let id = labelled
        .lines()
        .find_map(|line| line.strip_prefix("Created session: "))
        .expect(&labelled);
    let activity = project.ok("get_project_activity", json!({}));
    contains_all(&activity, &["Sessions: 1", "Recent sessions:", id]);
}

#[test]
fn a_cancelled_call_stops_searching_and_leaves_nothing_behind() {
    let project = Project::sample();
    let calls = [
        ("search_codebase", json!({"query": "Save"})),
        ("search_codebase", json!({"query": "Sav.", "regex": true})),
        ("find_references", json!({"symbol": "Save"})),
    ];
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    crate::cancel::serving(cancelled, || {
        for (tool, arguments) in calls.clone() {
            let text = project.ok(tool, arguments);
            assert!(!text.contains("main.go"), "{tool} ran on: {text}");
        }
    });
    for (tool, arguments) in calls {
        let text = project.ok(tool, arguments);
        assert!(text.contains("store/store.go"), "{tool}: {text}");
    }
}

#[test]
fn task_context_and_related_files() {
    let project = Project::sample();
    let text = project.ok(
        "get_task_context",
        json!({"task": "persist records to the database", "max_tokens": 2000}),
    );
    contains_all(&text, &["## store/store.go", "func Save"]);
    let text = project.ok("get_task_context", json!({"file_path": "main.go"}));
    contains_all(&text, &["1. main.go", "store/store.go"]);
    project.fails("get_task_context", json!({}));
    let related = project.ok("get_related_files", json!({"file_path": "store/store.go"}));
    contains_all(&related, &["Used by:", "main.go"]);
}

#[test]
fn other_tools_respond() {
    let project = Project::sample();
    for (tool, arguments, want) in [
        ("index_project", json!({}), "Files in index: 2"),
        ("get_project_graph", json!({}), "store/store.go"),
        (
            "get_file_context",
            json!({"file_path": "store/store.go"}),
            "Used by",
        ),
        (
            "semantic_search",
            json!({"query": "database"}),
            "store/store.go",
        ),
        (
            "get_code_summary",
            json!({"file_path": "store/store.go"}),
            "Save",
        ),
        (
            "analyze_code",
            json!({"file_path": "main.go"}),
            "Analysis for: main.go",
        ),
        ("get_token_stats", json!({}), "Indexed files: 2"),
        ("detect_monorepo", json!({}), "Single project"),
        (
            "get_harness_brief",
            json!({"max_tokens": 1500}),
            "RepoQuiver Brief",
        ),
        (
            "sync_after_edit",
            json!({"files": "store/store.go", "summary": "verified save"}),
            "Post-Edit Auto-Sync",
        ),
    ] {
        contains_all(&project.ok(tool, arguments), &[want]);
    }
    project.fails("get_commits", json!({}));
}

#[test]
fn panics_become_tool_errors() {
    let result = guarded("boom", || panic!("unexpected {}", 7));
    assert!(result.is_error);
    assert_eq!(result.text, "internal error in boom: unexpected 7");
}

#[test]
fn output_is_capped() {
    let capped = cap_output("é".repeat(500), 100, "narrow it");
    assert_eq!(
        capped,
        format!(
            "{}\n\n[output truncated: showing 100 of 500 characters; narrow it]",
            "é".repeat(100)
        )
    );
    assert_eq!(cap_output("short".into(), 100, ""), "short");
}

#[test]
fn secret_files_are_blocked() {
    let project = Project::sample();
    project.write(".env", "API_KEY=supersecretvalue1234567890\n");
    project.write("server.key", "-----BEGIN PRIVATE KEY-----\nabc\n");
    for file in [".env", "server.key"] {
        project.fails("analyze_code", json!({"file_path": file}));
        project.fails("get_code_summary", json!({"file_path": file}));
    }
}

#[cfg(unix)]
#[test]
fn links_to_secret_files_are_not_read() {
    let project = Project::sample();
    project.write(".env", "password = \"hunter2secret\"\n");
    std::os::unix::fs::symlink(".env", project.root.join("conf.txt")).unwrap();
    for tool in ["detect_patterns", "analyze_code", "get_code_summary"] {
        let text = project.fails(tool, json!({"file_path": "conf.txt"}));
        assert!(!text.contains("hunter2secret"), "{text}");
    }
}

#[test]
fn navigation_impact_and_search_tools() {
    let project = Project::sample();
    project.write(
        "store/store_test.go",
        "package store\n\nimport \"testing\"\n\nfunc TestSave(t *testing.T) { _ = Save(\"ok\") }\n",
    );
    project.write("web/service.ts", "export class UserService {\n  async fetchUser(id: string): Promise<string> {\n    return id;\n  }\n}\n");

    let map = project.ok("get_repo_map", json!({"max_tokens": 2000}));
    contains_all(&map, &["store/store.go", "func Save(record string) error"]);
    let symbol = project.ok(
        "find_symbol",
        json!({"query": "UserService.fetchUser", "include_body": true}),
    );
    contains_all(&symbol, &["UserService.fetchUser", "return id;"]);
    let references = project.ok(
        "find_references",
        json!({"symbol": "Save", "file_path": "store/store.go"}),
    );
    contains_all(&references, &["main.go", "Test usages"]);
    let impact = project.ok(
        "analyze_impact",
        json!({"file_path": "store/store.go", "symbol": "Save"}),
    );
    contains_all(&impact, &["main.go", "store/store_test.go"]);
    let found = project.ok(
        "search_codebase",
        json!({"query": r"func\s+Save\(", "regex": true, "language": "go", "exclude": "*_test.go"}),
    );
    assert!(
        found.contains("store/store.go") && !found.contains("store_test.go"),
        "{found}"
    );
    project.fails(
        "search_codebase",
        json!({"query": "[unclosed", "regex": true}),
    );
    let context = project.ok(
        "get_task_context",
        json!({"task": "Save record", "exclude_tests": true}),
    );
    assert!(!context.contains("store_test.go"), "{context}");
}

#[test]
fn git_review_blame_and_hotspots() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    git(&root, &["init", "-q", "-b", "main"]);
    write_file(&root, "go.mod", "module example.com/app\n\ngo 1.23\n");
    write_file(
        &root,
        "store/store.go",
        "package store\n\nfunc Save(v string) error {\n\treturn nil\n}\n",
    );
    write_file(&root, "main.go", "package main\n\nimport \"example.com/app/store\"\n\nfunc main() { _ = store.Save(\"a\") }\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "initial commit"]);
    write_file(&root, "store/store.go", "package store\n\nfunc Save(v string) error {\n\tif v == \"\" {\n\t\treturn nil\n\t}\n\treturn nil\n}\n");
    let project = Project::open(dir, "", false);

    let review = project.ok("review_changes", json!({}));
    contains_all(
        &review,
        &[
            "store/store.go",
            "Save",
            "main.go",
            "external callers: 1 reference(s)",
        ],
    );
    let blame = project.ok(
        "get_git_blame",
        json!({"file_path": "main.go", "start_line": 1, "end_line": 5}),
    );
    contains_all(&blame, &["Dev", "initial commit"]);
    let hotspots = project.ok("get_code_hotspots", json!({"days": 30, "limit": 5}));
    contains_all(&hotspots, &["store/store.go"]);
    let brief = project.ok("get_harness_brief", json!({"max_tokens": 2000}));
    contains_all(&brief, &["Git branch: main"]);
    let sync = project.ok(
        "sync_after_edit",
        json!({"summary": "git auto-detect sync"}),
    );
    contains_all(&sync, &["store/store.go"]);
}

/// The project is a subdirectory of the repository and the changed file has a
/// non-ASCII name.
#[test]
fn changes_are_reported_in_a_subdirectory_project() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().to_path_buf();
    git(&repo, &["init", "-q"]);
    write_file(&repo, "app/go.mod", "module example.com/app\n\ngo 1.23\n");
    write_file(&repo, "app/café.go", "package app\n");
    write_file(&repo, "outside.go", "package outside\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "add"]);
    write_file(
        &repo,
        "app/café.go",
        "package app\n\nimport \"crypto/tls\"\n\nvar TLS = &tls.Config{InsecureSkipVerify: true}\n",
    );
    write_file(&repo, "outside.go", "package outside\n\nvar Changed = 1\n");
    let project = Project::open(dir, "app", false);

    let review = project.ok("review_changes", json!({}));
    assert!(
        review.contains("café.go") && !review.contains("outside.go"),
        "{review}"
    );
    let sync = project.ok("sync_after_edit", json!({"record_memory": false}));
    assert!(sync.contains("Touched files (1): café.go"), "{sync}");
    assert!(
        !sync.contains("Heuristic alerts in touched files: 0"),
        "{sync}"
    );
}

#[test]
fn removed_tools_say_what_to_use_instead() {
    let project = Project::sample();
    for name in [
        "estimate_tokens",
        "optimize_context",
        "get_project_info",
        "register_project",
    ] {
        assert!(!tool_names().contains(&name));
        let reply = project.fails(name, json!({}));
        assert!(reply.contains("removed in 3.0; "), "{reply}");
    }
    let unknown = project.fails("nope", json!({}));
    assert_eq!(unknown, "tool 'nope' not found: tool not found");
}

#[test]
fn a_detected_project_lists_its_workspaces() {
    let project = Project::sample();
    project.write("package.json", r#"{"workspaces": ["web", "api"]}"#);
    project.write("web/package.json", "{}");
    project.write("api/package.json", "{}");
    let found = project.ok("detect_monorepo", json!({}));
    contains_all(&found, &["Workspaces: ", "web", "api"]);
}

/// Drives the server as a client does: JSON-RPC messages over pipes.
#[test]
fn stdio_protocol() {
    let project = Project::sample();
    let (server_input, mut client_output) = std::io::pipe().unwrap();
    let (client_input, server_output) = std::io::pipe().unwrap();
    let (_stop_sender, stop) = unbounded::<()>();
    let runtime = project.runtime.clone();
    let server =
        thread::spawn(move || serve(&runtime, BufReader::new(server_input), server_output, &stop));
    let mut replies = BufReader::new(client_input).lines();
    let mut request = |id: u64, method: &str, params: Value| -> Value {
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(client_output, "{message}").unwrap();
        let reply: Value = serde_json::from_str(&replies.next().unwrap().unwrap()).unwrap();
        assert_eq!(reply["id"], id, "{reply}");
        reply["result"].clone()
    };

    let init = request(
        1,
        "initialize",
        json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}),
    );
    assert!(init["instructions"]
        .as_str()
        .unwrap()
        .contains("get_task_context"));
    assert_eq!(
        request(2, "tools/list", json!({}))["tools"]
            .as_array()
            .unwrap()
            .len(),
        36
    );
    let search = request(
        3,
        "tools/call",
        json!({"name": "search_codebase", "arguments": {"query": "Save"}}),
    );
    contains_all(
        search["content"][0]["text"].as_str().unwrap(),
        &["store/store.go"],
    );
    let resources = request(4, "resources/list", json!({}));
    assert_eq!(resources["resources"].as_array().unwrap().len(), 5);
    let prompts = request(5, "prompts/list", json!({}));
    assert_eq!(prompts["prompts"].as_array().unwrap().len(), 3);
    let prompt = request(
        6,
        "prompts/get",
        json!({"name": "safe-change-workflow", "arguments": {"file_path": "store/store.go", "symbol": "Save"}}),
    );
    assert_eq!(prompt["messages"].as_array().unwrap().len(), 1);
    for (id, uri) in (7..).zip(RESOURCE_URIS) {
        let read = request(id, "resources/read", json!({"uri": uri}));
        assert_eq!(read["contents"][0]["uri"], uri, "{read}");
    }

    drop(client_output);
    server.join().unwrap().unwrap();
}

/// End of input lets accepted calls finish; a stop request does not wait for
/// the input to end.
#[test]
fn shutdown() {
    let project = Project::sample();
    let calls: String = (0..50).map(|id| format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"index_project\"}}}}\n")).collect();
    let (client_input, server_output) = std::io::pipe().unwrap();
    let (_stop_sender, stop) = unbounded::<()>();
    let counted = thread::spawn(move || BufReader::new(client_input).lines().count());
    serve(
        &project.runtime,
        std::io::Cursor::new(calls),
        server_output,
        &stop,
    )
    .unwrap();
    assert_eq!(counted.join().unwrap(), 50);

    let (server_input, client_output) = std::io::pipe().unwrap();
    let (stop_sender, stop) = unbounded();
    stop_sender.send(()).unwrap();
    let asked = Instant::now();
    serve(
        &project.runtime,
        BufReader::new(server_input),
        std::io::sink(),
        &stop,
    )
    .unwrap();
    assert!(asked.elapsed() < Duration::from_secs(4));
    drop(client_output);
}

/// `find_references` and `review_changes` with a real gopls behind them, while
/// other tools keep answering.
#[test]
fn type_aware_references_end_to_end() {
    if Command::new("gopls").arg("version").output().is_err() {
        assert!(
            std::env::var_os("REQUIRE_LANGUAGE_SERVERS").is_none(),
            "gopls is needed"
        );
        return;
    }
    // gopls ignores directories whose name starts with a dot.
    let dir = tempfile::Builder::new().prefix("rq").tempdir().unwrap();
    let root = dir.path().to_path_buf();
    write_file(&root, "go.mod", "module example.com/app\n\ngo 1.22\n");
    write_file(
        &root,
        "a/a.go",
        "package a\n\ntype A struct{}\n\nfunc (A) Close() {}\n",
    );
    write_file(
        &root,
        "b/b.go",
        "package b\n\ntype B struct{}\n\nfunc (B) Close() {}\n\nfunc New[T any]() (v T) { return }\n",
    );
    // Only the type arguments tell what `b.New[b.B]()` is, so only gopls can.
    write_file(&root, "main.go", "package main\n\nimport (\n\t\"example.com/app/a\"\n\t\"example.com/app/b\"\n)\n\nfunc main() {\n\ta.A{}.Close()\n\tb.New[b.B]().Close()\n}\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "add"]);
    let project = Project::open(dir, "", true);

    let text = project.ok("find_references", json!({"symbol": "A.Close"}));
    contains_all(
        &text,
        &[
            "Type-aware results from gopls.",
            "main.go:9 ",
            "Matched by name only",
        ],
    );
    let text = project.ok("find_references", json!({"symbol": "Close"}));
    contains_all(&text, &["-> A.Close", "-> B.Close"]);

    project.write(
        "a/a.go",
        "package a\n\ntype A struct{}\n\nfunc (A) Close() {\n\tprintln()\n}\n",
    );
    let review = project.ok("review_changes", json!({}));
    contains_all(
        &review,
        &[
            "Type-aware results from gopls.",
            "external callers: 1 reference(s) outside changed files",
        ],
    );

    // The calls that can wait on a server do not hold up the rest.
    let input = concat!("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"find_references\",\"arguments\":{\"symbol\":\"A.Close\"}}}\n", "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"detect_monorepo\",\"arguments\":{}}}\n",);
    let (client_input, server_output) = std::io::pipe().unwrap();
    let (_stop_sender, stop) = unbounded::<()>();
    let replies = thread::spawn(move || {
        BufReader::new(client_input)
            .lines()
            .map(|line| line.unwrap())
            .collect::<Vec<_>>()
    });
    serve(
        &project.runtime,
        std::io::Cursor::new(input),
        server_output,
        &stop,
    )
    .unwrap();
    let replies = replies.join().unwrap();
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert!(
        replies[0].contains("\"id\":2"),
        "the quick call waited: {replies:?}"
    );
}

#[test]
fn the_core_tools_are_real_and_listed_alone() {
    let all: Vec<&str> = tools::listing().iter().map(|t| t.0).collect();
    assert!(tools::CORE_TOOLS.iter().all(|core| all.contains(core)));
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let names = |core_only| match protocol::receive(list.as_bytes(), core_only) {
        protocol::Action::Send(replies) => replies[0].encode().matches(r#""inputSchema""#).count(),
        _ => panic!("deferred"),
    };
    assert_eq!(names(false), 36);
    assert_eq!(names(true), tools::CORE_TOOLS.len());
}

/// A project whose files are committed, ready to be changed.
fn committed(files: &[(&str, &str)]) -> Project {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    for (path, content) in files {
        write_file(&root, path, content);
    }
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "initial"]);
    Project::open(dir, "", false)
}

impl Project {
    fn git(&self, args: &[&str]) {
        // Not `root`, which on Windows is a "\\?\" path that git cannot run in.
        git(self._dirs.0.path(), args);
    }

    fn remove(&self, rel: &str) {
        std::fs::remove_file(self.root.join(rel)).unwrap();
    }

    fn review(&self) -> String {
        self.ok("review_changes", json!({}))
    }

    fn sync(&self, files: &str) -> String {
        self.ok(
            "sync_after_edit",
            json!({"files": files, "record_memory": false}),
        )
    }
}

fn lacks(text: &str, unwanted: &[&str]) {
    for part in unwanted {
        assert!(!text.contains(part), "unexpected {part:?} in:\n{text}");
    }
}

#[test]
fn review_reads_untracked_files() {
    let project = committed(&[("a.py", "x = 1\n"), (".gitignore", "skip.py\n")]);
    project.write(
        "new.py",
        "import os\ndef f(x):\n    os.system(\"rm \" + x)\n",
    );
    project.write(
        "skip.py",
        "import os\ndef g(x):\n    os.system(\"rm \" + x)\n",
    );
    project.write(".env", "password = \"hunter2secret\"\n");
    let review = project.review();
    contains_all(
        &review,
        &[
            "new.py [added, +3/-0]",
            "[warning/security] new.py:3 CommandInjection",
        ],
    );
    lacks(&review, &["skip.py", ".env", "hunter2secret"]);
}

#[test]
fn review_reports_removed_and_renamed_definitions() {
    let project = committed(&[
        (
            "lib.py",
            "def area(w, h):\n    return w * h\n\ndef keep():\n    pass\n",
        ),
        ("main.py", "from lib import area, keep\nprint(area(1, 2))\n"),
        ("own.py", "def area():\n    pass\narea()\n"),
    ]);
    project.write(
        "lib.py",
        "def surface(w, h):\n    return w * h\n\ndef keep():\n    pass\n",
    );
    let review = project.review();
    contains_all(
        &review,
        &[
            "`area` removed; still referenced in main.py:1, main.py:2",
            "[warning/removed-symbol] lib.py `area` removed",
            "def surface(w, h)",
        ],
    );
    lacks(&review, &["own.py:", "def keep", "`keep`"]);

    // Moved, and the importer updated: nothing is left behind.
    project.write("geo.py", "def area(w, h):\n    return w * h\n");
    project.write(
        "main.py",
        "from lib import keep\nfrom geo import area\nprint(area(1, 2))\n",
    );
    lacks(&project.review(), &["still referenced"]);

    // Still offered under the old name.
    project.remove("geo.py");
    project.write("main.py", "from lib import area, keep\nprint(area(1, 2))\n");
    project.write(
        "lib.py",
        "def surface(w, h):\n    return w * h\n\narea = surface\n\ndef keep():\n    pass\n",
    );
    lacks(&project.review(), &["`area` removed"]);
}

#[test]
fn review_reports_removed_methods_and_package_functions() {
    let project = committed(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        (
            "store/a.go",
            "package store\n\nfunc Save() {}\n\nfunc helper() {}\n",
        ),
        ("store/b.go", "package store\n\nfunc use() { helper() }\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/app/store\"\n\nfunc main() { store.Save() }\n",
        ),
        (
            "web/cart.ts",
            "export class Cart {\n  total() { return 0; }\n  add() {}\n}\n",
        ),
        (
            "web/app.ts",
            "import { Cart } from './cart';\nnew Cart().total();\n",
        ),
        (
            "jobs.py",
            "class A:\n    def run(self):\n        return 1\n\n    def keep(self):\n        pass\n\nclass B:\n    pass\n\ndef _unused():\n    pass\n",
        ),
        ("start.py", "from jobs import A\nA().run()\n"),
    ]);
    // A method moved to another class is gone from the first.
    project.write(
        "jobs.py",
        "class A:\n    def keep(self):\n        pass\n\nclass B:\n    def run(self):\n        return 1\n",
    );
    let moved = project.review();
    contains_all(&moved, &["`A.run` removed; still referenced in start.py:2"]);
    lacks(&moved, &["_unused"]);
    project.write("web/cart.ts", "export class Cart {\n  add() {}\n}\n");
    project.remove("store/a.go");
    let review = project.review();
    contains_all(
        &review,
        &[
            "`Save` removed; still referenced in main.go:5",
            "`helper` removed; still referenced in store/b.go:3",
            "`Cart.total` removed; still referenced in web/app.ts:2",
        ],
    );
    // No import breaks while the package has another file.
    lacks(&review, &["Broken imports"]);
    let sync = project.sync("");
    contains_all(
        &sync,
        &["[warning/removed-symbol] store/a.go `helper` removed; still referenced in store/b.go:3"],
    );

    // Moved within the package.
    project.write(
        "store/c.go",
        "package store\n\nfunc Save() {}\n\nfunc helper() {}\n",
    );
    lacks(&project.review(), &["`Save` removed", "`helper` removed"]);
}

#[test]
fn deleted_files_leave_broken_imports() {
    let files: [(&str, &str); 6] = [
        ("util.js", "export function helper() {}\n"),
        (
            "app.js",
            "// start\nimport { helper } from './util';\nhelper();\n",
        ),
        ("app.test.js", "import './util';\n"),
        ("pkg/__init__.py", ""),
        ("pkg/mod.py", "def f():\n    pass\n"),
        ("run.py", "from pkg import mod\n"),
    ];
    let project = committed(&files);
    project.remove("util.js");
    project.remove("pkg/mod.py");
    for listed in ["", "util.js,pkg/mod.py"] {
        let sync = project.sync(listed);
        contains_all(
            &sync,
            &[
                "[warning/broken-import] app.js:2 imports util.js, which no longer exists",
                "[warning/broken-import] run.py:1 imports pkg/mod.py",
                "Affected test files: 1",
            ],
        );
        lacks(&sync, &["No issues detected"]);
    }
    let review = project.review();
    contains_all(
        &review,
        &[
            "app.js:2 still imports util.js",
            "[warning/broken-import] run.py:1 imports pkg/mod.py",
            "## Recommended Tests To Run",
        ],
    );

    // A committed deletion, reviewed as a range.
    project.git(&["commit", "-q", "-a", "-m", "delete"]);
    let range = project.ok("review_changes", json!({"from": "HEAD~1", "to": "HEAD"}));
    contains_all(&range, &["app.js:2 still imports util.js"]);
}

#[test]
fn renaming_a_file_breaks_its_old_imports() {
    let project = committed(&[
        ("util.js", "export function helper() {}\n"),
        ("app.js", "import { helper } from './util';\nhelper();\n"),
    ]);
    project.git(&["mv", "util.js", "tools.js"]);
    contains_all(
        &project.sync(""),
        &["[warning/broken-import] app.js:1 imports util.js"],
    );
    contains_all(
        &project.review(),
        &[
            "tools.js [renamed, +0/-0]",
            "app.js:1 still imports util.js",
        ],
    );
    // With the import updated there is nothing to report.
    project.write("app.js", "import { helper } from './tools';\nhelper();\n");
    lacks(&project.review(), &["still imports", "still referenced"]);
    contains_all(&project.sync(""), &["No issues detected"]);
}

#[test]
fn review_marks_only_the_changed_definitions() {
    let base = "def one():\n    return 1\ndef two():\n    return 2\ndef three():\n    return 3\n";
    let project = committed(&[("lib.py", base)]);
    let review = |content: &str| {
        project.write("lib.py", content);
        project.review()
    };
    let changed = review(&base.replace("return 2", "return 22"));
    contains_all(&changed, &["def two()"]);
    lacks(&changed, &["def one()", "def three()"]);

    // A whole function removed leaves its neighbours alone.
    let changed = review(&base.replace("def two():\n    return 2\n", ""));
    lacks(&changed, &["def one()", "def three()"]);

    // A removed last line and a removed decorator belong to their function.
    let decorated = "def one():\n    x = 1\n    return x\n@login\ndef two():\n    return 2\n";
    project.write("lib.py", decorated);
    project.git(&["commit", "-q", "-a", "-m", "decorate"]);
    let changed = review(&decorated.replace("    return x\n", ""));
    contains_all(&changed, &["def one()"]);
    lacks(&changed, &["def two()"]);
    let changed = review(&decorated.replace("@login\n", ""));
    contains_all(&changed, &["def two()"]);
    lacks(&changed, &["def one()"]);

    // Committed and edited with CRLF endings.
    let crlf = base.replace('\n', "\r\n");
    project.write("lib.py", &crlf);
    project.git(&["commit", "-q", "-a", "-m", "crlf"]);
    let changed = review(&crlf.replace("return 2", "return 22"));
    contains_all(&changed, &["def two()", "+1/-1"]);
    lacks(&changed, &["def one()", "def three()"]);
}

#[test]
fn renames_show_as_renames_in_git_tools() {
    let project = committed(&[("old.js", "export const a = 1;\nexport const b = 2;\n")]);
    project.git(&["mv", "old.js", "new.js"]);
    project.git(&["commit", "-q", "-m", "rename"]);
    contains_all(
        &project.ok("get_changed_files", json!({"commit_hash": "HEAD"})),
        &["(1):", "renamed: new.js"],
    );
    let hotspots = project.ok("get_code_hotspots", json!({}));
    contains_all(&hotspots, &["1. new.js", "churn: 2 commit(s), +2/-0 lines"]);
    lacks(&hotspots, &["old.js"]);
}

#[test]
fn review_of_a_branch_ignores_what_the_base_gained() {
    let project = committed(&[("base.js", "export const a = 1;\n")]);
    project.git(&["checkout", "-q", "-b", "feature"]);
    project.write("feature.js", "export const f = 1;\n");
    project.git(&["add", "-A"]);
    project.git(&["commit", "-q", "-m", "f"]);
    project.git(&["checkout", "-q", "main"]);
    project.write("mainonly.js", "export const m = 1;\n");
    project.git(&["add", "-A"]);
    project.git(&["commit", "-q", "-m", "m"]);
    let arguments = json!({"from": "main", "to": "feature"});
    let review = project.ok("review_changes", arguments.clone());
    contains_all(&review, &["Changed files: 1", "feature.js [added"]);
    lacks(&review, &["mainonly.js"]);
    contains_all(
        &project.ok("get_diff", arguments),
        &["mainonly.js", "deleted file mode"],
    );
}

#[test]
fn definitions_that_only_move_or_stop_parsing_are_not_called_removed() {
    let module =
        "export function one() {\n  return 1;\n}\nexport function two() {\n  return 2;\n}\n";
    let project = committed(&[
        ("a.js", module),
        ("b.js", "import { one, two } from './a';\none(); two();\n"),
        ("a/Repo.kt", "package a\nclass Repo\n"),
        (
            "b/S.kt",
            "package b\nimport a.Repo\nclass S { val r = Repo() }\n",
        ),
    ]);
    // A syntax error hides the definition from the parser.
    project.write("a.js", &module.replace("return 1", "return (1"));
    project.remove("a/Repo.kt");
    project.write("a/Models.kt", "package a\nclass Repo\n");
    lacks(&project.review(), &["removed;", "still imports"]);
    lacks(&project.sync(""), &["broken-import", "removed-symbol"]);

    // Commented out is removed.
    project.write(
        "a.js",
        "/*\nexport function one() {\n*/\nexport function two() {\n  return 2;\n}\n",
    );
    contains_all(
        &project.review(),
        &["`one` removed; still referenced in b.js:1, b.js:2"],
    );
}

#[test]
fn review_checks_the_callers_of_every_changed_symbol() {
    let module = |value: &str| -> String {
        (0..12)
            .map(|i| format!("def name{i}():\n    return {value}\n\n"))
            .collect()
    };
    let paths: Vec<String> = (0..30).map(|i| format!("p{i:02}.py")).collect();
    let original = module("1");
    let files: Vec<(&str, &str)> = paths.iter().map(|p| (&**p, &*original)).collect();
    let project = committed(&files);
    for path in &paths[..25] {
        project.write(path, &module("2"));
    }
    let review = project.review();
    lacks(&review, &["report truncated", "callers not checked"]);

    for path in &paths {
        project.write(path, &module("2"));
    }
    let review = project.review();
    lacks(&review, &["report truncated", "callers not checked"]);
    contains_all(&review, &["def name11()"]);
    contains_all(
        &project.ok("find_references", json!({"symbol": "name0", "limit": 1})),
        &["Definitions (30):"],
    );
}

#[test]
fn a_removed_definition_with_very_many_uses_keeps_every_file() {
    let calls = "area(1)\n".repeat(1500);
    let main = format!("from lib import area\n{calls}");
    let project = committed(&[
        ("lib.py", "def area(w):\n    return w\n"),
        ("main.py", &main),
        ("other.py", "from lib import area\narea(2)\n"),
    ]);
    project.write("lib.py", "");
    let review = project.review();
    // 1501 lines of main.py and two of other.py, six of them shown.
    contains_all(
        &review,
        &[
            "main.py:5, main.py:6 +1497 more",
            "  - main.py\n",
            "  - other.py\n",
        ],
    );
}

#[test]
fn long_free_text_is_shortened_and_the_reply_says_so() {
    let project = Project::sample();
    let words: String = (0..12_000).map(|i| format!("err{i} ")).collect();
    let task = format!("save record {words}");
    for (tool, argument) in [
        ("search_codebase", "query"),
        ("semantic_search", "query"),
        ("get_task_context", "task"),
    ] {
        let reply = project.ok(tool, json!({ argument: task }));
        contains_all(&reply, &["the query was long", "store/store.go"]);
        assert!(reply.len() < 5_000, "{tool}: {}", reply.len());
        lacks(
            &project.ok(tool, json!({argument: "save record"})),
            &["the query was long"],
        );
    }
    let name = "Save_".repeat(20_000);
    contains_all(
        &project.ok("find_symbol", json!({ "query": name })),
        &["only its first 256 bytes"],
    );
    lacks(
        &project.ok("find_symbol", json!({"query": "Save"})),
        &["bytes"],
    );
}

#[test]
fn a_prompt_passes_on_only_the_arguments_it_was_given() {
    let post_edit = |files: &'static str, summary: &'static str| {
        let argument = move |name: &str| match name {
            "files" => files,
            _ => summary,
        };
        super::prompts::render("post-edit-sync", argument)
            .unwrap()
            .1
    };
    contains_all(
        &post_edit("", ""),
        &["`sync_after_edit(summary=\"<one line on what you changed>\", record_memory=true, run_checks=true)`"],
    );
    contains_all(
        &post_edit("a.go", "done"),
        &["`sync_after_edit(files=\"a.go\", summary=\"done\", record_memory=true, run_checks=true)`"],
    );
}

#[test]
fn impact_lists_callers_by_hop_then_tests_then_what_only_imports() {
    let project = committed(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        ("store/store.go", "package store\n\nfunc Save() {}\n"),
        (
            "svc/svc.go",
            "package svc\n\nimport \"example.com/app/store\"\n\nfunc Put() { store.Save() }\n",
        ),
        (
            "api/api.go",
            "package api\n\nimport \"example.com/app/svc\"\n\nfunc Handle() { svc.Put() }\n",
        ),
        (
            "svc/svc_test.go",
            "package svc\n\nimport \"testing\"\n\nfunc TestPut(t *testing.T) { Put() }\n",
        ),
        (
            "api/api_test.go",
            "package api\n\nimport \"testing\"\n\nfunc TestHandle(t *testing.T) { Handle() }\n",
        ),
        (
            "store/other_test.go",
            "package store\n\nimport \"testing\"\n\nfunc TestNothing(t *testing.T) {}\n",
        ),
        (
            "idle/idle.go",
            "package idle\n\nimport \"example.com/app/store\"\n\nvar _ = store.Save\n",
        ),
    ]);
    let impact = project.ok(
        "analyze_impact",
        json!({"file_path": "store/store.go", "symbol": "Save", "depth": 3}),
    );
    let wanted = [
        "Risk level: MEDIUM: 3 functions outside tests call into it (2 other files call it directly), within 3 hops",
        "Calls into the change, hop 1 (2):\n  - idle/idle.go: top level:5\n  - svc/svc.go: Put:5\n",
        "Hop 2, calls into hop 1 (1):\n  - api/api.go: Handle:5 → Put\n",
        "Affected tests to run (2 files):\n  reach it through callers:\n  - api/api_test.go\n  - svc/svc_test.go\n",
        "Importing store/store.go, no call found (not counted above):\n  - tests by import or name: store/other_test.go\n",
    ];
    contains_all(&impact, &wanted);
    let mut at = 0;
    for part in wanted {
        let found = impact.find(part).unwrap();
        assert!(found >= at, "{part} is out of order in:\n{impact}");
        at = found;
    }

    // Reviewing a change to it recommends the test that reaches it.
    write_file(
        &project.root,
        "store/store.go",
        "package store\n\nfunc Save() {\n\tprintln()\n}\n",
    );
    let review = project.ok("review_changes", json!({}));
    // Within two hops: the test of the caller, not the one a hop further.
    contains_all(
        &review,
        &["Recommended Tests To Run (1)\n  - svc/svc_test.go"],
    );
    lacks(&review, &["other_test.go"]);
}

#[test]
fn replies_are_compact_by_default_and_complete_on_request() {
    let mut files: Vec<(String, String)> = vec![("hub.py".into(), "def hub():\n    pass\n".into())];
    for n in 0..60 {
        files.push((
            format!("m{n:02}.py"),
            format!("from hub import hub\n\ndef f{n}():\n    hub()\n"),
        ));
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let project = committed(&files);
    let about = json!({"file_path": "hub.py", "symbol": "hub"});
    let compact = project.ok("analyze_impact", about);
    contains_all(&compact, &["hop 1 (60)", "... +20 more files"]);
    lacks(&compact, &["m59.py: f59"]);
    let all = project.ok(
        "analyze_impact",
        json!({"file_path": "hub.py", "symbol": "hub", "limit": 1000}),
    );
    contains_all(&all, &["hop 1 (60)", "m59.py: f59"]);
    lacks(&all, &["more files"]);
}

#[test]
fn review_counts_every_caller_and_leaves_shared_name_notes_out() {
    let mut files: Vec<(String, String)> = vec![(
        "lib.py".into(),
        "def helper(x):\n    return x\n\n\nclass A:\n    def helper(self):\n        pass\n".into(),
    )];
    for n in 0..60 {
        files.push((
            format!("m{n:02}.py"),
            format!("from lib import helper\n\ndef use{n}():\n    helper({n})\n"),
        ));
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let project = committed(&files);
    project.write(
        "lib.py",
        "def helper(x, y=0):\n    return x\n\n\nclass A:\n    def helper(self):\n        pass\n",
    );
    let review = project.review();
    // An import and a call in each of the 60 files.
    contains_all(&review, &["external callers: 120 reference(s)"]);
    lacks(&review, &["definitions share the name"]);
}

#[test]
fn references_name_the_tests_that_reach_a_symbol_through_its_callers() {
    let project = committed(&[
        ("lib.py", "def inner():\n    pass\n\ndef lonely():\n    pass\n"),
        (
            "app.py",
            "from lib import inner\n\ndef outer():\n    inner()\n",
        ),
        (
            "test_app.py",
            "from app import outer\nfrom lib import lonely\n\ndef test_outer():\n    outer()\n    lonely()\n",
        ),
    ]);
    let called = project.ok("find_references", json!({"symbol": "inner"}));
    contains_all(
        &called,
        &["reach it only through these callers (1):\n  - test_app.py"],
    );
    // Only a test calls it, so there is nothing further to follow.
    let direct = project.ok("find_references", json!({"symbol": "lonely"}));
    lacks(&direct, &["through these callers"]);
}

#[test]
fn replies_say_when_a_budget_left_files_out() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "a.py", "def helper():\n    pass\n");
    write_file(dir.path(), "b.py", "from a import helper\n\nhelper()\n");
    write_file(dir.path(), "c.py", "from a import helper\n\nhelper()\n");
    let history = tempfile::tempdir().unwrap();
    let mut config = Config {
        project_path: dir.path().canonicalize().unwrap(),
        history_dir: Some(history.path().join("history")),
        refresh_interval: Some(Duration::ZERO),
        ..Config::default()
    };
    config.set_budget("max_files", "2").unwrap();
    let runtime = Runtime::new(&config).unwrap();
    let call = |tool: &str, arguments: Value| {
        let Value::Object(arguments) = arguments else {
            panic!("arguments must be an object");
        };
        runtime.call_tool(tool, &arguments).text
    };
    let note = "Note: the index is incomplete: 1 file left out (1 over max_files; such as c.py).";
    for (tool, arguments) in [
        ("find_references", json!({"symbol": "helper"})),
        ("find_symbol", json!({"query": "nothing_of_the_name"})),
        ("analyze_impact", json!({"file_path": "a.py"})),
        ("search_codebase", json!({"query": "helper", "limit": 1})),
        ("get_harness_brief", json!({})),
        ("review_changes", json!({})),
    ] {
        let text = call(tool, arguments);
        assert!(text.contains(note), "{tool}: {text}");
    }
    let text = call("index_project", json!({}));
    assert!(text.contains("Incomplete: 1 file left out"), "{text}");
    // A file's own analysis does not depend on the others.
    let text = call("detect_patterns", json!({"file_path": "a.py"}));
    assert!(!text.contains("incomplete"), "{text}");
    runtime.close().unwrap();
}

#[test]
fn calls_are_labelled_by_how_they_are_known() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "store.py",
        "class Store:\n    def save(self):\n        pass\n",
    );
    write_file(dir.path(), "use.py", "from store import Store\n\ndef typed(s: Store):\n    s.save()\n\ndef untyped(thing):\n    thing.save()\n\ndef outer():\n    typed(Store())\n\ndef further():\n    untyped(1)\n");
    write_file(dir.path(), "h.rb", "def helper\nend\n");
    write_file(dir.path(), "m.rb", "require_relative \"h\"\nhelper()\n");
    write_file(dir.path(), "alone.py", "def lonely():\n    pass\n");
    let project = Project::open(dir, "", false);
    let impact = project.ok(
        "analyze_impact",
        json!({"file_path": "store.py", "symbol": "Store.save"}),
    );
    // What calls the guess is no surer than the guess.
    for part in [
        "2 confirmed",
        "2 likely",
        "untyped:7?",
        "further:13?",
        "typed:4",
        "(? = likely",
    ] {
        assert!(impact.contains(part), "{part}: {impact}");
    }
    assert!(
        !impact.contains("typed:4?") && !impact.contains("outer:10?"),
        "{impact}"
    );
    let references = project.ok("find_references", json!({"symbol": "Store.save"}));
    assert!(references.contains("1 confirmed"), "{references}");
    assert!(references.contains("1 likely"), "{references}");
    // No types are read for Ruby.
    let ruby = project.ok(
        "analyze_impact",
        json!({"file_path": "h.rb", "symbol": "helper"}),
    );
    assert!(
        ruby.contains("0 confirmed") && ruby.contains("1 likely"),
        "{ruby}"
    );
    for (tool, arguments) in [
        (
            "analyze_impact",
            json!({"file_path": "alone.py", "symbol": "lonely"}),
        ),
        ("find_references", json!({"symbol": "lonely"})),
    ] {
        let text = project.ok(tool, arguments);
        assert!(text.contains("not proof that nothing"), "{tool}: {text}");
    }
}

#[test]
fn an_incomplete_index_does_not_make_a_symbol_safe() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "a.py", "def helper():\n    pass\n");
    write_file(dir.path(), "b.py", "from a import helper\n\nhelper()\n");
    let history = tempfile::tempdir().unwrap();
    let mut config = Config {
        project_path: dir.path().canonicalize().unwrap(),
        history_dir: Some(history.path().join("history")),
        ..Config::default()
    };
    config.set_budget("max_files", "1").unwrap();
    let runtime = Runtime::new(&config).unwrap();
    let Value::Object(arguments) = json!({"file_path": "a.py", "symbol": "helper"}) else {
        panic!("arguments must be an object");
    };
    let text = runtime.call_tool("analyze_impact", &arguments).text;
    assert!(text.contains("Risk level: UNKNOWN"), "{text}");
    assert!(
        text.contains("the index does not hold every file"),
        "{text}"
    );
    runtime.close().unwrap();
}

#[test]
fn a_symbol_is_followed_under_the_other_names_it_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_file(
        root,
        "d.ts",
        "export default function formatDate(x: number) { return x }\n",
    );
    write_file(
        root,
        "e.ts",
        "import fmt from './d';\nexport function g() { fmt(1) }\n",
    );
    write_file(root, "types.ts", "export class Big {\n  static create() { return new Big() }\n}\nconst bigType = Big.create;\nexport { bigType as bigint };\nexport let size: bigint = 0n;\n");
    write_file(
        root,
        "t.ts",
        "import * as z from './types';\nexport function h() { z.bigint() }\n",
    );
    write_file(
        root,
        "noop.js",
        "module.exports = function noopSet () { return 1 }\n",
    );
    write_file(
        root,
        "use.js",
        "const other = require('./noop')\nfunction a() { other() }\n",
    );
    write_file(root, "dec.py", "def wrap(f):\n    return f\n\n@wrap\ndef one():\n    pass\n\nclass C:\n    @property\n    def size(self):\n        return 1\n\n    @size.setter\n    def size(self, value):\n        pass\n");
    let project = Project::open(dir, "", false);
    for (symbol, wanted) in [
        ("formatDate", "[call in g, as fmt]"),
        ("Big.create", "[call in h, as bigint]"),
        ("noopSet", "[call in a, as other]"),
        ("wrap", "[call]: @wrap"),
    ] {
        let text = project.ok("find_references", json!({"symbol": symbol}));
        assert!(text.contains(wanted), "{symbol}: {text}");
    }
    // A name a file only exports is not one it can use: `bigint` there is the type.
    let text = project.ok("find_references", json!({"symbol": "Big.create"}));
    assert!(!text.contains("let size: bigint"), "{text}");
    let text = project.ok("find_references", json!({"symbol": "C.size"}));
    assert!(!text.contains("[call]: @size.setter"), "{text}");
}

#[test]
fn guesses_that_cannot_be_right_are_not_callers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_file(
        root,
        "A.java",
        "class A {\n  private void push(int x) {}\n  void go() {\n    push(1);\n  }\n}\n",
    );
    write_file(
        root,
        "B.java",
        "class B extends A {\n  private void push(Object x) {}\n}\n",
    );
    write_file(
        root,
        "m.ts",
        "export class Requests {\n  delete(id: number) {}\n  flushAll() {}\n}\n",
    );
    write_file(root, "u.ts", "import './m';\nexport function f(seen: any, other: any) {\n  seen.delete(1);\n  other.flushAll();\n}\n");
    let project = Project::open(dir, "", false);
    // A private method of a base class is not what a subclass overrides.
    let text = project.ok(
        "analyze_impact",
        json!({"file_path": "B.java", "symbol": "B.push"}),
    );
    assert!(!text.contains("A.go"), "{text}");
    // Every set has a `delete`; `flushAll` is the class's own.
    let text = project.ok(
        "analyze_impact",
        json!({"file_path": "m.ts", "symbol": "Requests.delete"}),
    );
    assert!(!text.contains("f:3"), "{text}");
    assert!(
        text.contains("1 lines use the name on a receiver of unknown type"),
        "{text}"
    );
    let text = project.ok(
        "analyze_impact",
        json!({"file_path": "m.ts", "symbol": "Requests.flushAll"}),
    );
    assert!(text.contains("f:4"), "{text}");
}

#[test]
fn call_sites_in_tests_are_counted_apart() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "a.py", "def helper():\n    pass\n");
    write_file(
        dir.path(),
        "b.py",
        "from a import helper\n\ndef use():\n    helper()\n",
    );
    write_file(
        dir.path(),
        "test_a.py",
        "from a import helper\n\ndef test_one():\n    helper()\n\ndef test_two():\n    helper()\n",
    );
    let project = Project::open(dir, "", false);
    let text = project.ok(
        "analyze_impact",
        json!({"file_path": "a.py", "symbol": "helper"}),
    );
    assert!(text.contains("Call sites: 1 confirmed"), "{text}");
    assert!(
        text.contains("0 likely (inferred from names); 2 more in tests"),
        "{text}"
    );
}
