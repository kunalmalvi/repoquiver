//! What a run leaves for the next one, and what happens when it cannot: the
//! server without a data directory, and the sync hook beside a server.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use repoquiver::config::Config;
use repoquiver::indexer::Indexer;
use repoquiver::mcp::{Args, Runtime};
use repoquiver::storage::DiskStorage;
use serde_json::{json, Value};

fn write(root: &Path, name: &str, content: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Runs the program on `project` with `input`, apart from the user's own files.
fn repoquiver(args: &[&str], project: &Path, history: &Path, input: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_repoquiver"));
    for name in ["PROJECT_PATH", "CONFIG_PATH", "WATCH", "REPOQUIVER_LSP"] {
        command.env_remove(name);
    }
    let mut child = command
        .args(args)
        .arg("--project")
        .arg(project)
        .env("HISTORY_DIR", history)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn a_server_that_can_store_nothing_still_serves_and_says_so() {
    let project = tempfile::tempdir().unwrap();
    let history = tempfile::tempdir().unwrap();
    write(project.path(), "a.py", "x = 1\n");
    write(project.path(), ".repoquiver", "not a directory\n");

    let call = |id: u32, name: &str, arguments: Value| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": name, "arguments": arguments}})
    };
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "t", "version": "1"}}});
    let input: String = [
        initialize,
        call(2, "create_session", json!({})),
        call(3, "list_sessions", json!({})),
        call(4, "get_harness_brief", json!({})),
        call(5, "index_project", json!({})),
    ]
    .iter()
    .map(|message| format!("{message}\n"))
    .collect();
    let output = repoquiver(&["--watch=false"], project.path(), history.path(), &input);
    assert!(output.status.success(), "{output:?}");
    let replies: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let text = |id: u32| {
        let reply = replies.iter().find(|r| r["id"] == id);
        let reply = reply.unwrap_or_else(|| panic!("no reply {id}: {replies:?}"));
        assert_ne!(reply["result"]["isError"], true, "{reply}");
        reply["result"].to_string()
    };
    assert!(text(1).contains("serverInfo"));
    assert!(text(2).contains("NOT saved to disk"), "{}", text(2));
    assert!(text(3).contains("1 sessions"), "{}", text(3));
    assert!(text(3).contains("NOT saved to disk"), "{}", text(3));
    assert!(text(4).contains("DEGRADED memory-only"), "{}", text(4));
    assert!(text(4).contains("Sessions: NOT saved"), "{}", text(4));
    assert!(text(5).contains("not saved to disk"), "{}", text(5));

    let doctor = repoquiver(&["doctor", "--json"], project.path(), history.path(), "");
    assert!(doctor.status.success(), "{doctor:?}");
    let report: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(report["sessionsPersistent"], false, "{report}");
    assert_eq!(report["storagePersistent"], false, "{report}");
    assert_eq!(
        fs::read_to_string(project.path().join(".repoquiver")).unwrap(),
        "not a directory\n"
    );
}

#[test]
fn a_sync_beside_a_server_does_not_index_the_project_again() {
    let project = tempfile::tempdir().unwrap();
    let history = tempfile::tempdir().unwrap();
    let root = project.path();
    write(root, "lib/core.py", "def pay(x):\n    return x\n");
    write(
        root,
        "tests/test_core.py",
        "from lib.core import pay\n\ndef test_pay():\n    assert pay(1) == 1\n",
    );
    let config = Config {
        project_path: root.to_path_buf(),
        history_dir: Some(history.path().to_path_buf()),
        watch: false,
        ..Config::default()
    };
    let sync = || {
        let runtime = Runtime::new_beside_server(&config).unwrap();
        let args = Args::from_iter([("files".to_string(), "lib/core.py".into())]);
        let result = runtime.call_tool("sync_after_edit", &args);
        assert!(!result.is_error, "{}", result.text);
        runtime.close().unwrap();
        result.text
    };

    // A server that holds the index but has saved nothing yet.
    let holder = DiskStorage::open(root, Some(history.path())).unwrap();
    let text = sync();
    assert!(text.contains("it has saved nothing yet"), "{text}");
    assert!(!text.contains("Affected test files"), "{text}");
    assert!(!root.join(".repoquiver/index.bin").exists());
    assert!(text.contains("Session memory updated"), "{text}");
    drop(holder);

    let indexer = Indexer::new_indexer(&config).unwrap();
    indexer.index("").unwrap();
    indexer.close().unwrap();
    let saved = fs::read(root.join(".repoquiver/index.bin")).unwrap();

    let holder = DiskStorage::open(root, Some(history.path())).unwrap();
    // One edit the sync is told about, and a file it is not, which may have
    // been written since the holder last saved: both are read.
    write(
        root,
        "lib/core.py",
        "def pay(x):\n    return x\n\ndef refund(x):\n    return -x\n",
    );
    write(root, "lib/other.py", "def other():\n    pass\n");
    let text = sync();
    assert!(text.contains("its saved copy"), "{text}");
    assert!(text.contains("(3 files)"), "{text}");
    assert!(text.contains("tests/test_core.py"), "{text}");
    assert_eq!(
        fs::read(root.join(".repoquiver/index.bin")).unwrap(),
        saved,
        "only the holder saves"
    );
    drop(holder);

    // With no server, the sync indexes the project itself and saves it.
    let text = sync();
    assert!(text.contains("Index updated: 3 files indexed"), "{text}");
    assert_ne!(fs::read(root.join(".repoquiver/index.bin")).unwrap(), saved);
}
