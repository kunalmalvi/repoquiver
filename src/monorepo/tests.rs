use std::path::PathBuf;

use super::*;

fn write(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

fn text(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

/// `root` joined with a slash-separated path, using the platform's separator.
fn under(root: &impl AsRef<std::path::Path>, path: &str) -> std::path::PathBuf {
    path.split('/')
        .fold(root.as_ref().to_path_buf(), |full, part| full.join(part))
}

#[test]
fn workspaces_stay_inside_the_project() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("repo");
    write(parent.path(), "sibling/package.json", "{}");
    write(&root, "packages/a/package.json", "{}");
    write(
        &root,
        "package.json",
        r#"{"workspaces":["../*","packages/*","*/../../*","/etc","!x"," "]}"#,
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        parent.path().join("sibling"),
        under(&root, "packages/linked"),
    )
    .unwrap();
    let found = MonorepoDetector::new()
        .detect_project(&root, &INDICATORS)
        .unwrap();
    assert_eq!(found.modules, [text(under(&root, "packages/a"))]);
}

#[test]
fn oversized_workspace_patterns_are_ignored() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "packages/a/package.json", "{}");
    // These would recurse once per element.
    let deep = "*/".repeat(50_000);
    let long = "a".repeat(2000);
    write(
        root.path(),
        "package.json",
        &format!(r#"{{"workspaces":["{deep}x","{long}","packages/*"]}}"#),
    );
    let found = MonorepoDetector::new()
        .detect_project(root.path(), &INDICATORS)
        .unwrap();
    assert_eq!(found.modules, [text(under(&root.path(), "packages/a"))]);
}

#[cfg(unix)]
#[test]
fn globbing_through_links_back_up_the_tree_ends() {
    let root = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        std::os::unix::fs::symlink(".", root.path().join(name)).unwrap();
    }
    // 3^30 directories without a limit.
    let pattern = ["*"; 30].join("/");
    write(
        root.path(),
        "package.json",
        &format!(r#"{{"workspaces":["{pattern}"]}}"#),
    );
    assert!(MonorepoDetector::new()
        .detect_project(root.path(), &INDICATORS)
        .is_some());
}

#[cfg(unix)]
#[test]
fn manifests_that_link_to_devices_are_not_read() {
    for name in ["package.json", "Cargo.toml"] {
        for target in ["/dev/zero", "/dev/stdin"] {
            let root = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(target, root.path().join(name)).unwrap();
            MonorepoDetector::new().detect(root.path()).unwrap();
            assert_eq!(detect_monorepo_type(root.path()), None, "{name} {target}");
        }
    }
}

#[test]
fn workspace_patterns_follow_go_globs() {
    let root = tempfile::tempdir().unwrap();
    for dir in [
        "apps/web",
        "apps/.hidden",
        "libs/a1",
        "libs/b2",
        "libs/c3",
        "tool",
    ] {
        fs::create_dir_all(root.path().join(dir)).unwrap();
    }
    write(root.path(), "apps/file", "");
    write(
        root.path(),
        "package.json",
        r#"{"workspaces":{"packages":["tool","libs/[^c]?","*/w*","apps/**","libs/a*","x[","missing"]}}"#,
    );
    let found = MonorepoDetector::new()
        .detect_project(root.path(), &INDICATORS)
        .unwrap();
    // Matches keep pattern order; "apps/**" adds only the hidden directory,
    // because "apps/web" is already listed and "apps/file" is not a directory.
    let want: Vec<String> = ["tool", "libs/a1", "libs/b2", "apps/web", "apps/.hidden"]
        .iter()
        .map(|dir| text(under(&root.path(), dir)))
        .collect();
    assert_eq!(found.modules, want);
}

#[test]
fn wildcard_matching() {
    let matches = |pattern: &str, name: &str| {
        parse_pattern(pattern).is_some_and(|tokens| matches_tokens(&tokens, name))
    };
    assert!(matches("*", ".x") && matches("a*b*c", "aXXbYbc") && matches("*.go", "é.go"));
    assert!(matches("[a-c]?", "b1") && matches("a**", "a"));
    // A backslash separates directories on Windows instead of escaping.
    assert!(cfg!(windows) || matches("\\*", "*"));
    assert!(!matches("a*b", "ac") && !matches("?", "") && !matches("[^a]", "a"));
    for bad in ["[", "[]", "[a-", "[-a]"] {
        assert!(parse_pattern(bad).is_none(), "{bad}");
    }
    for bad in ["a\\"].iter().filter(|_| !cfg!(windows)) {
        assert!(parse_pattern(bad).is_none(), "{bad}");
    }
}

#[test]
fn workspace_lists_that_go_rejects_are_ignored() {
    let root = tempfile::tempdir().unwrap();
    for (content, want) in [
        (r#"{"workspaces":["a",null]}"#, vec!["a", ""]),
        (r#"{"workspaces":["a",1]}"#, vec![]),
        (r#"{"workspaces":"a"}"#, vec![]),
        (r#"{"workspaces":null}"#, vec![]),
        ("[]", vec![]),
        ("{oops", vec![]),
    ] {
        write(root.path(), "package.json", content);
        assert_eq!(read_package_json_workspaces(root.path()), want, "{content}");
    }
}

#[test]
fn primary_language_follows_the_source_files() {
    let cases: [(&[&str], &str); 4] = [
        (&["a.go", "b.go", "web/x.js"], "go"),
        (&["a.ts", "b.ts", "tool/x.go"], "javascript"),
        (&[], "go"),
        (&["a.go", "node_modules/a.js", "node_modules/b.js"], "go"),
    ];
    for (files, want) in cases {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), "go.mod", "module x\n");
        write(root.path(), "package.json", "{}");
        for file in files {
            write(root.path(), file, "x");
        }
        let detector = MonorepoDetector::new();
        // The order of a caller's list must not change the answer.
        for indicators in [&INDICATORS[..], &["package.json", "go.mod"]] {
            assert_eq!(
                detector
                    .detect_project(root.path(), indicators)
                    .unwrap()
                    .kind,
                want
            );
        }
        assert_eq!(detector.detect(root.path()).unwrap()[0].kind, want);
    }
}

#[test]
fn detect_lists_nested_projects_in_walk_order() {
    let root = tempfile::tempdir().unwrap();
    for file in [
        "Cargo.toml",
        "b/pom.xml",
        "a/z/go.mod",
        "a/pyproject.toml",
        "a/go.mod",
        ".hidden/go.mod",
        "vendor/x/go.mod",
        "c/build.gradle.kts",
        "d/readme",
    ] {
        write(root.path(), file, "");
    }
    let projects = MonorepoDetector::new().detect(root.path()).unwrap();
    let summary: Vec<(&str, &str, &str)> = projects
        .iter()
        .map(|p| (p.path.as_str(), p.kind.as_str(), p.language.as_str()))
        .collect();
    let at = |rel: &str| text(under(&root.path(), rel));
    let (a, z, b, c) = (at("a"), at("a/z"), at("b"), at("c"));
    let top = text(root.path().to_path_buf());
    assert_eq!(
        summary,
        [
            (top.as_str(), "rust", "Rust"),
            (a.as_str(), "go", "Go"),
            (z.as_str(), "go", "Go"),
            (b.as_str(), "maven", "Java"),
            (c.as_str(), "gradle", "Java/Kotlin"),
        ]
    );
    assert_eq!(projects[1].name, "a");
    assert!(MonorepoDetector::new()
        .detect(root.path().join("missing"))
        .is_err());
}

#[test]
fn monorepo_types() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(detect_monorepo_type(root.path()), None);
    write(root.path(), "Cargo.toml", "[workspace]\n");
    assert_eq!(detect_monorepo_type(root.path()), Some("Cargo workspace"));
    write(root.path(), "package.json", r#"{"workspaces":["p/*"]}"#);
    assert_eq!(
        detect_monorepo_type(root.path()),
        Some("npm/yarn workspaces")
    );
    write(root.path(), "settings.gradle", "");
    assert_eq!(detect_monorepo_type(root.path()), Some("Gradle"));
    write(root.path(), "go.work", "");
    assert_eq!(detect_monorepo_type(root.path()), Some("Go workspace"));
}
