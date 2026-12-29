//! A server that has watched a project through many changes answers as one
//! started on it just now does.
//!
//! The long-running server never rescans on its own (`refresh_interval` is
//! off), so everything it knows afterwards came from the file watcher.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use repoquiver::config::Config;
use repoquiver::mcp::{Args, Runtime};
use repoquiver::watcher::FileWatcher;
use serde_json::{json, Value};

/// How long a change may take to reach the watcher on a busy machine.
const PATIENCE: Duration = Duration::from_secs(20);

/// A small repeatable generator: the test must not depend on luck.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((z ^ (z >> 31)) % n as u64).expect("below n")
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        (!items.is_empty()).then(|| &items[self.below(items.len())])
    }
}

fn write(root: &Path, name: &str, content: &str) {
    let path = root.join(name);
    retried(|| {
        fs::create_dir_all(path.parent().expect("parent"))?;
        fs::write(&path, content)
    });
}

/// Windows refuses some changes while the server reads a file they touch, which
/// it soon stops doing.
fn retried(change: impl Fn() -> std::io::Result<()>) {
    let started = Instant::now();
    while let Err(error) = change() {
        // Gone already: an earlier attempt got that far.
        if error.kind() == std::io::ErrorKind::NotFound {
            return;
        }
        assert!(started.elapsed() < PATIENCE, "{error}");
        thread::sleep(Duration::from_millis(20));
    }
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

fn source(language: &str, name: &str) -> String {
    match language {
        "py" => format!("def {name}():\n    pass\n"),
        "go" => format!(
            "package p\n\nimport \"example.com/app/pkg/b\"\n\nfunc {name}() {{ b.Run() }}\n"
        ),
        "ts" => format!("import {{ run }} from '@app/b';\nexport function {name}() {{ run(); }}\n"),
        _ => format!("const lib = require('./lib');\nfunction {name}() {{ lib(); }}\n"),
    }
}

fn project(root: &Path) {
    write(root, "go.mod", "module example.com/app\n");
    write(
        root,
        "tsconfig.json",
        r#"{"compilerOptions": {"paths": {"@app/*": ["web/*"]}}}"#,
    );
    write(root, "web/b.ts", "export function run() {}\n");
    write(root, "web/a.ts", &source("ts", "first"));
    write(root, "pkg/b/b.go", "package b\n\nfunc Run() {}\n");
    write(root, "pkg/a/a.go", &source("go", "First"));
    write(
        root,
        "app/main.py",
        "from app import util\n\nutil.helper()\n",
    );
    write(root, "app/util.py", "def helper():\n    pass\n");
    write(
        root,
        "lib/index.js",
        "module.exports = function lib() {};\n",
    );
    write(root, "lib/use.js", &source("js", "use"));
    write(root, "lib/.hidden.js", "function hidden() {}\n");
}

/// The source files of the project, as paths from its root.
fn files(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).expect("read_dir").flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" || name == ".repoquiver" || name.starts_with("nested") {
                continue;
            }
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(path);
            } else if [".py", ".go", ".ts", ".js"]
                .iter()
                .any(|ext| name.ends_with(ext))
            {
                let below = path.strip_prefix(root).expect("below the root");
                found.push(below.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    found.sort();
    found
}

fn directories(root: &Path) -> Vec<String> {
    let mut found: Vec<String> = files(root)
        .iter()
        .filter_map(|file| file.rsplit_once('/').map(|(dir, _)| dir.to_string()))
        .collect();
    found.dedup();
    found
}

/// Makes one random change and says which.
fn change(root: &Path, random: &mut Random, number: usize) -> String {
    let all = files(root);
    let dirs = directories(root);
    let file = random.pick(&all).cloned();
    let dir = random.pick(&dirs).cloned().unwrap_or_else(|| "lib".into());
    let language = ["py", "go", "ts", "js"][random.below(4)];
    let fresh = format!("{dir}/new{number}.{language}");
    let body = source(language, &format!("made{number}"));
    let at = |name: &str| root.join(name);
    match random.below(16) {
        0 => {
            write(root, &fresh, &body);
            format!("create {fresh}")
        }
        1 => {
            let deep = format!("{dir}/more{number}/deeper/new.{language}");
            write(root, &deep, &body);
            format!("create {deep}")
        }
        2 => {
            let Some(file) = file else {
                return String::new();
            };
            let mut text = fs::read_to_string(at(&file)).expect("read");
            text.push_str(&format!("\n// {number}\n{body}"));
            write(root, &file, &text);
            format!("append {file}")
        }
        3 => {
            let Some(file) = file else {
                return String::new();
            };
            retried(|| fs::remove_file(at(&file)));
            format!("delete {file}")
        }
        4 => {
            let Some(file) = file else {
                return String::new();
            };
            let ext = file.rsplit('.').next().expect("extension");
            let new = format!("{dir}/moved{number}.{ext}");
            retried(|| fs::rename(at(&file), at(&new)));
            format!("rename {file} {new}")
        }
        5 => {
            // Names that an editor might give its temporary files.
            let suffix = [".bak", "~", ".tmp", "_old"][random.below(4)];
            let new = format!("{dir}{number}{suffix}");
            retried(|| fs::rename(at(&dir), at(&new)));
            format!("rename dir {dir} {new}")
        }
        6 => {
            let new = format!("{dir}_was{number}");
            retried(|| fs::rename(at(&dir), at(&new)));
            write(root, &format!("{dir}/again.{language}"), &body);
            format!("rename dir {dir} {new} and reuse the name")
        }
        7 => {
            if all.len() < 6 {
                return String::new();
            }
            retried(|| fs::remove_dir_all(at(&dir)));
            format!("delete dir {dir}")
        }
        8 => {
            let Some(file) = file else {
                return String::new();
            };
            retried(|| fs::remove_file(at(&file)));
            write(root, &format!("{file}/inside{number}.{language}"), &body);
            format!("replace {file} with a directory")
        }
        9 => {
            let hidden = format!("{dir}/.hidden{}.{language}", random.below(3));
            write(root, &hidden, &body);
            format!("write {hidden}")
        }
        10 => {
            let Some(file) = file else {
                return String::new();
            };
            for round in 0..20 {
                write(root, &file, &format!("{body}// {round:04}\n"));
            }
            format!("rewrite {file} many times")
        }
        11 => {
            let Some(file) = file else {
                return String::new();
            };
            let temporary = format!("{file}.tmp");
            write(root, &temporary, &body);
            retried(|| fs::rename(at(&temporary), at(&file)));
            format!("save {file} atomically")
        }
        12 => {
            let module = ["example.com/app", "example.com/other"][random.below(2)];
            write(root, "go.mod", &format!("module {module}\n"));
            format!("set go.mod to {module}")
        }
        13 => {
            let target = ["web/*", "lib/*"][random.below(2)];
            let config = json!({"compilerOptions": {"paths": {"@app/*": [target]}}});
            write(root, "tsconfig.json", &config.to_string());
            format!("point @app at {target}")
        }
        14 => {
            let ignored = if random.below(2) == 0 {
                format!("/{dir}/\n")
            } else {
                String::new()
            };
            write(root, ".gitignore", &ignored);
            format!("ignore {ignored:?}")
        }
        _ => {
            // Its files are not the project's, though they lie inside it.
            let nested = root.join(format!("nested{number}"));
            fs::create_dir_all(&nested).expect("mkdir");
            git(&nested, &["init", "-q"]);
            write(&nested, &format!("theirs.{language}"), &body);
            format!("create a repository in nested{number}")
        }
    }
}

fn runtime(root: &Path, history: &Path) -> Runtime {
    Runtime::new(&Config {
        project_path: root.to_path_buf(),
        history_dir: Some(history.to_path_buf()),
        watch: false,
        refresh_interval: None,
        ..Config::default()
    })
    .expect("runtime")
}

fn call(runtime: &Runtime, tool: &str, arguments: Value) -> String {
    let Value::Object(arguments) = arguments else {
        panic!("arguments of {tool}")
    };
    let reply = runtime.call_tool(tool, &Args::from(arguments));
    // Where the index is kept differs: only one server can hold it.
    reply
        .text
        .lines()
        .filter(|line| !line.starts_with("Persistence:") && !line.starts_with("Last full scan:"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn answers(runtime: &Runtime, root: &Path) -> String {
    let mut out = String::new();
    let mut ask = |tool: &str, arguments: Value| {
        out.push_str(&format!("## {tool} {arguments}\n"));
        out.push_str(&call(runtime, tool, arguments));
        out.push('\n');
    };
    ask("get_project_graph", json!({"limit": 2000}));
    ask("get_token_stats", json!({}));
    for file in files(root).iter().take(8) {
        ask(
            "get_file_context",
            json!({"file_path": file, "context_type": "dependencies"}),
        );
    }
    for name in ["First", "first", "helper", "hidden"] {
        ask("find_symbol", json!({"query": name}));
    }
    ask("search_codebase", json!({"query": "made"}));
    ask("find_references", json!({"symbol": "run"}));
    out
}

/// Runs `rounds` of changes against one long-running server.
fn check(seed: u64, rounds: usize) {
    let dir = tempfile::tempdir().expect("temp dir");
    let history = tempfile::tempdir().expect("temp dir");
    let root = dir.path().to_path_buf();
    project(&root);
    git(&root, &["init", "-q"]);

    let server = runtime(&root, history.path());
    let watcher = FileWatcher::new(server.indexer()).expect("watcher");
    // As the server does: the path with its links resolved.
    watcher.start(&server.config().project_path).expect("watch");
    call(&server, "get_token_stats", json!({}));

    let mut random = Random(seed);
    let mut number = 0;
    for round in 0..rounds {
        let changes: Vec<String> = (0..1 + random.below(4))
            .map(|_| {
                number += 1;
                change(&root, &mut random, number)
            })
            .collect();
        let started = Instant::now();
        loop {
            let want = answers(&runtime(&root, history.path()), &root);
            let got = answers(&server, &root);
            if got == want {
                break;
            }
            let differs = got
                .lines()
                .zip(want.lines())
                .find(|(got, want)| got != want);
            assert!(
                started.elapsed() < PATIENCE,
                "seed {seed}, round {round}, after {changes:#?}\nfirst differing line \
                 (long-running, fresh): {differs:?}\n--- long-running\n{got}\n--- fresh\n{want}"
            );
            thread::sleep(Duration::from_millis(100));
        }
    }
    watcher.close().expect("close");
}

#[test]
fn a_watching_server_answers_like_a_new_one() {
    check(1, 12);
    check(2, 12);
}

#[test]
fn a_watching_server_answers_like_a_new_one_after_more_changes() {
    check(3, 12);
    check(5, 12);
}

#[test]
fn changes_that_no_file_event_reports_are_seen() {
    let dir = tempfile::tempdir().expect("temp dir");
    let history = tempfile::tempdir().expect("temp dir");
    let root = dir.path().to_path_buf();
    project(&root);
    // Not watched: it is hidden.
    let base = |target: &str| {
        let config = json!({"compilerOptions": {"baseUrl": "..", "paths": {"@app/*": [target]}}});
        write(&root, ".config/base.json", &config.to_string());
    };
    base("web/*");
    write(
        &root,
        "tsconfig.json",
        r#"{"extends": "./.config/base.json"}"#,
    );
    write(&root, ".gitignore", "gen/\n");
    write(&root, "gen/out.py", "def generated_thing():\n    pass\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "-A"]);

    let server = runtime(&root, history.path());
    let watcher = FileWatcher::new(server.indexer()).expect("watcher");
    watcher.start(&server.config().project_path).expect("watch");
    let found = || call(&server, "find_symbol", json!({"query": "generated_thing"}));
    let imports = || {
        let query = json!({"file_path": "web/a.ts", "context_type": "dependencies"});
        call(&server, "get_file_context", query)
    };
    assert!(!found().contains("gen/out.py"), "{}", found());
    assert!(imports().contains("web/b.ts"), "{}", imports());

    git(&root, &["add", "-f", "gen/out.py"]);
    assert!(found().contains("gen/out.py"), "{}", found());
    git(&root, &["rm", "-q", "--cached", "gen/out.py"]);
    assert!(!found().contains("gen/out.py"), "{}", found());
    // Git may keep its index in place and only rewrite it, as `status` does.
    git(&root, &["status"]);
    assert!(!found().contains("gen/out.py"), "{}", found());

    write(&root, "lib/b.ts", "export function run() {}\n");
    base("lib/*");
    assert!(imports().contains("lib/b.ts"), "{}", imports());
    watcher.close().expect("close");
}
