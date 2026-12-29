//! Tests of scanning, updating, and querying. Those that look at imports or
//! symbols need the real parsers.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tempfile::TempDir;

use super::*;
use crate::model::Symbol;
use crate::storage::MemoryStorage;

fn write_file(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

/// Moves every file's mtime outside the racy window so unchanged files take
/// the stat-only fast path.
fn age_files(root: &Path) {
    let old = SystemTime::now() - Duration::from_secs(3600);
    for entry in walkdir::WalkDir::new(root).into_iter().flatten() {
        if entry.file_type().is_file() {
            let file = fs::File::options().write(true).open(entry.path()).unwrap();
            file.set_modified(old).unwrap();
        }
    }
}

fn project(files: &[(&str, &str)]) -> TempDir {
    let root = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        write_file(root.path(), rel, content);
    }
    root
}

fn sample_project() -> TempDir {
    project(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/app/lib\"\n\nfunc main() { println(lib.Add(1, 2)) }\n",
        ),
        (
            "lib/util.go",
            "package lib\n\n// Add returns the sum of two integers.\nfunc Add(a, b int) int { return a + b }\n",
        ),
        (
            "web/auth.ts",
            "import { hash } from \"./crypto\";\n\nexport function loginUser(user: string, password: string) {\n  return fetch(\"/api/login\", { method: \"POST\" });\n}\n",
        ),
        (
            "web/crypto.ts",
            "export function hash(value: string) { return value; }\n",
        ),
        ("README.md", "not indexed\n"),
    ])
}

fn new_indexer(root: &Path) -> Indexer {
    Indexer::new(root, 2, Box::new(MemoryStorage::default()))
}

fn indexed(root: &Path) -> Indexer {
    let indexer = new_indexer(root);
    indexer.index("").unwrap();
    indexer
}

fn paths(indexer: &Indexer) -> Vec<String> {
    indexer.files(0).iter().map(|f| f.path.clone()).collect()
}

fn related(indexer: &Indexer, file: &str, direction: &str) -> Vec<String> {
    let found = indexer.get_related(file, 1, direction);
    found.into_iter().map(|r| r.file_path).collect()
}

/// Storage that reports itself persistent and outlives the indexer.
#[derive(Clone, Default)]
struct Shared(Arc<MemoryStorage>);

impl Storage for Shared {
    fn save(&self, files: &[Arc<FileSnapshot>]) -> Result<()> {
        self.0.save(files)
    }

    fn load(&self) -> Result<Vec<FileSnapshot>> {
        self.0.load()
    }

    fn persistent(&self) -> bool {
        true
    }
}

#[test]
fn index_finds_supported_files() {
    let root = sample_project();
    let indexer = new_indexer(root.path());
    let result = indexer.index("").unwrap();
    assert_eq!((result.files, result.added), (4, 4), "{result:?}");
    assert!(indexer.get_file_info("README.md").is_none());
    let file = indexer.get_file_info("lib/util.go").unwrap();
    assert_eq!(file.language, "go");
    assert!(file.content.contains("func Add"));
    assert!(indexer.status().scanned);
}

#[test]
fn related_files_in_both_directions() {
    let root = sample_project();
    let indexer = indexed(root.path());
    assert_eq!(
        related(&indexer, "main.go", "dependencies"),
        ["lib/util.go"]
    );
    let users = indexer.get_related("lib/util.go", 1, "dependents");
    assert_eq!(users.len(), 1);
    assert_eq!(
        (users[0].file_path.as_str(), users[0].kind),
        ("main.go", "dependent")
    );
    write_file(
        root.path(),
        "lib/util_test.go",
        "package lib\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {}\n",
    );
    indexer.index("").unwrap();
    assert_eq!(
        related(&indexer, "main.go", "dependencies"),
        ["lib/util.go"],
        "a package import must not resolve to _test.go files"
    );
    assert_eq!(related(&indexer, "web/auth.ts", "both"), ["web/crypto.ts"]);
    let context = indexer.get_file_context("web/crypto.ts", "dependencies");
    assert!(
        context.starts_with(
            "File: web/crypto.ts\nLanguage: TypeScript\nLines: 2 | Size: 54 bytes | ~12 tokens\n"
        ),
        "{context}"
    );
    assert!(
        context.ends_with("\nUsed by:\n  - web/auth.ts\n"),
        "{context}"
    );
}

#[test]
fn rescan_of_unchanged_project_does_no_work() {
    let root = sample_project();
    let indexer = indexed(root.path());
    age_files(root.path());
    indexer.index("").unwrap(); // records the aged mtimes
    let generation = indexer.snapshot().generation;
    let result = indexer.index("").unwrap();
    assert!(!result.changed() && result.unchanged == 4, "{result:?}");
    assert_eq!(indexer.snapshot().generation, generation);
}

#[test]
fn rescan_detects_edits_additions_and_deletions() {
    let root = sample_project();
    let indexer = indexed(root.path());
    write_file(
        root.path(),
        "lib/util.go",
        "package lib\n\nfunc Subtract(a, b int) int { return a - b }\n",
    );
    write_file(
        root.path(),
        "lib/extra.go",
        "package lib\n\nfunc Multiply(a, b int) int { return a * b }\n",
    );
    fs::remove_file(root.path().join("web/crypto.ts")).unwrap();
    let result = indexer.index("").unwrap();
    assert_eq!(
        (result.added, result.updated, result.removed),
        (1, 1, 1),
        "{result:?}"
    );
    let edited = indexer.get_file_info("lib/util.go").unwrap();
    assert!(edited.content.contains("Subtract"));
    assert!(edited.symbols.iter().all(|s| s.name != "Add"));
    assert!(indexer.get_file_info("web/crypto.ts").is_none());
    assert!(related(&indexer, "web/auth.ts", "dependencies").is_empty());
}

#[test]
fn rescans_stay_on_where_the_watcher_sees_only_part() {
    let root = sample_project();
    let indexer = Indexer::new(root.path(), 2, Box::new(MemoryStorage::default()));
    indexer.ensure_fresh(None).unwrap();
    write_file(
        root.path(),
        "lib/more.go",
        "package lib\n\nfunc More() {}\n",
    );
    indexer.ensure_fresh(None).unwrap();
    assert!(indexer.get_file_info("lib/more.go").is_none());

    indexer.watch_incomplete();
    std::thread::sleep(crate::config::DEFAULT_REFRESH_INTERVAL);
    indexer.ensure_fresh(None).unwrap();
    assert!(indexer.get_file_info("lib/more.go").is_some());
}

#[test]
fn ensure_fresh_honors_the_interval() {
    let root = sample_project();
    let indexer = new_indexer(root.path());
    let hour = Some(Duration::from_secs(3600));
    indexer.ensure_fresh(hour).unwrap();
    assert_eq!(indexer.node_count(), 4, "the first call must scan");
    write_file(
        root.path(),
        "lib/new.go",
        "package lib\n\nfunc Brand() {}\n",
    );
    indexer.ensure_fresh(hour).unwrap();
    indexer.ensure_fresh(None).unwrap();
    assert!(indexer.get_file_info("lib/new.go").is_none());
    indexer.ensure_fresh(Some(Duration::ZERO)).unwrap();
    assert!(indexer.get_file_info("lib/new.go").is_some());
}

#[test]
fn scoped_index_leaves_other_directories_alone() {
    let root = sample_project();
    let indexer = indexed(root.path());
    write_file(root.path(), "web/new.ts", "export const fresh = 1;\n");
    fs::remove_file(root.path().join("main.go")).unwrap();
    let result = indexer.index("web").unwrap();
    assert_eq!((result.added, result.removed), (1, 0), "{result:?}");
    assert!(indexer.get_file_info("main.go").is_some());
    let error = indexer.index("../").unwrap_err().to_string();
    assert_eq!(error, "path is outside the project: ../");
    let error = indexer.index("missing").unwrap_err().to_string();
    assert!(
        error.starts_with("cannot access missing: stat ")
            && (cfg!(windows) || error.ends_with("missing: no such file or directory")),
        "{error}"
    );
    let error = indexer.index("web/new.ts").unwrap_err().to_string();
    assert_eq!(error, "not a directory: web/new.ts");
}

#[test]
fn skips_binary_minified_and_large_files() {
    let minified = "var a=1;".repeat(4000);
    let huge = "// filler line\n".repeat(MAX_FILE_SIZE as usize / 10);
    let root = project(&[
        ("ok.js", "export function ok() {}\n"),
        ("binary.js", "abc\x00def"),
        ("bundle.min.js", &minified),
        ("huge.js", &huge),
        ("node_modules/dep/index.js", "export const dep = 1;\n"),
    ]);
    let indexer = new_indexer(root.path());
    let result = indexer.index("").unwrap();
    assert_eq!(paths(&indexer), ["ok.js"]);
    assert_eq!(result.skipped, 3, "{result:?}");
}

#[test]
fn invalid_utf8_stays_indexed() {
    let root = project(&[]);
    fs::write(root.path().join("latin1.py"), b"# caf\xe9\nx = 1\n").unwrap();
    let indexer = indexed(root.path());
    let file = indexer.get_file_info("latin1.py").unwrap();
    assert_eq!(file.content, "# caf\u{fffd}\nx = 1\n");
    assert_eq!(file.size, 13);
    assert_eq!(indexer.stats().total_bytes, 13);
}

#[test]
fn respects_gitignore_in_a_repository() {
    let root = sample_project();
    write_file(root.path(), ".gitignore", "generated/\n");
    write_file(root.path(), "generated/out.go", "package generated\n");
    write_file(root.path(), "build/tool.go", "package build\n");
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(root.path())
        .status();
    if !git.is_ok_and(|status| status.success()) {
        return; // git is not installed
    }
    let indexer = indexed(root.path());
    assert!(indexer.get_file_info("generated/out.go").is_none());
    assert!(
        indexer.get_file_info("build/tool.go").is_some(),
        "a committed build/ directory is source"
    );
    indexer
        .update_files(&[root.path().join("generated/out.go")])
        .unwrap();
    assert!(indexer.get_file_info("generated/out.go").is_none());
    indexer.index("lib").unwrap();
    assert!(indexer.get_file_info("lib/util.go").is_some());
}

#[test]
fn update_and_remove_files() {
    let root = sample_project();
    let indexer = indexed(root.path());
    write_file(
        root.path(),
        "lib/more.go",
        "package lib\n\nfunc More() {}\n",
    );
    indexer
        .update_files(&[root.path().join("lib/more.go")])
        .unwrap();
    assert!(indexer.get_file_info("lib/more.go").is_some());
    indexer.remove_prefix(root.path().join("lib")).unwrap();
    assert_eq!(paths(&indexer), ["main.go", "web/auth.ts", "web/crypto.ts"]);
    fs::remove_file(root.path().join("main.go")).unwrap();
    indexer.update_files(&["main.go"]).unwrap();
    assert_eq!(indexer.node_count(), 2);
}

#[test]
fn persisted_index_survives_a_restart() {
    let root = sample_project();
    let storage = Shared::default();
    let first = Indexer::new(root.path(), 2, Box::new(storage.clone()));
    first.index("").unwrap();
    first.close().unwrap();
    first.close().unwrap();
    assert_eq!(
        first.index("").unwrap_err().to_string(),
        "indexer is closed"
    );
    drop(first);
    let second = Indexer::new(root.path(), 2, Box::new(storage));
    assert_eq!(second.node_count(), 4);
    assert!(second.status().persistent);
    assert!(second.get_file_info("lib/util.go").is_some());
}

#[test]
fn entries_from_an_older_parser_are_parsed_again() {
    let root = project(&[("a.py", "def f():\n    pass\n")]);
    age_files(root.path());
    let storage = Shared::default();
    let first = Indexer::new(root.path(), 1, Box::new(storage.clone()));
    first.index("").unwrap();
    let mut stale = (*first.get_file_info("a.py").unwrap()).clone();
    drop(first);
    stale.parser_version = 0;
    stale.symbols = Vec::new();
    storage.save(&[Arc::new(stale)]).unwrap();
    let indexer = Indexer::new(root.path(), 1, Box::new(storage));
    indexer.index("").unwrap();
    let symbols: Vec<Symbol> = indexer.get_file_info("a.py").unwrap().symbols.clone();
    assert_eq!(symbols.len(), 1, "{symbols:?}");
}

#[test]
fn concurrent_queries_during_updates() {
    let root = sample_project();
    let indexer = indexed(root.path());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..50 {
                    indexer.get_related("main.go", 2, "both");
                    indexer.stats();
                    indexer.find_import_cycles(0);
                    indexer.build_repo_map(RepoMapOptions::default());
                }
            });
        }
        for i in 0..20 {
            let rel = format!("lib/gen{i}.go");
            write_file(
                root.path(),
                &rel,
                &format!("package lib\n\nfunc Gen{i}() {{}}\n"),
            );
            if i % 2 == 0 {
                indexer.index("").unwrap();
            } else {
                indexer.update_files(&[rel]).unwrap();
            }
        }
    });
    assert_eq!(indexer.node_count(), 24);
}

#[test]
fn resolve_path_stays_inside_the_project() {
    let root = project(&[]);
    let indexer = new_indexer(root.path());
    let absolute = indexer.root().join("x");
    for (input, want) in [
        ("a/b.go", "a/b.go"),
        ("./a/../c.go", "c.go"),
        (" d/ ", "d"),
        (".", "."),
        (absolute.to_str().unwrap(), "x"),
    ] {
        assert_eq!(indexer.resolve_path(input).unwrap(), want, "{input}");
    }
    let outside = tempfile::tempdir().unwrap().path().join("elsewhere.go");
    for bad in ["../escape.go", outside.to_str().unwrap(), "", "  "] {
        assert!(indexer.resolve_path(bad).is_err(), "{bad}");
    }
}

#[test]
fn tsconfig_aliases_and_esm_resolution() {
    let root = project(&[
        (
            "tsconfig.json",
            "{\n  // comment in tsconfig\n  \"compilerOptions\": {\n    \"baseUrl\": \".\",\n    \"paths\": {\n      \"@core/*\": [\"src/core/*\"],\n    }\n  }\n}",
        ),
        (
            "src/core/auth.ts",
            "export function verifyToken(t: string) { return t.length > 0; }\n",
        ),
        (
            "src/api/handler.ts",
            "import { verifyToken } from \"@core/auth\";\nimport { helper } from \"./helper.js\";\nexport function handle() { return verifyToken(helper()); }\n",
        ),
        (
            "src/api/helper.ts",
            "export function helper() { return 'ok'; }\n",
        ),
    ]);
    let indexer = indexed(root.path());
    assert_eq!(
        related(&indexer, "src/api/handler.ts", "dependencies"),
        ["src/api/helper.ts", "src/core/auth.ts"]
    );
}

#[test]
fn repo_map_ranks_imported_files_with_signatures() {
    let root = sample_project();
    let indexer = indexed(root.path());
    let map = indexer.build_repo_map(RepoMapOptions {
        max_tokens: 2000,
        ..RepoMapOptions::default()
    });
    assert_eq!((map.total_files, map.shown_files), (4, 4));
    assert!(
        map.rendered.starts_with(
            "# Repository Map (project — 4 indexed files, ranked by architectural centrality)\n\n"
        ),
        "{}",
        map.rendered
    );
    assert!(
        map.rendered.contains("func Add(a, b int) int"),
        "{}",
        map.rendered
    );
    let scoped = indexer.build_repo_map(RepoMapOptions {
        scope: "web".to_string(),
        max_files: 1,
        ..RepoMapOptions::default()
    });
    assert_eq!((scoped.total_files, scoped.shown_files), (2, 1));
    assert!(scoped
        .rendered
        .ends_with("\n... 1 additional files omitted (raise max_tokens or narrow scope).\n"));
}

#[test]
fn import_cycles_start_at_their_smallest_path() {
    let root = project(&[
        ("c.py", "import a\n"),
        ("b.py", "import c\n"),
        ("a.py", "import b\n"),
        ("d.py", "import e\n"),
        ("e.py", "import d\n"),
    ]);
    let indexer = indexed(root.path());
    let cycles = indexer.find_import_cycles(0);
    assert_eq!(
        cycles,
        [
            vec!["a.py", "b.py", "c.py", "a.py"],
            vec!["d.py", "e.py", "d.py"]
        ]
    );
    assert_eq!(indexer.find_import_cycles(1), cycles[..1]);
}

#[test]
fn parse_state_survives_the_graph() {
    let graph = Graph::from_files([FileSnapshot {
        path: "a.ts".to_string(),
        lexed: true,
        non_code: vec![1, 4],
        degraded: true,
        ..FileSnapshot::default()
    }]);
    let files = graph.files();
    assert!(files[0].lexed && files[0].degraded && files[0].non_code.len() == 2);
}

#[test]
fn a_file_the_parser_gave_up_on_says_so() {
    let root = project(&[("a.py", "def f():\n    pass\n")]);
    let storage = MemoryStorage::default();
    let file = |path: &str, degraded| {
        Arc::new(FileSnapshot {
            path: path.to_string(),
            degraded,
            ..FileSnapshot::default()
        })
    };
    storage
        .save(&[file("a.py", true), file("b.py", false)])
        .unwrap();
    let indexer = Indexer::new(root.path(), 2, Box::new(storage));
    assert_eq!(indexer.partly_parsed(), ["a.py"]);
    let context = indexer.get_file_context("a.py", "all");
    assert!(context.contains("Only partly parsed"), "{context}");
    let context = indexer.get_file_context("b.py", "all");
    assert!(!context.contains("partly"), "{context}");

    // Read again, it parses.
    indexer.index("").unwrap();
    assert!(indexer.partly_parsed().is_empty());
}

#[test]
fn helpers() {
    assert_eq!(estimate_tokens(""), 0);
    assert_eq!(estimate_tokens("héllo"), 2);
    assert_eq!(normalize_language_filter(" C# "), "cs");
    assert_eq!(normalize_language_filter("Elixir"), "elixir");
    assert_eq!(language_name("zig"), "zig");
    assert!(in_scope("a/b", "a") && in_scope("a", "a") && !in_scope("ab", "a"));
    assert!(is_generated(
        "// Code generated by protoc. DO NOT EDIT.\npackage x\n"
    ));
    assert!(is_secret_file("a/.env.local") && !is_secret_file(".env.example"));
    assert!(is_secret_file("certs/server.PEM"));
    for (millis, want) in [
        (0, "0s"),
        (12, "12ms"),
        (1500, "1.5s"),
        (60_000, "1m0s"),
        (3_600_001, "1h0m0.001s"),
    ] {
        assert_eq!(format_duration(Duration::from_millis(millis)), want);
    }
    assert!(dependency_note("a.go").is_empty());
}

#[cfg(unix)]
mod symlinks {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn are_never_indexed() {
        let outside = project(&[
            ("private.py", "SECRET = 'OUTSIDE-MARKER'\n"),
            ("dir/inner.py", "SECRET = 'OUTSIDE-MARKER'\n"),
        ]);
        for use_git in [true, false] {
            let root = project(&[
                ("app.py", "def main():\n    pass\n"),
                (".env", "DB_PASSWORD=ENV-MARKER\n"),
                ("pkg/real.py", "X = 1\n"),
            ]);
            let at = |rel: &str| root.path().join(rel);
            if use_git {
                let git = |args: &[&str]| {
                    std::process::Command::new("git")
                        .args(args)
                        .current_dir(root.path())
                        .status()
                        .is_ok_and(|status| status.success())
                };
                if !(git(&["init", "-q"]) && git(&["add", "pkg/real.py"])) {
                    continue;
                }
            }
            symlink(outside.path().join("private.py"), at("leak.py")).unwrap();
            symlink(".env", at("settings.py")).unwrap();
            symlink(outside.path().join("dir"), at("linked")).unwrap();
            // A tracked directory later replaced by a link is still listed by git.
            fs::remove_dir_all(at("pkg")).unwrap();
            write_file(outside.path(), "pkg/real.py", "SECRET = 'OUTSIDE-MARKER'\n");
            symlink(outside.path().join("pkg"), at("pkg")).unwrap();

            let indexer = indexed(root.path());
            // The watcher path must apply the same rule.
            indexer
                .update_files(&["leak.py", "settings.py", "linked/inner.py", "pkg/real.py"])
                .unwrap();
            assert_eq!(paths(&indexer), ["app.py"], "git={use_git}");
        }
    }

    #[test]
    fn replacing_a_file_removes_it_from_the_index() {
        let root = project(&[("a.py", "X = 1\n"), (".env", "TOKEN=ENV-MARKER\n")]);
        let indexer = indexed(root.path());
        fs::remove_file(root.path().join("a.py")).unwrap();
        symlink(".env", root.path().join("a.py")).unwrap();
        indexer.update_files(&["a.py"]).unwrap();
        assert!(indexer.get_file_info("a.py").is_none());
    }
}

#[test]
fn non_git_project_honors_gitignore() {
    let root = project(&[
        (
            ".gitignore",
            "# local\nsecret_local.py\ngenerated/\n*.log.js\n/only_root.py\ndocs/**/draft.py\n*.tmp.py\n!keep.tmp.py\n",
        ),
        ("sub/.gitignore", "local.py\n!secret_local.py\n"),
    ]);
    for rel in [
        "app.py",
        "secret_local.py",
        "generated/big.py",
        "a/generated/big.py",
        "bundle.log.js",
        "only_root.py",
        "a/only_root.py",
        "docs/draft.py",
        "docs/x/y/draft.py",
        "x.tmp.py",
        "keep.tmp.py",
        "sub/local.py",
        "local.py",
        "sub/secret_local.py",
        "build/out.py",
        ".hidden/x.py",
    ] {
        write_file(root.path(), rel, "x = 1\n");
    }
    let indexer = new_indexer(root.path());
    if super::discover::is_git_work_tree(root.path()) {
        return; // the temporary directory is inside a git repository
    }
    let want = [
        "a/only_root.py",
        "app.py",
        "keep.tmp.py",
        "local.py",
        "sub/secret_local.py",
    ];
    indexer.index("").unwrap();
    assert_eq!(paths(&indexer), want);
    indexer
        .update_files(&[
            "secret_local.py",
            "generated/big.py",
            "sub/local.py",
            "build/out.py",
        ])
        .unwrap();
    indexer.index("generated").unwrap();
    assert_eq!(paths(&indexer), want);
}

#[test]
fn indexer_is_shared_between_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Indexer>();
}

fn cycles_of(files: &[(&str, &str)]) -> Vec<String> {
    let root = project(files);
    let cycles = indexed(root.path()).find_import_cycles(0);
    cycles.iter().map(|c| c.join(" -> ")).collect()
}

#[test]
fn imports_that_cannot_cycle_are_not_reported_as_cycles() {
    let found = cycles_of(&[
        // A package re-exports from a module that imports a sibling.
        ("pkg/__init__.py", "from .a import run\n"),
        (
            "pkg/a.py",
            "from . import b\ndef run():\n    return b.val()\n",
        ),
        ("pkg/b.py", "def val():\n    return 1\n"),
        // The same written with absolute imports.
        ("abs/__init__.py", "from abs.a import run\n"),
        ("abs/a.py", "from abs import b\ndef run(): pass\n"),
        ("abs/b.py", ""),
        // Only the type checker follows one direction.
        ("models.py", "import views\n"),
        (
            "views.py",
            "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from models import User\n    import models\n",
        ),
        (
            "x.ts",
            "import type { Y } from './y';\nexport interface X { y?: Y }\n",
        ),
        (
            "y.ts",
            "import { type X } from './x';\nexport type { X } from './x';\nexport interface Y { x?: X }\n",
        ),
        (
            "z.ts",
            "export const load = (w: typeof import('./w')) => w;\n",
        ),
        ("w.ts", "import { load } from './z';\nexport const w = load;\n"),
        // Files of one package use each other.
        ("go.mod", "module ex.com/m\n"),
        ("g/a.go", "package g\n\ntype A struct{ b *B }\n"),
        ("g/b.go", "package g\n\ntype B struct{ a *A }\n"),
        ("j/Node.java", "package j;\nclass Node { Edge e; }\n"),
        ("j/Edge.java", "package j;\nclass Edge { Node n; }\n"),
        // Two C files that call each other include only headers.
        ("c/a.h", "void a(void);\n"),
        ("c/b.h", "void b(void);\n"),
        ("c/a.c", "#include \"b.h\"\nvoid a(void) { b(); }\n"),
        ("c/b.c", "#include \"a.h\"\nvoid b(void) { a(); }\n"),
    ]);
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn real_import_cycles_are_still_reported() {
    let found = cycles_of(&[
        // The package itself is needed, not just a submodule of it.
        ("pkg/__init__.py", "from .a import run\nNAME = 1\n"),
        ("pkg/a.py", "from . import NAME, b\ndef run(): pass\n"),
        ("pkg/b.py", ""),
        ("star/__init__.py", "from .a import run\n"),
        ("star/a.py", "from . import *\ndef run(): pass\n"),
        // From outside, importing a submodule runs the package first.
        ("outer/__init__.py", "import user\n"),
        ("outer/mod.py", ""),
        ("user.py", "from outer import mod\n"),
        // A value import beside the type import.
        (
            "x.ts",
            "import type { Y } from './y';\nimport { y } from './y';\nexport const x = 1;\n",
        ),
        (
            "y.ts",
            "import { x, type X } from './x';\nexport const y = x;\n",
        ),
    ]);
    assert_eq!(
        found,
        [
            "outer/__init__.py -> user.py -> outer/__init__.py",
            "pkg/__init__.py -> pkg/a.py -> pkg/__init__.py",
            "star/__init__.py -> star/a.py -> star/__init__.py",
            "x.ts -> y.ts -> x.ts",
        ]
    );
}

#[test]
fn file_context_lists_what_a_module_passes_on() {
    let root = project(&[
        ("money.ts", "export function formatMoney() {}\nexport default 1;\n"),
        ("dates/index.ts", "export * from './day';\n"),
        (
            "dates/day.ts",
            "export const day = 1;\nexport * from '.';\n",
        ),
        (
            "index.ts",
            "export * from './money';\nexport * from './dates';\nexport * as text from './text';\nexport * from 'lodash';\n",
        ),
        ("text.ts", "export const trim = 1;\n"),
        (
            "pkg/__init__.py",
            "from typing import List\nfrom .m import Order\n__all__ = [\"Order\"]\n__all__ += (\"Extra\",)\n",
        ),
        ("pkg/m.py", "class Order: pass\nclass Hidden: pass\n"),
        (
            "lib/__init__.py",
            "from typing import List\nfrom .m import Order as Purchase, _private\nfrom lib.n import thing\nfrom . import m\nfrom .n import *\n",
        ),
        ("lib/m.py", "class Order: pass\n"),
        ("lib/n.py", "def thing(): pass\ndef more(): pass\n"),
    ]);
    let indexer = indexed(root.path());
    let exports = |file: &str| {
        let context = indexer.get_file_context(file, "exports");
        let (_, listed) = context.split_once("\nExports:\n").unwrap_or_default();
        listed.replace("  - ", "").trim_end().replace('\n', " ")
    };
    assert_eq!(exports("index.ts"), "text * from lodash formatMoney day");
    assert_eq!(exports("dates/index.ts"), "day");
    assert_eq!(exports("pkg/__init__.py"), "Order Extra");
    assert_eq!(exports("lib/__init__.py"), "Purchase thing m more");

    // A change to the module behind a barrel shows up.
    write_file(
        root.path(),
        "money.ts",
        "export function formatPrice() {}\n",
    );
    indexer.index("").unwrap();
    assert_eq!(exports("index.ts"), "text * from lodash formatPrice day");
}

#[test]
fn links_without_imports_follow_edits() {
    let root = project(&[
        ("go.mod", "module ex.com/m\n"),
        ("s/item.go", "package s\n\ntype Item struct{}\n"),
        ("s/use.go", "package s\n\nfunc use() {}\n"),
    ]);
    let indexer = indexed(root.path());
    assert!(related(&indexer, "s/item.go", "dependents").is_empty());
    write_file(
        root.path(),
        "s/use.go",
        "package s\n\nfunc use(i Item) {}\n",
    );
    indexer
        .update_files(&[root.path().join("s/use.go")])
        .unwrap();
    assert_eq!(related(&indexer, "s/item.go", "dependents"), ["s/use.go"]);
    write_file(
        root.path(),
        "s/item.go",
        "package s\n\ntype Other struct{}\n",
    );
    indexer
        .update_files(&[root.path().join("s/item.go")])
        .unwrap();
    assert!(related(&indexer, "s/item.go", "dependents").is_empty());
}

#[test]
fn links_without_imports_are_saved() {
    let root = project(&[
        ("go.mod", "module ex.com/m\n"),
        ("s/a.go", "package s\n\ntype A struct{ b *B }\n"),
        ("s/b.go", "package s\n\ntype B struct{ a *A }\n"),
    ]);
    let storage = Shared::default();
    let first = Indexer::new(root.path(), 2, Box::new(storage.clone()));
    first.index("").unwrap();
    first.close().unwrap();
    // Loaded without a scan, the edges and what they may not do are intact.
    let second = Indexer::new(root.path(), 2, Box::new(storage));
    assert_eq!(related(&second, "s/a.go", "dependencies"), ["s/b.go"]);
    assert!(second.find_import_cycles(0).is_empty());
}

#[test]
fn secrets_are_masked_wherever_signatures_are_shown() {
    let root = tempfile::tempdir().unwrap();
    let long = "k".repeat(300);
    let files = [
        (
            "a.ts",
            format!(
                "export const API_KEY = 'sk_live_4eC39HqLyjWZpGfa1';\n\
                 export function login(user, password = 'hunter2hunter2') {{}}\n\
                 export const SECRET = '{long}';\n\
                 export const KEY_NAME = 'name';\n"
            ),
        ),
        (
            "b.py",
            "# Log in with password = 'Sup3r!pass'.\ndef login():\n    pass\nDB_PASSWORD = 'qwerty123'\n"
                .to_string(),
        ),
    ];
    for (name, content) in &files {
        fs::write(root.path().join(name), content).unwrap();
    }
    let index = Indexer::new(root.path(), 2, Box::new(MemoryStorage::default()));
    index.index("").unwrap();

    let mut shown = index.build_repo_map(RepoMapOptions::default()).rendered;
    shown.push_str(&index.get_file_context("a.ts", "all"));
    shown.push_str(&index.get_file_context("b.py", "all"));
    let found = index.find_symbols(&SymbolSearchOptions {
        query: "login".to_string(),
        ..SymbolSearchOptions::default()
    });
    for symbol in found.iter().map(|m| &m.symbol) {
        shown.push_str(&format!("{} {}\n", symbol.signature, symbol.doc));
    }
    for secret in [
        "sk_live_4eC",
        "hunter2",
        "kkkkkkkk",
        "Sup3r!pass",
        "qwerty123",
    ] {
        assert!(!shown.contains(secret), "{secret} in:\n{shown}");
    }
    assert!(
        shown.contains("export const API_KEY = '[REDACTED]'"),
        "{shown}"
    );
    assert!(shown.contains("export const KEY_NAME = 'name'"), "{shown}");
    // The file itself is indexed as written.
    let file = index.get_file_info("a.ts").unwrap();
    assert!(file.content.contains("hunter2hunter2"));
}

#[test]
fn directories_indexed_by_name_are_kept_over_the_cap() {
    let root = project(&[
        ("a/one.py", "def one():\n    pass\n"),
        ("a/two.py", "def two():\n    pass\n"),
        ("b/three.py", "def three():\n    pass\n"),
        ("z/last.py", "def the_entrypoint():\n    pass\n"),
    ]);
    let mut indexer = new_indexer(root.path());
    indexer.max_files = 2;
    assert!(indexer.index("").unwrap().truncated);
    assert_eq!(paths(&indexer), ["a/one.py", "a/two.py"]);
    let note = indexer.truncation_note();
    assert!(note.contains("4 source files and only 2"), "{note}");

    let rescan = |indexer: &Indexer| indexer.ensure_fresh(Some(Duration::ZERO)).unwrap();
    assert!(!indexer.index("z").unwrap().truncated);
    rescan(&indexer);
    assert_eq!(paths(&indexer), ["a/one.py", "z/last.py"]);
    // The directory named last comes first.
    indexer.index("b").unwrap();
    rescan(&indexer);
    assert_eq!(paths(&indexer), ["b/three.py", "z/last.py"]);
    indexer.index("z").unwrap();
    assert!(!indexer.index("a").unwrap().truncated);
    rescan(&indexer);
    assert_eq!(paths(&indexer), ["a/one.py", "a/two.py"]);

    indexer.max_files = 4;
    rescan(&indexer);
    assert_eq!(indexer.node_count(), 4);
    assert_eq!(indexer.truncation_note(), "");
}

#[test]
fn a_changed_settings_file_relinks_the_imports() {
    let root = project(&[
        ("go.mod", "module example.com/other\n"),
        ("lib/lib.go", "package lib\n\nfunc Add() {}\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/app/lib\"\n\nfunc main() { lib.Add() }\n",
        ),
        ("web/b.ts", "export const b = 1;\n"),
        ("web/a.ts", "import { b } from '@web/b';\n"),
    ]);
    age_files(root.path());
    let indexer = indexed(root.path());
    assert!(related(&indexer, "main.go", "dependencies").is_empty());
    assert!(related(&indexer, "web/a.ts", "dependencies").is_empty());

    // No indexed file changes: only what imports are resolved through.
    write_file(root.path(), "go.mod", "module example.com/app\n");
    let result = indexer.index("").unwrap();
    assert!(!result.changed(), "{result:?}");
    assert_eq!(related(&indexer, "main.go", "dependencies"), ["lib/lib.go"]);

    write_file(
        root.path(),
        "tsconfig.json",
        r#"{"compilerOptions": {"paths": {"@web/*": ["web/*"]}}}"#,
    );
    indexer.index("").unwrap();
    assert_eq!(related(&indexer, "web/a.ts", "dependencies"), ["web/b.ts"]);
    fs::remove_file(root.path().join("tsconfig.json")).unwrap();
    indexer.index("").unwrap();
    assert!(related(&indexer, "web/a.ts", "dependencies").is_empty());

    // Nothing left to notice: the graph is not replaced again.
    age_files(root.path());
    indexer.index("").unwrap();
    let generation = indexer.snapshot().generation;
    indexer.index("").unwrap();
    assert_eq!(indexer.snapshot().generation, generation);
}

#[test]
fn settings_changed_while_stopped_relink_a_saved_index() {
    let root = project(&[
        ("go.mod", "module example.com/other\n"),
        ("lib/lib.go", "package lib\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/app/lib\"\n",
        ),
    ]);
    let keys = tempfile::tempdir().unwrap();
    let open = || {
        let storage = crate::storage::DiskStorage::open(root.path(), Some(keys.path())).unwrap();
        let indexer = Indexer::new(root.path(), 2, Box::new(storage));
        indexer.index("").unwrap();
        indexer
    };
    age_files(root.path());
    assert!(related(&open(), "main.go", "dependencies").is_empty());
    write_file(root.path(), "go.mod", "module example.com/app\n");
    age_files(root.path());
    assert_eq!(related(&open(), "main.go", "dependencies"), ["lib/lib.go"]);
}

/// Coarse timestamps can give two writes the same modification time.
#[test]
fn a_second_write_of_the_same_size_and_time_is_seen() {
    let root = project(&[("a.py", "def one():\n    pass\n")]);
    let path = root.path().join("a.py");
    let written = SystemTime::now() - Duration::from_millis(500);
    let set_time = |time| {
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(time).unwrap();
    };
    set_time(written);
    let indexer = indexed(root.path());

    write_file(root.path(), "a.py", "def two():\n    pass\n");
    set_time(written);
    // Past the window, where the size and times alone would be trusted.
    std::thread::sleep(Duration::from_millis(1600));
    indexer.index("").unwrap();
    assert!(indexer
        .get_file_info("a.py")
        .unwrap()
        .content
        .contains("two"));
}

#[cfg(unix)]
#[test]
fn a_file_renamed_over_one_of_the_same_size_and_time_is_seen() {
    let root = project(&[("a.py", "a = 1\n"), ("b.py", "b = 2\n")]);
    age_files(root.path());
    let time = fs::metadata(root.path().join("a.py"))
        .unwrap()
        .modified()
        .unwrap();
    let file = fs::File::options()
        .write(true)
        .open(root.path().join("b.py"))
        .unwrap();
    file.set_modified(time).unwrap();
    let indexer = indexed(root.path());

    std::thread::sleep(Duration::from_millis(20));
    fs::rename(root.path().join("a.py"), root.path().join("b.py")).unwrap();
    indexer.index("").unwrap();
    assert_eq!(indexer.get_file_info("b.py").unwrap().content, "a = 1\n");
    assert_eq!(paths(&indexer), ["b.py"]);
}

#[test]
fn a_file_replaced_by_a_directory_leaves_the_index() {
    let root = project(&[("pkg.py", "x = 1\n"), ("kept.py", "y = 1\n")]);
    let indexer = indexed(root.path());
    fs::remove_file(root.path().join("pkg.py")).unwrap();
    write_file(root.path(), "pkg.py/inner.py", "z = 1\n");
    indexer.prune(&["pkg.py"]).unwrap();
    assert_eq!(paths(&indexer), ["kept.py"]);
}

#[test]
fn updates_leave_other_repositories_alone_like_scans() {
    let root = project(&[("a.py", "x = 1\n")]);
    let git = |dir: &Path| {
        let done = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(done.success());
    };
    git(root.path());
    let indexer = indexed(root.path());
    write_file(root.path(), "nested/theirs.py", "y = 1\n");
    git(&root.path().join("nested"));
    write_file(root.path(), "[id].py", "z = 1\n");
    indexer
        .update_files(&["nested/theirs.py", "[id].py"])
        .unwrap();
    assert_eq!(paths(&indexer), ["[id].py", "a.py"]);
    indexer.index("").unwrap();
    assert_eq!(paths(&indexer), ["[id].py", "a.py"]);
}
