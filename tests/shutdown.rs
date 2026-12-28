//! Stops the real server with signals while something would otherwise keep it
//! running: a client that does not read, a scan that does not end, and a
//! language server that does not exit.
#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    /// The project, and the home and temporary directories given to the server.
    root: tempfile::TempDir,
}

impl Server {
    /// Starts the server on a new project, with the scripts of `programs` ahead
    /// of the others on its `PATH`.
    fn start(args: &[&str], files: &[(&str, &str)], programs: &[(&str, String)]) -> Server {
        let root = tempfile::tempdir().unwrap();
        for dir in ["project", "home", "history", "tmp", "bin"] {
            fs::create_dir(root.path().join(dir)).unwrap();
        }
        for (name, content) in files {
            fs::write(root.path().join("project").join(name), content).unwrap();
        }
        for (name, script) in programs {
            let path = root.path().join("bin").join(name);
            let script = script.replace("@ROOT@", &root.path().display().to_string());
            fs::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // What a killed run would have left.
        let stale = root.path().join("tmp/repoquiver-lsp-1-2-3");
        fs::create_dir(&stale).unwrap();
        fs::write(stale.join(".owner"), "").unwrap();

        let mut path = OsString::from(root.path().join("bin"));
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let mut command = Command::new(env!("CARGO_BIN_EXE_repoquiver"));
        for name in ["PROJECT_PATH", "CONFIG_PATH", "WATCH", "REPOQUIVER_LSP"] {
            command.env_remove(name);
        }
        let child = command
            .args(args)
            .arg("--project")
            .arg(root.path().join("project"))
            .env("HOME", root.path().join("home"))
            .env("HISTORY_DIR", root.path().join("history"))
            .env("TMPDIR", root.path().join("tmp"))
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Server { child, root }
    }

    fn signal(&self, signal: libc::c_int) {
        // SAFETY: kill takes no pointers, and the child has not been waited for.
        unsafe { libc::kill(self.child.id() as libc::pid_t, signal) };
    }

    fn exit_within(&mut self, limit: Duration) -> ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                started.elapsed() < limit,
                "still running after {limit:?} at {}",
                self.root.path().display()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn request(id: usize, method: &str, params: &str) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\",\"params\":{params}}}\n")
}

fn wait_until(what: &str, ready: impl Fn() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(30), "no {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Whether the process still runs; a zombie does not.
fn running(pid: i32) -> bool {
    // SAFETY: signal 0 only checks for the process.
    let exists = unsafe { libc::kill(pid, 0) == 0 };
    let state = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let zombie = state
        .rsplit_once(") ")
        .is_some_and(|s| s.1.starts_with('Z'));
    exists && !zombie
}

#[test]
fn a_stop_ends_a_server_whose_output_is_not_read() {
    let mut server = Server::start(&[], &[("a.py", "def f():\n    pass\n")], &[]);
    let mut stdin = server.child.stdin.take().unwrap();
    let requests: String = (0..2_000)
        .map(|id| request(id, "tools/list", "{}"))
        .collect();
    // Blocks once the server stops reading; fails when it is gone.
    thread::spawn(move || stdin.write_all(requests.as_bytes()).map(|()| stdin));
    thread::sleep(Duration::from_secs(1));
    let stale = server.root.path().join("tmp/repoquiver-lsp-1-2-3");
    wait_until("removal of the stale directory", || !stale.exists());
    server.signal(libc::SIGTERM);
    assert!(server.exit_within(Duration::from_secs(10)).success());
}

#[test]
fn a_stop_does_not_wait_for_the_first_scan() {
    // A git that takes far longer than the test to list the files.
    // The server puts safety options in front of the subcommand.
    let git = "#!/bin/sh\n\
               while [ \"$1\" = --no-pager ] || [ \"$1\" = -c ]; do \
               [ \"$1\" = -c ] && shift; shift; done\n\
               case \"$1\" in\n  \
               rev-parse) echo true ;;\n  \
               ls-files) : > @ROOT@/listing; exec sleep 25 ;;\n  \
               *) exit 1 ;;\nesac\n";
    let mut server = Server::start(&[], &[("a.py", "")], &[("git", git.to_string())]);
    let listing = server.root.path().join("listing");
    wait_until("file listing", || listing.exists());
    // Answered while a resource read waits for the scan.
    let mut stdin = server.child.stdin.take().unwrap();
    let read = request(1, "resources/read", "{\"uri\":\"repoquiver://repo-map\"}");
    stdin
        .write_all((read + &request(2, "ping", "{}")).as_bytes())
        .unwrap();
    let mut reply = [0; 36];
    let mut stdout = server.child.stdout.take().unwrap();
    stdout.read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}");

    server.signal(libc::SIGTERM);
    server.exit_within(Duration::from_secs(12));
}

/// A language server that answers until asked for references, then neither
/// answers nor minds its input closing, and has a child of its own.
const STUBBORN_GOPLS: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys, time

def read():
    length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        if not line.strip():
            break
        name, value = line.split(b":", 1)
        if name.lower() == b"content-length":
            length = int(value)
    return json.loads(sys.stdin.buffer.read(length))

def send(message):
    body = json.dumps(dict(message, jsonrpc="2.0")).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()

while True:
    message = read()
    if message.get("method") == "initialize":
        send({"id": message["id"], "result": {}})
    elif message.get("method") == "textDocument/references":
        child = subprocess.Popen(["sleep", "60"])
        with open("@ROOT@/pids.new", "w") as log:
            log.write("%d %d" % (os.getpid(), child.pid))
        os.rename("@ROOT@/pids.new", "@ROOT@/pids")
        time.sleep(60)
"#;

#[test]
fn a_second_signal_takes_the_language_servers_along() {
    if Command::new("python3").arg("-V").output().is_err() {
        return;
    }
    let source = "package p\n\nfunc F() {}\n\nfunc G() { F() }\n";
    let mut server = Server::start(
        &["--lsp"],
        &[("a.go", source)],
        &[("gopls", STUBBORN_GOPLS.to_string())],
    );
    let mut stdin = server.child.stdin.take().unwrap();
    let call = "{\"name\":\"find_references\",\"arguments\":{\"symbol\":\"F\"}}";
    stdin
        .write_all(request(1, "tools/call", call).as_bytes())
        .unwrap();
    let log = server.root.path().join("pids");
    wait_until("language server query", || log.exists());
    let pids: Vec<i32> = fs::read_to_string(&log)
        .unwrap()
        .split(' ')
        .map(|pid| pid.parse().unwrap())
        .collect();
    assert!(pids.iter().all(|&pid| running(pid)));

    server.signal(libc::SIGTERM);
    thread::sleep(Duration::from_millis(100));
    server.signal(libc::SIGINT);
    let status = server.exit_within(Duration::from_secs(4));
    assert_eq!(status.code(), Some(128 + libc::SIGINT));
    wait_until("end of the language server and its child", || {
        pids.iter().all(|&pid| !running(pid))
    });
}
