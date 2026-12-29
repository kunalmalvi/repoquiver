//! `repoquiver sync --hook`, run as Claude Code runs it after an edit: what it
//! prints is all the agent is told.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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

/// What changes nothing for the users of a declaration is not reported, and a
/// file of another language that names it is not one of its users.
#[test]
fn edits_that_break_nothing_add_nothing() {
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = project.path().canonicalize().unwrap();
    let root = Path::new(root.to_str().unwrap().trim_start_matches(r"\\?\"));
    let put = |rel: &str, text: &str| fs::write(root.join(rel), text).unwrap();
    put(
        "limits.ts",
        "export const limit: number = 1;\nexport let sizes = [1];\nexport function join(a: string, b: string): string {\n  return a + b;\n}\n",
    );
    put(
        "use.ts",
        "import { limit, sizes, join } from './limits';\njoin(String(limit), String(sizes));\n",
    );
    put(
        "shop.py",
        "def price(a): return a + 1\nRATE = 1\n\n\ndef total(a):\n    return a\n",
    );
    put(
        "till.py",
        "from shop import price, total, RATE\ntotal(price(RATE))\n",
    );
    put("other.rb", "puts price(1), total(2), join(limit, 3)\n");
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "add shop"]);
    let note = |rel: &str| hook(root, home.path(), &edited(&root.join(rel)));

    // Values, and a layout with a trailing comma.
    put(
        "limits.ts",
        "export const limit: number = 2;\nexport let sizes = [2, 3];\nexport function join(\n  a: string,\n  b: string,\n): string {\n  return b + a;\n}\n",
    );
    assert_eq!(note("limits.ts"), "");
    // A body on the line of its function, and a value.
    put(
        "shop.py",
        "def price(a): return a + 2\nRATE = 2\n\n\ndef total(a):\n    return a\n",
    );
    assert_eq!(note("shop.py"), "");

    // A parameter is another matter, and only the Python file uses it.
    put(
        "shop.py",
        "def price(a, b): return a + b\nRATE = 2\n\n\ndef total(a):\n    return a\n",
    );
    let told = note("shop.py");
    assert!(
        told.contains("signature changed: def price(a, b)"),
        "{told}"
    );
    assert!(told.contains("till.py:"), "{told}");
    assert!(!told.contains("other.rb"), "{told}");
}

/// The server saves its index only every few seconds, so a hook beside it must
/// not take the saved copy for what the files hold now. Without a watcher the
/// copy stays as it was when the server started.
#[test]
fn edits_made_since_the_server_saved_its_index_are_seen() {
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = project.path().canonicalize().unwrap();
    let root = Path::new(root.to_str().unwrap().trim_start_matches(r"\\?\"));
    let put = |rel: &str, text: &str| fs::write(root.join(rel), text).unwrap();
    put(
        "charge.ts",
        "export function charge(): void {}\nexport function refund(): void {}\n",
    );
    put("old.ts", "import { refund } from './charge';\nrefund();\n");
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "add shop"]);
    let mut server = Command::new(env!("CARGO_BIN_EXE_repoquiver"))
        .arg("--project")
        .arg(root)
        .env("WATCH", "false")
        .env("HISTORY_DIR", home.path())
        .env("HOME", home.path())
        .env("APPDATA", home.path())
        .env("LOCALAPPDATA", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let saved = root.join(".repoquiver/index.bin");
    let started = Instant::now();
    while !saved.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "no index saved"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // One caller goes, another appears, and then the definition is removed.
    put("old.ts", "export const nothing = 1;\n");
    put("new.ts", "import { refund } from './charge';\nrefund();\n");
    put("charge.ts", "export function charge(): void {}\n");
    let told = hook(root, home.path(), &edited(&root.join("charge.ts")));
    drop(server.stdin.take());
    server.wait().unwrap();
    assert!(told.contains("new.ts:"), "{told}");
    assert!(!told.contains("old.ts"), "{told}");
}
