//! What tools answer when asked about something that is not there, or in the
//! forms an agent is likely to write.

use std::fs;
use std::path::Path;
use std::process::Command;

use repoquiver::config::Config;
use repoquiver::mcp::{Args, Runtime};
use serde_json::{json, Value};

fn write(root: &Path, name: &str, content: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, content).expect("write");
}

fn git(root: &Path, args: &[&str]) {
    let done = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(root)
        .output()
        .expect("git");
    assert!(done.status.success(), "git {args:?}: {done:?}");
}

struct Project {
    root: tempfile::TempDir,
    _history: tempfile::TempDir,
    runtime: Runtime,
}

impl Project {
    fn new() -> Project {
        let root = tempfile::tempdir().expect("temp dir");
        let history = tempfile::tempdir().expect("temp dir");
        write(root.path(), "src/pkg/app.py", "def run():\n    pass\n");
        write(root.path(), "README.md", "# readme\n");
        git(root.path(), &["init", "-q"]);
        git(root.path(), &["add", "-A"]);
        git(root.path(), &["commit", "-q", "-m", "add [draft] app"]);
        write(root.path(), "src/pkg/app.py", "def run():\n    return 1\n");
        git(
            root.path(),
            &["commit", "-q", "-a", "-m", "fix(app): return"],
        );
        let runtime = Runtime::new(&Config {
            project_path: root.path().to_path_buf(),
            history_dir: Some(history.path().to_path_buf()),
            watch: false,
            ..Config::default()
        })
        .expect("runtime");
        Project {
            root,
            _history: history,
            runtime,
        }
    }

    fn call(&self, tool: &str, arguments: Value) -> (bool, String) {
        let Value::Object(arguments) = arguments else {
            panic!("arguments of {tool}")
        };
        let reply = self.runtime.call_tool(tool, &Args::from(arguments));
        (reply.is_error, reply.text)
    }

    fn ok(&self, tool: &str, arguments: Value, part: &str) {
        let (failed, text) = self.call(tool, arguments);
        assert!(!failed && text.contains(part), "{tool}: {text}");
    }

    fn fails(&self, tool: &str, arguments: Value, part: &str) {
        let (failed, text) = self.call(tool, arguments);
        assert!(failed && text.contains(part), "{tool}: {text}");
    }
}

#[test]
fn a_file_that_is_not_indexed_is_explained() {
    let project = Project::new();
    for tool in ["analyze_impact", "get_file_context", "get_related_files"] {
        for (path, why) in [
            ("src", "It is a directory"),
            ("README.md", "only source files are indexed"),
            ("app.py", "Did you mean: src/pkg/app.py?"),
            ("pkg/app.py", "Did you mean: src/pkg/app.py?"),
        ] {
            project.fails(tool, json!({ "file_path": path }), why);
        }
    }
    project.fails(
        "get_task_context",
        json!({"file_path": "app.py"}),
        "Did you mean: src/pkg/app.py?",
    );
}

#[test]
fn commit_messages_are_searched_as_text() {
    let project = Project::new();
    project.ok("search_commits", json!({"query": "["}), "add [draft] app");
    project.ok("search_commits", json!({"query": "fix(app)"}), "return");
    project.ok(
        "search_commits",
        json!({"query": "a.p"}),
        "No commit messages",
    );
}

#[test]
fn a_range_may_be_written_as_one_revision() {
    let project = Project::new();
    project.ok("get_diff", json!({"from": "HEAD~1..HEAD"}), "+    return 1");
    project.ok("get_diff", json!({"to": "HEAD~1...HEAD"}), "+    return 1");
    project.ok(
        "review_changes",
        json!({"from": "HEAD~1..HEAD"}),
        "# Change Review (HEAD~1..HEAD)",
    );
    project.fails(
        "get_diff",
        json!({"from": "nope"}),
        "cannot resolve commit \"nope\": no such commit",
    );
}

/// As the tool says of `to`: "default WORKTREE for uncommitted changes".
#[test]
fn a_review_from_a_revision_includes_uncommitted_changes() {
    let project = Project::new();
    write(
        project.root.path(),
        "src/pkg/app.py",
        "def run():\n    return 2\n",
    );
    project.ok(
        "review_changes",
        json!({"from": "HEAD"}),
        "src/pkg/app.py [modified, +1/-1]",
    );
    project.ok("review_changes", json!({"from": "HEAD~1"}), "def run()");
}

#[test]
fn blame_says_why_there_is_nothing_to_show() {
    let project = Project::new();
    write(project.root.path(), "new.py", "x = 1\n");
    for (path, why) in [
        ("src", "is a directory"),
        ("new.py", "no committed history"),
        ("gone.py", "No such file: gone.py"),
    ] {
        project.fails("get_git_blame", json!({ "file_path": path }), why);
    }
    // Tracked, and deleted without a commit.
    fs::remove_file(project.root.path().join("src/pkg/app.py")).expect("remove");
    project.fails(
        "get_git_blame",
        json!({"file_path": "src/pkg/app.py"}),
        "No such file: src/pkg/app.py",
    );
}

#[test]
fn index_project_takes_a_file() {
    let project = Project::new();
    project.ok(
        "index_project",
        json!({"path": "src/pkg/app.py"}),
        "Indexed src/pkg in",
    );
}

#[test]
fn a_symbol_without_usages_says_so() {
    let project = Project::new();
    project.ok(
        "find_references",
        json!({"symbol": "run"}),
        "No usages found beyond the definition.",
    );
}

/// The compact forms still say everything.
#[test]
fn lists_name_each_directory_and_commit_once() {
    let project = Project::new();
    for name in ["a", "b", "c", "d"] {
        write(
            project.root.path(),
            &format!("src/pkg/{name}.py"),
            "from src.pkg import app\n\napp.run()\napp.run()\n",
        );
    }
    project.ok(
        "get_related_files",
        json!({"file_path": "src/pkg/app.py"}),
        "src/pkg/{a.py, b.py, c.py, d.py}",
    );
    project.ok(
        "find_references",
        json!({"symbol": "run"}),
        "  - src/pkg/a.py\n      3 [call]: app.run()\n      4 [call]: app.run()\n",
    );
    project.ok("get_project_graph", json!({}), "src/pkg/app.py 1/0/4\n");
    project.ok(
        "get_git_blame",
        json!({"file_path": "src/pkg/app.py"}),
        "1| def run():\n",
    );
    project.ok("get_commits", json!({}), " t: fix(app): return\n");
}

/// ` M` (not staged) and `M ` (staged) mean different things.
#[test]
fn the_first_changed_file_keeps_its_status_columns() {
    let project = Project::new();
    write(project.root.path(), "src/pkg/app.py", "x = 2\n");
    project.ok("get_git_info", json!({}), "\n   M src/pkg/app.py");
}
