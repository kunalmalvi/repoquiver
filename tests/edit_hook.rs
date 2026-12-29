//! `repoquiver sync --hook`, run as Claude Code runs it after an edit: what it
//! prints is all the agent is told.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

fn git(root: &Path, args: &[&str]) {
    let done = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {done:?}");
}

/// The standard output of the hook, given `input`.
fn hook(root: &Path, home: &Path, input: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_repoquiver"))
        .args(["sync", "--hook", "--project"])
        .arg(root)
        .env("HISTORY_DIR", home)
        .env("HOME", home)
        .env("APPDATA", home)
        .env("LOCALAPPDATA", home)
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
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success(), "{done:?}");
    String::from_utf8(done.stdout).unwrap()
}

fn edited(file: &Path) -> String {
    json!({"hook_event_name": "PostToolUse", "tool_name": "Edit",
           "tool_input": {"file_path": file}})
    .to_string()
}

#[test]
fn the_agent_is_told_what_an_edit_breaks_and_otherwise_nothing() {
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = project.path().canonicalize().unwrap();
    // Without the "\\?\" prefix, which Windows programs do not take.
    let root = Path::new(root.to_str().unwrap().trim_start_matches(r"\\?\"));
    let put = |rel: &str, text: &str| {
        let full = root.join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    };
    put(
        "src/charge.ts",
        "export function charge(id: string): string {\n  return id;\n}\nexport function refund(id: string): void {}\n",
    );
    put(
        "src/checkout.ts",
        "import { charge, refund } from './charge';\nexport const pay = () => { refund('a'); return charge('a'); };\n",
    );
    put(
        "tests/checkout.test.ts",
        "import { pay } from '../src/checkout';\npay();\n",
    );
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "add shop"]);
    let file = root.join("src/charge.ts");

    // A change of a body alone concerns no one else.
    put(
        "src/charge.ts",
        "export function charge(id: string): string {\n  return id + 1;\n}\nexport function refund(id: string): void {}\n",
    );
    assert_eq!(hook(root, home.path(), &edited(&file)), "");

    put(
        "src/charge.ts",
        "export function charge(id: string, cents: number): string {\n  return id + cents;\n}\n",
    );
    let reply: Value = serde_json::from_str(&hook(root, home.path(), &edited(&file))).unwrap();
    let output = &reply["hookSpecificOutput"];
    assert_eq!(output["hookEventName"], "PostToolUse");
    let note = output["additionalContext"].as_str().unwrap();
    for want in [
        "after your edit of src/charge.ts",
        "`refund` removed; still referenced in src/checkout.ts",
        "signature changed: export function charge(id: string, cents: number): string",
        "Tests to run: tests/checkout.test.ts",
    ] {
        assert!(note.contains(want), "no {want:?} in:\n{note}");
    }
    assert!(note.len() < 1_000, "{note}");

    // Nothing is said about input that names no file of the project.
    let outside = home.path().join("elsewhere.ts");
    for input in [
        String::new(),
        "not json".to_string(),
        "{}".to_string(),
        edited(&outside),
    ] {
        assert_eq!(hook(root, home.path(), &input), "", "{input}");
    }
}
