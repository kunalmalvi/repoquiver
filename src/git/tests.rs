use std::fs;
use std::time::SystemTime;

use super::*;

/// A repository with its identity set per command, so tests never touch global
/// git configuration.
struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    fn new() -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args([
                "-c",
                "user.name=Test User",
                "-c",
                "user.email=test@example.com",
            ])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.root())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.root().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn analyzer(&self) -> GitAnalyzer {
        GitAnalyzer::new(self.root()).unwrap()
    }
}

#[test]
fn commits_and_history() {
    let repo = Repo::new();
    repo.write("a.go", "package a\n");
    repo.commit("first | with a pipe");
    repo.write("a.go", "package a\n\nfunc A() {}\n");
    repo.write("b.go", "package a\n");
    let head = repo.commit("second");

    let analyzer = repo.analyzer();
    let commits = analyzer.get_commits(10).unwrap();
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0].hash, head);
    assert_eq!(commits[0].author, "Test User");
    assert_eq!(commits[0].email, "test@example.com");
    assert_eq!(commits[1].message, "first | with a pipe");
    assert!(commits[0].files.is_empty());
    let history = analyzer.get_file_history("a.go", 10).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].files, ["a.go"]);
    assert_eq!(analyzer.search_commits("PIPE", 10).unwrap().len(), 1);
    assert_eq!(analyzer.get_recent_changes(0).unwrap().len(), 2);
    assert_eq!(analyzer.get_contributors().unwrap()["Test User"], 2);
    let error = analyzer.search_commits("  ", 10).unwrap_err().to_string();
    assert_eq!(error, "search query is required");
}

#[test]
fn repo_info_staged_changes_and_blame() {
    let repo = Repo::new();
    repo.write("a.go", "package a\n");
    repo.commit("root");
    repo.git(&["branch", "other"]);
    repo.git(&["remote", "add", "origin", "https://example.invalid/x.git"]);
    repo.write("b.go", "package a\n");
    repo.git(&["add", "b.go"]);
    let analyzer = repo.analyzer();

    let info = analyzer.get_repo_info().unwrap();
    assert_eq!(info.active_branch, "main");
    assert_eq!(info.remotes, ["origin"]);
    assert_eq!(
        info.branches,
        [
            Branch {
                name: "main".into(),
                is_active: true
            },
            Branch {
                name: "other".into(),
                is_active: false
            },
        ]
    );
    assert_eq!(
        Path::new(&info.root),
        fs::canonicalize(repo.root()).unwrap()
    );
    assert!(analyzer.get_staged_changes().unwrap().contains("b.go"));
    assert_eq!(analyzer.get_current_changes().unwrap(), "A  b.go");
    assert!(analyzer
        .get_blame("a.go")
        .unwrap()
        .contains("author Test User"));
}

#[test]
fn changed_files_including_short_hash_and_merge() {
    let repo = Repo::new();
    repo.write("base.go", "package a\n");
    let root = repo.commit("root");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("feature.go", "package a\n");
    repo.commit("feature work");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("main_only.go", "package a\n");
    repo.commit("main work");
    repo.git(&["merge", "-q", "--no-ff", "-m", "merge feature", "feature"]);

    let analyzer = repo.analyzer();
    let changes = analyzer.get_changed_files(&root[..7]).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        (changes[0].file.as_str(), changes[0].kind.as_str()),
        ("base.go", "added")
    );
    let merged = analyzer.get_changed_files("HEAD").unwrap();
    assert_eq!(
        merged.len(),
        1,
        "a merge must list what it brought in: {merged:?}"
    );
    assert_eq!(merged[0].file, "feature.go");
}

#[test]
fn diff_modes() {
    let repo = Repo::new();
    repo.write("a.go", "package a\n");
    repo.write("b.go", "package b\n");
    repo.commit("root");
    repo.write("a.go", "package a\n\n// changed in commit\n");
    repo.commit("edit a");
    repo.write("b.go", "package b\n\n// uncommitted\n");
    let analyzer = repo.analyzer();

    let last = analyzer.get_diff("", "", &[]).unwrap();
    assert!(
        last.contains("changed in commit") && !last.contains("uncommitted"),
        "{last}"
    );
    assert!(last.starts_with("diff --git a/a.go b/a.go"), "{last}");
    for to in [WORKING_TREE, "working", "worktree"] {
        let working = analyzer.get_diff("", to, &[]).unwrap();
        assert!(working.contains("uncommitted"), "{working}");
    }
    let scoped = analyzer
        .get_diff("HEAD~1", WORKING_TREE, &["a.go"])
        .unwrap();
    assert!(
        !scoped.contains("uncommitted") && scoped.contains("changed in commit"),
        "{scoped}"
    );
    let root = analyzer.get_diff("", "HEAD~1", &[]).unwrap();
    assert!(root.contains("package a"), "{root}");
}

#[test]
fn rejects_option_injection_and_escapes() {
    let repo = Repo::new();
    repo.write("a.go", "package a\n");
    repo.commit("root");
    let analyzer = repo.analyzer();
    let message = |error: anyhow::Error| error.to_string();

    assert_eq!(
        message(analyzer.get_diff("--output=x", "HEAD", &[]).unwrap_err()),
        "invalid commit reference: --output=x"
    );
    assert_eq!(
        message(analyzer.get_changed_files("--help").unwrap_err()),
        "invalid commit reference: --help"
    );
    assert_eq!(
        message(analyzer.get_changed_files("").unwrap_err()),
        "commit reference is required"
    );
    let unknown = message(analyzer.get_changed_files("nope").unwrap_err());
    assert_eq!(
        unknown,
        "cannot resolve commit \"nope\": git command failed: fatal: Needed a single revision"
    );
    assert_eq!(
        message(analyzer.get_file_history("../outside.go", 5).unwrap_err()),
        "file path must stay within the repository"
    );
    assert_eq!(
        message(analyzer.get_diff("", "HEAD", &["/etc/passwd"]).unwrap_err()),
        "file path must be relative to the repository"
    );
    assert_eq!(
        message(analyzer.get_blame("-x").unwrap_err()),
        "file path must not start with '-'"
    );
    assert_eq!(
        message(analyzer.get_blame(" ").unwrap_err()),
        "file path is required"
    );
}

#[test]
fn parse_name_status_handles_renames() {
    let changes = parse_name_status("M\0a.go\0R100\0old.go\0new.go\0D\0gone.go\0");
    let parsed: Vec<(&str, &str)> = changes
        .iter()
        .map(|c| (c.kind.as_str(), c.file.as_str()))
        .collect();
    assert_eq!(
        parsed,
        [
            ("modified", "a.go"),
            ("renamed", "new.go"),
            ("deleted", "gone.go")
        ]
    );
}

#[test]
fn parses_porcelain_status_with_renames_and_headers() {
    let status = parse_porcelain_status(
        "## main...origin/main [ahead 1]\0R  sub/new\0sub/old\0 M sub/m\0MM sub/m\0?? other\0!! sub/i\0x\0",
        "sub/",
    );
    assert_eq!(status.branch, "main");
    assert_eq!(status.modified, ["new", "m"]);
    assert!(status.untracked.is_empty() && status.added.is_empty());
    assert_eq!(
        parse_porcelain_status("## No commits yet on trunk\0", "").branch,
        "trunk"
    );
}

#[test]
fn not_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    // A damaged .git file stops discovery even if a parent is a repository.
    fs::write(dir.path().join(".git"), "gitdir: missing\n").unwrap();
    let error = GitAnalyzer::new(dir.path()).err().unwrap().to_string();
    assert!(
        error.starts_with("not a git repository: git command failed: "),
        "{error}"
    );
}

#[test]
fn slow_commands_are_stopped() {
    let repo = Repo::new();
    let started = Instant::now();
    let error = run_git_within(
        Duration::from_millis(200),
        repo.root(),
        ["-c", "alias.slow=!sleep 5", "slow"],
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "git command timed out after 200ms");
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn blame_co_change_churn_and_hunks() {
    let repo = Repo::new();
    let source = |name: &str, value: u32| {
        format!("package a\n\nfunc {name}() int {{\n\treturn {value}\n}}\n")
    };
    repo.write("a.go", &source("One", 1));
    repo.write("b.go", &source("Two", 2));
    repo.commit("initial");
    repo.write("a.go", &source("One", 10));
    repo.write("b.go", &source("Two", 20));
    repo.commit("update both 1");
    repo.write("a.go", &source("One", 100));
    repo.write("b.go", &source("Two", 200));
    repo.commit("update both 2");
    repo.write("a.go", &source("One", 999));
    let analyzer = repo.analyzer();

    let blame = analyzer.get_blame_lines("b.go", 1, 5).unwrap();
    assert_eq!(blame.len(), 5);
    assert_eq!(blame[0].author, "Test User");
    assert_eq!(blame[3].summary, "update both 2");
    assert_eq!(blame[3].code, "\treturn 200");
    assert_eq!(blame[3].line, 4);
    assert!(blame[3].date.is_some());
    assert_eq!(analyzer.get_blame_lines("b.go", 2, 0).unwrap().len(), 1);
    assert_eq!(analyzer.get_blame_lines("b.go", 0, 0).unwrap().len(), 5);
    assert_eq!(analyzer.get_blame_lines("b.go", 1, 200).unwrap().len(), 5);
    assert!(analyzer.get_blame_lines("b.go", 9, 20).is_err());

    let coupled = analyzer.get_co_changed_files("a.go", 20, 5).unwrap();
    assert_eq!(coupled[0].path, "b.go");
    assert_eq!(
        (coupled[0].co_change_count, coupled[0].total_commits),
        (3, 3)
    );
    assert_eq!(coupled[0].coupling_ratio, 1.0);

    let churn = analyzer.get_file_churn(30, 10).unwrap();
    assert_eq!(churn.len(), 2);
    assert_eq!(
        churn[0],
        FileChurn {
            path: "a.go".into(),
            commits: 3,
            additions: 7,
            deletions: 2
        }
    );

    let hunks = analyzer.get_changed_hunks("", "").unwrap();
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].path, "a.go");
    assert_eq!(hunks[0].status, "modified");
    assert_eq!((hunks[0].additions, hunks[0].deletions), (1, 1));
    assert_eq!(hunks[0].ranges.len(), 1);
}

#[test]
fn parses_hunks_for_every_status() {
    let diff = "diff --git a/new b/new\nnew file mode 100644\n@@ -0,0 +1,2 @@\n+x\n+y\n\
                diff --git a/gone b/gone\ndeleted file mode 100644\n@@ -1 +0,0 @@\n-x\n\
                diff --git a/old b/moved\nrename from old\nrename to moved\n\
                diff --git \"a/q\\\"x\" \"b/q\\\"x\"\n--- \"a/q\\\"x\"\n+++ \"b/q\\\"x\"\n@@ -3 +3 @@\n-a\n+b\n";
    let files = parse_diff_hunks(diff);
    let summary: Vec<(&str, &str)> = files
        .iter()
        .map(|f| (f.path.as_str(), f.status.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("new", "added"),
            ("gone", "deleted"),
            ("moved", "renamed"),
            ("q\"x", "modified")
        ]
    );
    assert_eq!(files[0].ranges, [LineRange { start: 1, end: 2 }]);
    assert_eq!(files[1].ranges, [LineRange { start: 1, end: 1 }]);
    assert_eq!(files[3].ranges, [LineRange { start: 3, end: 3 }]);
}

#[test]
fn unquotes_like_go() {
    assert_eq!(
        unquote(r#""a\tb\\c\"d\001""#).as_deref(),
        Some("a\tb\\c\"d\u{1}")
    );
    assert_eq!(unquote(r#""\303\251""#).as_deref(), Some("é"));
    assert_eq!(unquote("plain"), None);
    assert_eq!(unquote(r#""bad\q""#), None);
    assert_eq!(unquote(r#""a"b""#), None);
    assert_eq!(git_path(" \"unterminated "), "\"unterminated");
}

#[test]
fn secret_file_names() {
    for secret in [
        ".env",
        "a/.ENV.local",
        "certs/server.KEY",
        "x.pem",
        "id_rsa",
        "id_ed25519.pub",
        "service-account-prod.json",
        "conf/credentials.json",
        "secrets.toml",
        ".npmrc",
        "store.keystore",
        " a/.env ",
        "credent\u{130}als.json",
    ] {
        assert!(is_secret_file(secret), "{secret}");
    }
    for plain in [
        "",
        ".",
        ".env.example",
        ".env.sample",
        "a/.env.template",
        "env",
        "key.go",
        "id_rsa_test.go",
        "service-account.yaml",
        "secrets.go",
    ] {
        assert!(!is_secret_file(plain), "{plain}");
    }
}

#[test]
fn diff_and_blame_hide_secret_files() {
    let repo = Repo::new();
    repo.write(".env", "TOKEN=rootsecret\n");
    repo.write("certs/server.key", "PRIVATEKEY-one\n");
    repo.write("app.go", "package app\n");
    repo.write("conf", "plain file\n");
    let root = repo.commit("root");
    let analyzer = repo.analyzer();
    let check = |label: &str, from: &str, to: &str, paths: &[&str]| {
        let diff = analyzer.get_diff(from, to, paths).unwrap();
        for leak in ["rootsecret", "newsecret", "PRIVATEKEY", "dirsecret"] {
            assert!(!diff.contains(leak), "{label} leaked {leak}:\n{diff}");
        }
        if paths.is_empty() {
            assert!(
                diff.contains("app.go"),
                "{label} must keep ordinary files:\n{diff}"
            );
        }
    };
    check("root commit", "", "", &[]);

    repo.write(".env", "TOKEN=newsecret\n");
    repo.write("certs/server.key", "PRIVATEKEY-two\n");
    repo.write("app.go", "package app\n\nvar X = 1\n");
    // "conf" turns into a directory holding a secret: naming "conf" in a
    // pathspec must not match it.
    fs::remove_file(repo.root().join("conf")).unwrap();
    repo.write("conf/.env", "TOKEN=dirsecret\n");
    repo.git(&["add", "-A"]);
    check("worktree", "", WORKING_TREE, &[]);
    let second = repo.commit("second");
    check("last commit", "", "", &[]);
    check("range", &root, &second, &[]);
    check("directory path", &root, &second, &["certs"]);

    // Pathspec magic is taken literally.
    assert_eq!(
        analyzer.get_diff(&root, &second, &[":(top).env"]).unwrap(),
        ""
    );
    for secret in [".env", "certs/server.key", "certs/../.env"] {
        assert!(
            analyzer.get_diff("", "", &[secret]).is_err(),
            "diff of {secret}"
        );
        assert!(analyzer.get_blame(secret).is_err(), "blame of {secret}");
        assert!(
            analyzer.get_blame_lines(secret, 0, 0).is_err(),
            "blame lines of {secret}"
        );
    }
    assert_eq!(
        analyzer.get_blame(".env").unwrap_err().to_string(),
        "access denied for sensitive credential/secret file: .env"
    );
}

#[test]
fn a_project_in_a_subdirectory_sees_only_itself() {
    let repo = Repo::new();
    repo.write("outside.go", "package outside\n");
    repo.write("app/main.go", "package main\n");
    repo.commit("both");
    repo.write("outside.go", "package outside\n\nconst Neighbour = 1\n");
    repo.commit("outside only");
    repo.write("app/main.go", "package main\n\nfunc main() {}\n");
    repo.write("app/new file.go", "package main\n");
    repo.write("outside.go", "package outside\n\nconst Neighbour = 2\n");
    repo.write("outside-new.go", "package outside\n");
    let analyzer = GitAnalyzer::new(repo.root().join("app")).unwrap();

    let status = analyzer.get_status().unwrap();
    assert_eq!(status.modified, ["main.go"]);
    assert_eq!(status.untracked, ["new file.go"]);
    let short = analyzer.get_current_changes().unwrap();
    assert!(
        !short.contains("outside") && !short.contains("app/"),
        "{short}"
    );
    let diff = analyzer.get_diff("HEAD", WORKING_TREE, &[]).unwrap();
    assert!(!diff.contains("Neighbour"), "{diff}");
    let hunks = analyzer.get_changed_hunks("", "").unwrap();
    assert_eq!(
        hunks.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(),
        ["main.go"]
    );
    let commits = analyzer.get_commits(10).unwrap();
    assert_eq!(
        commits
            .iter()
            .map(|c| c.message.as_str())
            .collect::<Vec<_>>(),
        ["both"]
    );
    assert!(analyzer.search_commits("outside", 10).unwrap().is_empty());
    assert!(analyzer
        .get_co_changed_files("main.go", 10, 10)
        .unwrap()
        .is_empty());
    let churn = analyzer.get_file_churn(30, 10).unwrap();
    assert_eq!(
        churn.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
        ["main.go"]
    );
    let changed = analyzer.get_changed_files(&commits[0].hash).unwrap();
    assert_eq!(
        changed.iter().map(|c| c.file.as_str()).collect::<Vec<_>>(),
        ["main.go"]
    );
}

#[test]
fn unusual_file_names_are_reported() {
    let repo = Repo::new();
    let mut names = vec!["café.go", "日本/ファイル.go"];
    if cfg!(unix) {
        names.extend(["a -> b.go", "say \"hi\".go"]); // invalid on Windows
    }
    for name in &names {
        repo.write(name, "package x\n");
    }
    repo.commit("add");
    for name in &names {
        repo.write(name, "package x\n\nvar Y = 1\n");
    }
    let analyzer = repo.analyzer();
    let mut modified = analyzer.get_status().unwrap().modified;
    let mut diffed: Vec<String> = analyzer
        .get_changed_hunks("", "")
        .unwrap()
        .into_iter()
        .map(|h| h.path)
        .collect();
    names.sort_unstable();
    modified.sort();
    diffed.sort();
    assert_eq!(modified, names);
    assert_eq!(diffed, names);
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_is_still_diffed() {
    use std::os::unix::ffi::OsStrExt;
    let repo = Repo::new();
    let file = repo.root().join(OsStr::from_bytes(b"caf\xe9.txt"));
    fs::write(&file, "one\n").unwrap();
    repo.commit("add");
    fs::write(&file, "two\n").unwrap();
    let diff = repo.analyzer().get_diff("HEAD", WORKING_TREE, &[]).unwrap();
    assert!(diff.contains("-one\n+two"), "{diff}");
}

#[test]
fn status_does_not_rewrite_the_index() {
    let repo = Repo::new();
    repo.write("a.go", "package a\n");
    repo.commit("add");
    // New timestamps with the same content make git want to refresh the index.
    let later = SystemTime::now() + Duration::from_secs(3600);
    let file = fs::OpenOptions::new()
        .write(true)
        .open(repo.root().join("a.go"))
        .unwrap();
    file.set_modified(later).unwrap();
    drop(file);
    let index = repo.root().join(".git/index");
    let before = fs::read(&index).unwrap();
    let analyzer = repo.analyzer();
    analyzer.get_status().unwrap();
    analyzer.get_diff("HEAD", WORKING_TREE, &[]).unwrap();
    assert_eq!(before, fs::read(&index).unwrap(), "the index was rewritten");
}
