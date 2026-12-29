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
    // Text, not a pattern: "[pipe]" as a pattern would match both commits.
    assert!(analyzer.search_commits("[pipe]", 10).unwrap().is_empty());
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
        fs::canonicalize(&info.root).unwrap(),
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
        "cannot resolve commit \"nope\": no such commit, branch or tag"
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
    assert_eq!(files[1].ranges, [LineRange { start: 1, end: 0 }]);
    assert_eq!(files[1].removed, [LineRange { start: 1, end: 1 }]);
    assert_eq!(files[2].old_path, "old");
    assert_eq!(files[3].ranges, [LineRange { start: 3, end: 3 }]);
    assert_eq!(files[3].old_path, "q\"x");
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
        ["main.go", "new file.go"]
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

/// A command that leaves `marker` behind if git ever runs it.
#[cfg(unix)]
fn leaves(marker: &Path) -> String {
    format!("touch '{}'; cat", marker.display())
}

/// An executable script that leaves `marker` behind.
#[cfg(unix)]
fn script(path: &Path, marker: &Path, then: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let text = format!("#!/bin/sh\ntouch '{}'\n{then}\n", marker.display());
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    path.to_str().unwrap().to_string()
}

/// The names of the markers in `dir`, each left by a program that ran.
#[cfg(unix)]
fn ran(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Runs everything that reads the repository, whether or not it succeeds.
#[cfg(unix)]
fn read_everything(analyzer: &GitAnalyzer, file: &str) {
    let _ = analyzer.get_repo_info();
    let _ = analyzer.get_status();
    let _ = analyzer.get_current_changes();
    let _ = analyzer.get_staged_changes();
    let _ = analyzer.get_diff("", "", &[]);
    let _ = analyzer.get_diff("HEAD", WORKING_TREE, &[]);
    let _ = analyzer.get_changed_hunks("", "");
    let _ = analyzer.get_changes("HEAD~1", "HEAD");
    let _ = analyzer.get_file_at("HEAD", file);
    let _ = analyzer.get_changed_files("HEAD");
    let _ = analyzer.get_commits(10);
    let _ = analyzer.get_file_history(file, 10);
    let _ = analyzer.get_blame(file);
    let _ = analyzer.get_blame_lines(file, 0, 0);
    let _ = analyzer.get_co_changed_files(file, 0, 0);
    let _ = analyzer.get_file_churn(0, 0);
    let _ = analyzer.get_contributors();
    let _ = analyzer.search_commits("add", 10);
    let _ = analyzer.get_recent_changes(0);
}

#[cfg(unix)]
#[test]
fn a_committed_bare_repository_layout_is_not_a_repository() {
    let marks = tempfile::tempdir().unwrap();
    let outer = Repo::new();
    let mark = |name: &str| leaves(&marks.path().join(name));
    outer.write("fake/HEAD", "ref: refs/heads/main\n");
    outer.write("fake/objects/keep", "");
    outer.write("fake/refs/keep", "");
    outer.write("fake/a.go", "package a\n");
    outer.write(
        "fake/config",
        &format!(
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tworktree = .\n\tfsmonitor = \"{}\"\n",
            mark("fsmonitor")
        ),
    );
    outer.commit("add");

    let error = GitAnalyzer::new(outer.root().join("fake"))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("safe.bareRepository"), "{error}");
    assert!(ran(marks.path()).is_empty(), "{:?}", ran(marks.path()));
}

#[cfg(unix)]
#[test]
fn the_repository_configuration_runs_nothing() {
    let marks = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let marker = |name: &str| marks.path().join(name);
    let mark = |name: &str| leaves(&marker(name));
    let repo = Repo::new();
    let files = [
        "plain.txt",
        "a.inc",
        "a.wt",
        "a.eq",
        "a.proc",
        "a.drv",
        "a.lfs",
    ];
    repo.write(
        ".gitattributes",
        "*.txt filter=evil\n*.inc filter=included\n*.wt filter=wt\n*.eq filter=x=y.z\n\
         *.proc filter=proc\n*.drv diff=drv\n",
    );
    for file in files {
        repo.write(file, "one\n");
    }
    repo.commit("add");
    // A commit that claims to be signed.
    let signed = format!(
        "tree {}\nparent {}\nauthor a <a@b> 1700000000 +0000\ncommitter a <a@b> 1700000000 +0000\n\
         gpgsig -----BEGIN PGP SIGNATURE-----\n \n abc\n -----END PGP SIGNATURE-----\n\nsigned\n",
        repo.git(&["rev-parse", "HEAD^{tree}"]),
        repo.git(&["rev-parse", "HEAD"]),
    );
    let object = tools.path().join("commit");
    fs::write(&object, signed).unwrap();
    let hash = repo.git(&[
        "hash-object",
        "-t",
        "commit",
        "-w",
        object.to_str().unwrap(),
    ]);
    repo.git(&["update-ref", "refs/heads/main", &hash]);

    let analyzer = repo.analyzer();
    let set = |key: &str, value: &str| {
        repo.git(&["config", key, value]);
    };
    set("filter.evil.clean", &mark("clean"));
    set("filter.evil.smudge", &mark("smudge"));
    set("filter.evil.required", "true");
    set("filter.x=y.z.clean", &mark("equals"));
    set("filter.proc.process", &mark("process"));
    repo.write(
        "evil.cfg",
        &format!(
            "[filter \"included\"]\n\tclean = \"{}\"\n",
            mark("included")
        ),
    );
    set("include.path", "../evil.cfg");
    set("extensions.worktreeConfig", "true");
    repo.git(&["config", "--worktree", "filter.wt.clean", &mark("worktree")]);
    set("core.fsmonitor", &mark("fsmonitor"));
    set("core.pager", &mark("pager"));
    set("diff.external", &mark("external"));
    set("diff.drv.command", &mark("driver"));
    set("diff.drv.textconv", &mark("textconv"));
    set("log.showSignature", "true");
    set("branch.sort", "signature");
    let gpg = script(&tools.path().join("gpg"), &marker("gpg"), "exit 1");
    set("gpg.program", &gpg);
    set("gpg.openpgp.program", &gpg);
    let hooks = tools.path().join("hooks");
    fs::create_dir(&hooks).unwrap();
    script(&hooks.join("post-index-change"), &marker("hook"), "");
    set("core.hooksPath", hooks.to_str().unwrap());

    // Same size, so that git has to read and filter the contents.
    for file in files {
        repo.write(file, "two\n");
    }
    read_everything(&analyzer, "plain.txt");
    for file in files {
        read_everything(&analyzer, file);
    }
    let mut hook = command(repo.root());
    hook.args([
        "hook",
        "run",
        "--ignore-missing",
        "post-index-change",
        "--",
        "0",
        "0",
    ]);
    capture(hook, None, GIT_TIMEOUT, MAX_OUTPUT_BYTES).unwrap();
    assert!(ran(marks.path()).is_empty(), "{:?}", ran(marks.path()));

    // The results are still right.
    let status = analyzer.get_status().unwrap();
    assert!(
        status.modified.iter().any(|f| f == "plain.txt"),
        "{status:?}"
    );
    let diff = analyzer.get_diff("HEAD", WORKING_TREE, &[]).unwrap();
    assert!(diff.contains("+two"), "{diff}");
    assert_eq!(
        analyzer.get_blame_lines("a.drv", 0, 0).unwrap()[0].code,
        "two"
    );
    assert_eq!(analyzer.get_commits(1).unwrap()[0].message, "signed");
}

/// A superproject with the submodule "mod".
#[cfg(unix)]
fn with_submodule() -> (Repo, Repo) {
    let sub = Repo::new();
    sub.write("s.txt", "one\n");
    sub.commit("add");
    let top = Repo::new();
    top.write("t.txt", "one\n");
    top.commit("add");
    let source = sub.root().to_str().unwrap().to_string();
    top.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        &source,
        "mod",
    ]);
    top.commit("add submodule");
    (top, sub)
}

#[cfg(unix)]
#[test]
fn a_submodule_configuration_runs_nothing() {
    let marks = tempfile::tempdir().unwrap();
    let (top, _sub) = with_submodule();
    let analyzer = top.analyzer();
    let clean = leaves(&marks.path().join("submodule"));
    top.git(&["-C", "mod", "config", "filter.evil.clean", &clean]);
    top.write(".git/modules/mod/info/attributes", "*.txt filter=evil\n");
    top.write("mod/s.txt", "two\n");

    read_everything(&analyzer, "t.txt");
    assert!(ran(marks.path()).is_empty(), "{:?}", ran(marks.path()));
    assert_eq!(analyzer.get_status().unwrap().modified, ["mod"]);
    let diff = analyzer.get_diff("HEAD", WORKING_TREE, &[]).unwrap();
    assert!(diff.contains("-dirty"), "{diff}");
}

#[cfg(unix)]
#[test]
fn a_submodule_and_a_linked_worktree_still_work() {
    let (top, _sub) = with_submodule();
    let elsewhere = tempfile::tempdir().unwrap();
    let linked = elsewhere.path().join("linked");
    top.git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
    for dir in [top.root().join("mod"), linked] {
        let analyzer = GitAnalyzer::new(&dir).unwrap();
        assert!(!analyzer.get_commits(10).unwrap().is_empty());
        assert!(analyzer.get_status().unwrap().modified.is_empty());
        let name = if dir.ends_with("mod") {
            "s.txt"
        } else {
            "t.txt"
        };
        fs::write(dir.join(name), "changed\n").unwrap();
        assert_eq!(analyzer.get_status().unwrap().modified, [name]);
    }
}

#[cfg(unix)]
#[test]
fn a_partial_clone_fetches_nothing() {
    let marks = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let server = Repo::new();
    server.write("a.txt", "one\ntwo\n");
    server.commit("first");
    server.write("a.txt", "one\nthree\n");
    server.commit("second");
    server.git(&["config", "uploadpack.allowFilter", "true"]);

    let clone = tools.path().join("clone");
    let source = format!("file://{}", server.root().display());
    let target = clone.to_str().unwrap();
    server.git(&["clone", "-q", "--filter=blob:none", &source, target]);
    let upload = script(
        &tools.path().join("upload-pack"),
        &marks.path().join("uploadpack"),
        "exec git-upload-pack \"$@\"",
    );
    server.git(&["-C", target, "config", "remote.origin.uploadpack", &upload]);
    server.git(&["-C", target, "config", "protocol.file.allow", "always"]);

    let analyzer = GitAnalyzer::new(&clone).unwrap();
    // The blobs of the first commit were never downloaded.
    assert!(analyzer.get_blame("a.txt").is_err());
    read_everything(&analyzer, "a.txt");
    assert!(ran(marks.path()).is_empty(), "{:?}", ran(marks.path()));
}

#[test]
fn a_work_tree_elsewhere_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let other = dir.path().join("other");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let git = |args: &[&str]| {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&project)
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "-q"]);
    git(&["config", "core.worktree", other.to_str().unwrap()]);
    let error = GitAnalyzer::new(&project).err().expect("refused");
    assert!(error.to_string().contains("work tree"), "{error}");
}

#[test]
fn hunks_name_the_changed_lines_without_context() {
    let spans = |diff: &str| {
        let pair = |r: &LineRange| (r.start, r.end);
        let file = parse_diff_hunks(&format!("diff --git a/f b/f\n{diff}")).remove(0);
        (
            file.ranges.iter().map(pair).collect::<Vec<_>>(),
            file.removed.iter().map(pair).collect::<Vec<_>>(),
        )
    };
    // A replaced line and, apart from it, a removed one.
    assert_eq!(
        spans("@@ -1,7 +1,6 @@\n a\n-b\n+B\n c\n d\n e\n-f\n g\n"),
        (vec![(2, 2), (6, 5)], vec![(2, 2), (6, 6)])
    );
    // Without context, an empty side names the line before.
    assert_eq!(spans("@@ -6 +5,0 @@ e\n-f\n"), (vec![(6, 5)], vec![(6, 6)]));
    // Text that looks like a header is still a changed line.
    assert_eq!(
        spans("@@ -1,2 +1,2 @@\n--- a comment\n+++ b/not-a-path\n x\n"),
        (vec![(1, 1)], vec![(1, 1)])
    );
    assert_eq!(
        parse_diff_hunks("diff --git a/f b/f\n@@ -1 +1 @@\n-x\n+++ b/y\n")[0].path,
        "f"
    );
    // Gaining the final newline does not change the last line.
    let end = "@@ -1,2 +1,3 @@\n a\n-b\n\\ No newline at end of file\n+b\n+c\n";
    assert_eq!(spans(end), (vec![(3, 3)], vec![]));
    let only = "@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+a\n";
    assert_eq!(spans(only), (vec![], vec![]));
    // CRLF output parses like LF.
    assert_eq!(
        spans("@@ -1,2 +1,2 @@\r\n a\r\n-b\r\n+c\r\n"),
        (vec![(2, 2)], vec![(2, 2)])
    );
}

#[test]
fn review_includes_untracked_files_but_no_secret_ignored_binary_or_large_content() {
    let repo = Repo::new();
    repo.write(".gitignore", "ignored.txt\n");
    repo.write("app/main.py", "x = 1\n");
    repo.write("untracked-later.txt", "kept\n");
    repo.commit("root");
    repo.write("app/new.py", "a\nb\nc");
    repo.write("app/sp ace é.py", "a\r\nb\r\n");
    repo.write("outside.py", "a\n");
    for name in [
        "app/.env",
        "app/server.key",
        "app/id_rsa",
        "app/ignored.txt",
        "app/node_modules/m/index.js",
        "app/.venv/x.py",
    ] {
        repo.write(name, "SECRET\n");
    }
    fs::write(repo.root().join("app/blob.bin"), b"\0\x01\x02").unwrap();
    repo.write("app/big.txt", &"x\n".repeat(600_000));
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("o.py"), "SECRET\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(outside.path().join("o.py"), repo.root().join("app/link.py")).unwrap();
        symlink(".env", repo.root().join("app/conf.py")).unwrap();
        symlink(outside.path(), repo.root().join("app/linked")).unwrap();
    }

    let analyzer = GitAnalyzer::new(repo.root().join("app")).unwrap();
    let changes = analyzer.get_changes("", "").unwrap();
    let found: Vec<(&str, &str, usize)> = changes
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.status.as_str(), f.additions))
        .collect();
    assert_eq!(
        found,
        [
            ("big.txt", "added", 0),
            ("new.py", "added", 3),
            ("sp ace é.py", "added", 2),
        ]
    );
    assert_eq!(changes.files[1].ranges, [LineRange { start: 1, end: 3 }]);
    assert!(
        changes.notes[0].starts_with("big.txt is larger than"),
        "{:?}",
        changes.notes
    );
    // Only the working tree has untracked files.
    assert!(analyzer
        .get_changed_hunks("HEAD", "HEAD")
        .unwrap()
        .is_empty());
    assert!(analyzer.get_diff("", WORKING_TREE, &[]).unwrap().is_empty());

    // Taken out of the index but left on disk: one entry, not two.
    repo.git(&["rm", "-q", "--cached", "untracked-later.txt"]);
    let files = repo.analyzer().get_changed_hunks("", "").unwrap();
    let kept: Vec<&str> = files
        .iter()
        .filter(|f| f.path == "untracked-later.txt")
        .map(|f| f.status.as_str())
        .collect();
    assert_eq!(kept, ["modified"]);
}

#[test]
fn review_limits_the_untracked_files_it_reads() {
    let repo = Repo::new();
    repo.write("a.txt", "a\n");
    repo.commit("root");
    for number in 0..MAX_UNTRACKED_FILES + 3 {
        repo.write(&format!("n{number:04}.txt"), "n\n");
    }
    let changes = repo.analyzer().get_changes("", "").unwrap();
    assert_eq!(changes.files.len(), MAX_UNTRACKED_FILES);
    assert_eq!(
        changes.notes,
        ["3 more untracked file(s) were not reviewed (limit 200)"]
    );
}

#[test]
fn review_compares_from_the_merge_base_and_get_diff_does_not() {
    let repo = Repo::new();
    repo.write("base.txt", "base\n");
    let root = repo.commit("root");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("feature.txt", "feature\n");
    repo.commit("feature work");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("main_only.txt", "main\n");
    repo.commit("main work");

    let analyzer = repo.analyzer();
    let paths = |from: &str, to: &str| {
        let changes = analyzer.get_changes(from, to).unwrap();
        let paths: Vec<String> = changes.files.iter().map(|f| f.path.clone()).collect();
        (changes.base, paths)
    };
    assert_eq!(
        paths("main", "feature"),
        (root.clone(), vec!["feature.txt".into()])
    );
    // Against the working tree too: what the other branch added is not "deleted".
    repo.git(&["checkout", "-q", "feature"]);
    repo.write("base.txt", "base\nmore\n");
    let (base, changed) = paths("main", WORKING_TREE);
    assert_eq!(base, root);
    assert_eq!(changed, ["base.txt", "feature.txt"]);
    let diff = analyzer.get_diff("main", "feature", &[]).unwrap();
    assert!(
        diff.contains("deleted file mode") && diff.contains("main_only.txt"),
        "{diff}"
    );

    // Histories with nothing in common are compared directly.
    repo.git(&["checkout", "-q", "-f", "--orphan", "other"]);
    repo.commit("unrelated");
    let changes = analyzer.get_changes("main", "other").unwrap();
    assert!(changes.notes[0].starts_with("no merge base"), "{changes:?}");
    assert_eq!(
        analyzer
            .get_changes("--output=x", "HEAD")
            .unwrap_err()
            .to_string(),
        "invalid commit reference: --output=x"
    );
}

#[test]
fn renames_are_reported_and_churn_follows_them() {
    let repo = Repo::new();
    repo.write("app/old.js", "a\nb\n");
    repo.commit("add");
    repo.git(&["mv", "app/old.js", "app/new.js"]);
    repo.commit("rename");
    repo.write("app/new.js", "a\nb\nc\n");
    repo.commit("edit");

    for root in [repo.root().to_path_buf(), repo.root().join("app")] {
        let analyzer = GitAnalyzer::new(&root).unwrap();
        let name = |file: &str| {
            if root.ends_with("app") {
                file.to_string()
            } else {
                format!("app/{file}")
            }
        };
        let changes = analyzer.get_changed_files("HEAD~1").unwrap();
        assert_eq!(
            (changes.len(), changes[0].kind.as_str(), &changes[0].file),
            (1, "renamed", &name("new.js"))
        );
        assert_eq!(
            analyzer.get_file_churn(30, 10).unwrap(),
            [FileChurn {
                path: name("new.js"),
                commits: 3,
                additions: 3,
                deletions: 0
            }]
        );
    }

    repo.git(&["mv", "app/new.js", "app/last.js"]);
    let analyzer = repo.analyzer();
    let files = analyzer.get_changed_hunks("", "").unwrap();
    assert_eq!(
        (
            files[0].status.as_str(),
            files[0].old_path.as_str(),
            files[0].path.as_str()
        ),
        ("renamed", "app/new.js", "app/last.js")
    );
    let status = analyzer.get_status().unwrap();
    assert_eq!(status.modified, ["app/last.js"]);
    assert_eq!(status.renamed_from, ["app/new.js"]);
}

#[test]
fn old_versions_of_secret_files_are_refused() {
    let repo = Repo::new();
    repo.write(".env", "TOKEN=secret\n");
    repo.write("app/a.txt", "one\n");
    repo.commit("root");
    let analyzer = GitAnalyzer::new(repo.root().join("app")).unwrap();
    assert_eq!(analyzer.get_file_at("HEAD", "a.txt").unwrap(), b"one\n");
    for path in [".env", "../.env", "/etc/passwd", "-x"] {
        assert!(analyzer.get_file_at("HEAD", path).is_err(), "{path}");
    }
    assert!(analyzer.get_file_at("--textconv", "a.txt").is_err());
    assert!(repo.analyzer().get_file_at("HEAD", ".env").is_err());
}

#[cfg(unix)]
#[test]
fn renames_in_a_partial_clone_are_listed_without_fetching() {
    let tools = tempfile::tempdir().unwrap();
    let server = Repo::new();
    server.write("old.txt", "a\nb\nc\nd\ne\nf\ng\n");
    server.commit("first");
    server.git(&["mv", "old.txt", "new.txt"]);
    server.write("new.txt", "a\nb\nc\nd\ne\nf\ng\nh\n");
    server.commit("second");
    server.write("other.txt", "x\n");
    server.commit("third");
    server.git(&["config", "uploadpack.allowFilter", "true"]);
    let clone = tools.path().join("clone");
    let source = format!("file://{}", server.root().display());
    let target = clone.to_str().unwrap();
    server.git(&["clone", "-q", "--filter=blob:none", &source, target]);

    // Telling whether the file was renamed would need the old contents.
    let changes = GitAnalyzer::new(&clone)
        .unwrap()
        .get_changed_files("HEAD~1")
        .unwrap();
    let kinds: Vec<&str> = changes.iter().map(|c| c.kind.as_str()).collect();
    // A git that can tell without them may call it a rename.
    assert!(
        kinds == ["added", "deleted"] || kinds == ["renamed"],
        "{kinds:?}"
    );
}

#[test]
fn many_old_files_are_read_at_once() {
    let repo = Repo::new();
    repo.write("a b.txt", "first\n");
    repo.write("empty.txt", "");
    repo.write("secrets.json", "{}\n");
    for number in 0..BATCH_FILES + 2 {
        repo.write(&format!("dir/f{number}.txt"), &format!("{number}\n\n"));
    }
    let root = repo.commit("root");
    repo.write("a b.txt", "second\n");

    let many: Vec<String> = (0..BATCH_FILES + 2)
        .map(|number| format!("dir/f{number}.txt"))
        .collect();
    let mut paths = vec!["a b.txt", "missing.txt", "empty.txt", "secrets.json", "dir"];
    paths.extend(many.iter().map(String::as_str));
    let found = repo.analyzer().get_files_at(&root, &paths).unwrap();
    assert_eq!(found.len(), paths.len());
    assert_eq!(found[0].as_deref(), Some(&b"first\n"[..]));
    assert_eq!(found[1], None);
    assert_eq!(found[2].as_deref(), Some(&b""[..]));
    assert_eq!(found[3], None, "a secret file");
    assert_eq!(found[4], None, "a directory is not a file");
    for (number, content) in found[5..].iter().enumerate() {
        let want = format!("{number}\n\n");
        assert_eq!(content.as_deref(), Some(want.as_bytes()));
    }
}
