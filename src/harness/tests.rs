use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::markdown::{
    marked, CURSOR_FRONTMATTER, MARKER_END, MARKER_START, RELEASED_RULES, WORKBENCH_RULES,
};
use super::*;

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn put(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

fn get(root: &Path, rel: &str) -> String {
    String::from_utf8(fs::read(root.join(rel)).unwrap()).unwrap()
}

/// Every file and link below root.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .map(Result::unwrap)
        .filter(|entry| !entry.file_type().is_dir())
        .map(|entry| {
            let content = if entry.file_type().is_symlink() {
                format!("-> {}", fs::read_link(entry.path()).unwrap().display()).into_bytes()
            } else {
                fs::read(entry.path()).unwrap()
            };
            (entry.into_path(), content)
        })
        .collect()
}

fn options(root: &Path, harness: &str) -> Options {
    Options {
        project_root: root.to_path_buf(),
        harness: harness.to_string(),
        home_dir: Some(root.to_path_buf()),
        ..Options::default()
    }
}

fn remove(root: &Path) -> anyhow::Result<UninstallResult> {
    uninstall(&Options {
        project_root: root.to_path_buf(),
        ..Options::default()
    })
}

#[test]
fn auto_detect_and_non_destructive_install() {
    let (root, home) = (temp(), temp());
    let root = root.path();
    put(root, "CLAUDE.md", "# My Team Rules\nKeep commits atomic.\n");
    put(
        root,
        ".mcp.json",
        r#"{"mcpServers":{"other":{"command":"echo"}}}"#,
    );
    fs::create_dir_all(home.path().join(".cursor")).unwrap();

    let result = install(&Options {
        home_dir: Some(home.path().to_path_buf()),
        transport: "stdio-go".into(),
        ..options(root, "auto")
    })
    .unwrap();
    assert!(result.written_files.len() >= 4, "{result:?}");
    assert_eq!(result.selected_harnesses, ["claude", "cursor", "universal"]);

    let claude = get(root, "CLAUDE.md");
    assert!(
        claude.contains("# My Team Rules") && claude.contains("sync_after_edit"),
        "{claude}"
    );
    let mcp = get(root, ".mcp.json");
    assert!(
        mcp.contains("\"other\"") && mcp.contains("\"repoquiver\""),
        "{mcp}"
    );
    assert!(installed(root).len() >= 2, "{:?}", installed(root));

    let result = remove(root).unwrap();
    assert!(!result.cleaned_files.is_empty() || !result.removed_files.is_empty());
    let claude = get(root, "CLAUDE.md");
    assert!(
        claude.contains("# My Team Rules") && !claude.contains("REPOQUIVER:AUTO:START"),
        "{claude}"
    );
    let mcp = get(root, ".mcp.json");
    assert!(
        mcp.contains("\"other\"") && !mcp.contains("\"repoquiver\""),
        "{mcp}"
    );
}

#[test]
fn dry_run_does_not_write_files() {
    let root = temp();
    let result = install(&Options {
        dry_run: true,
        ..options(root.path(), "universal")
    })
    .unwrap();
    assert!(
        result.dry_run && !result.written_files.is_empty(),
        "{result:?}"
    );
    assert!(snapshot(root.path()).is_empty());
}

#[test]
fn unparsable_config_aborts_without_changes() {
    for (name, rel, content) in [
        (
            "comment",
            ".vscode/mcp.json",
            "{\n  // mine\n  \"servers\": {}\n}\n",
        ),
        (
            "trailing comma",
            ".claude/settings.json",
            r#"{"permissions": {"allow": [],},}"#,
        ),
        (
            "trailing data",
            ".mcp.json",
            r#"{"mcpServers":{}} {"more":1}"#,
        ),
        ("null", ".mcp.json", "null"),
        ("array", ".cursor/mcp.json", "[1]"),
        (
            "servers not object",
            ".windsurf/mcp.json",
            r#"{"mcpServers": []}"#,
        ),
        (
            "hooks not object",
            ".claude/settings.json",
            r#"{"hooks": "off"}"#,
        ),
        (
            "hook list",
            ".claude/settings.json",
            r#"{"hooks": {"PostToolUse": {}}}"#,
        ),
    ] {
        let root = temp();
        let root = root.path();
        put(root, "CLAUDE.md", "# Mine\n");
        put(root, rel, content);
        let before = snapshot(root);
        for dry_run in [true, false] {
            let error = install(&Options {
                dry_run,
                ..options(root, "all")
            })
            .unwrap_err()
            .to_string();
            assert!(error.contains(rel), "{name}: {error}");
            assert!(
                error.ends_with("(no files were changed)"),
                "{name}: {error}"
            );
            assert_eq!(before, snapshot(root), "{name}");
        }
    }
}

#[test]
fn file_where_a_directory_is_needed() {
    let root = temp();
    let root = root.path();
    put(root, ".claude", "a file, not a directory\n");
    let before = snapshot(root);
    let error = install(&options(root, "claude")).unwrap_err().to_string();
    assert_eq!(
        error,
        "refusing to write .claude/settings.json: .claude is not a directory (no files were changed)"
    );
    assert_eq!(before, snapshot(root));
    remove(root).expect("uninstall has nothing to do there");
}

#[test]
fn uninstall_aborts_on_unparsable_config_that_mentions_us() {
    let root = temp();
    let root = root.path();
    install(&options(root, "all")).unwrap();
    put(
        root,
        ".vscode/mcp.json",
        "{ // c\n\"servers\":{\"repoquiver\":{}}}",
    );
    let before = snapshot(root);
    assert!(remove(root).is_err());
    assert_eq!(before, snapshot(root));
}

#[test]
fn merge_keeps_bom_files_numbers_and_mode() {
    let root = temp();
    let root = root.path();
    put(
        root,
        ".mcp.json",
        "\u{feff}{\"mcpServers\":{\"other\":{\"id\":12345678901234567890}}}",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root.join(".mcp.json"), fs::Permissions::from_mode(0o600)).unwrap();
    }
    install(&options(root, "claude")).unwrap();
    let merged = get(root, ".mcp.json");
    for want in ["\"other\"", "12345678901234567890", "\"repoquiver\""] {
        assert!(merged.contains(want), "missing {want} in {merged}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(root.join(".mcp.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(snapshot(root)
        .keys()
        .all(|p| !p.to_string_lossy().ends_with(".tmp")));
}

#[cfg(unix)]
#[test]
fn links_outside_the_project_are_refused() {
    use std::os::unix::fs::symlink;
    for (name, link, is_dir, dangling) in [
        ("settings file", ".claude/settings.json", false, false),
        ("markdown file", "AGENTS.md", false, false),
        ("directory", ".claude", true, false),
        ("dangling", "AGENTS.md", false, true),
    ] {
        let (root, outside) = (temp(), temp());
        let (root, outside) = (root.path(), outside.path());
        let target = if is_dir {
            outside.to_path_buf()
        } else {
            outside.join("victim")
        };
        if !is_dir && !dangling {
            put(outside, "victim", "{}");
        }
        let link = root.join(link);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(&target, &link).unwrap();
        let (before, outside_before) = (snapshot(root), snapshot(outside));
        let error = install(&options(root, "all")).expect_err(name).to_string();
        assert!(error.starts_with("refusing to write "), "{name}: {error}");
        if dangling {
            assert!(error.contains("broken symlink: lstat "), "{error}");
            assert!(error.contains(": no such file or directory"), "{error}");
        }
        assert_eq!(before, snapshot(root), "{name}");
        assert_eq!(outside_before, snapshot(outside), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_link_loop_is_refused() {
    let root = temp();
    std::os::unix::fs::symlink("AGENTS.md", root.path().join("AGENTS.md")).unwrap();
    let error = install(&options(root.path(), "universal"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("AGENTS.md"), "{error}");
}

#[cfg(unix)]
#[test]
fn uninstall_does_not_write_through_outside_links() {
    let (root, outside) = (temp(), temp());
    let block = marked(AUTONOMOUS_RULES) + "mine\n";
    put(outside.path(), "rules.md", &block);
    std::os::unix::fs::symlink(
        outside.path().join("rules.md"),
        root.path().join("AGENTS.md"),
    )
    .unwrap();
    assert!(remove(root.path()).is_err());
    assert_eq!(get(outside.path(), "rules.md"), block);
}

#[cfg(unix)]
#[test]
fn links_inside_the_project_are_kept() {
    let root = temp();
    let root = root.path();
    put(root, "CLAUDE.md", "");
    std::os::unix::fs::symlink("CLAUDE.md", root.join("AGENTS.md")).unwrap();
    install(&options(root, "all")).unwrap();
    assert_eq!(get(root, "CLAUDE.md").matches(MARKER_START).count(), 1);
    remove(root).unwrap();
    assert!(
        fs::symlink_metadata(root.join("AGENTS.md"))
            .unwrap()
            .is_symlink(),
        "the link must survive"
    );
    assert_eq!(get(root, "AGENTS.md"), "");
}

/// Every PostToolUse command in the settings file.
fn post_tool_commands(root: &Path) -> Vec<String> {
    let settings: serde_json::Value =
        serde_json::from_str(&get(root, ".claude/settings.json")).unwrap();
    settings["hooks"]["PostToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .map(|hook| hook["command"].as_str().unwrap().to_string())
        .collect()
}

/// A settings file with one hook group holding these commands.
fn settings_with(commands: &[&str]) -> String {
    let hooks: Vec<_> = commands
        .iter()
        .map(|c| serde_json::json!({"type": "command", "command": c}))
        .collect();
    serde_json::json!({"hooks": {"PostToolUse": [{"matcher": "Edit", "hooks": hooks}]}}).to_string()
}

const HTTP_HOOK: &str = r#"curl -fsS -X POST 'http://localhost:3000/api/harness/sync' -H "Content-Type: application/json" -d '{"trigger":"post-edit-hook","summary":"RepoQuiver PostToolUse auto-sync"}' >/dev/null 2>&1 || true"#;

#[test]
fn only_generated_hooks_are_removed() {
    let mine = [
        "echo repoquiver finished",
        "repoquiver doctor",
        r#"repoquiver sync --project . --summary "mine""#,
        r#"make lint; repoquiver sync --project "/p" --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true"#,
        "curl http://localhost/api/harness/sync",
    ];
    let generated = [
        r#"repoquiver sync --project "/old root" --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true"#,
        r#"'/p/repoquiver' sync --hook --project '/p' --summary "PostToolUse auto-sync" 2>/dev/null || true"#,
        r#"/opt/my tools/rq sync --project "/p" --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true"#,
        r#"C:\bin\repoquiver.exe sync --project "C:\\p" --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true"#,
        r#"curl -fsS -X POST "http://localhost:3000/api/harness/sync" -H "Content-Type: application/json" -d '{"trigger":"post-edit-hook","summary":"RepoQuiver PostToolUse auto-sync"}' >/dev/null 2>&1 || true"#,
        HTTP_HOOK,
    ];
    let all: Vec<&str> = generated.iter().chain(&mine).copied().collect();
    let root = temp();
    let root = root.path();
    put(root, ".claude/settings.json", &settings_with(&all));

    // Twice: init must replace its own hook, including the quoted form.
    for _ in 0..2 {
        install(&options(root, "claude")).unwrap();
        let got = post_tool_commands(root);
        assert_eq!(got.len(), mine.len() + 1, "{got:?}");
        assert_eq!(got[..mine.len()], mine);
    }
    remove(root).unwrap();
    assert_eq!(post_tool_commands(root), mine);
}

#[test]
fn http_transport_is_refused_without_changes() {
    let root = temp();
    put(root.path(), "CLAUDE.md", "# Mine\n");
    let before = snapshot(root.path());
    for transport in ["http", " HTTP "] {
        for dry_run in [true, false] {
            let options = Options {
                transport: transport.into(),
                dry_run,
                ..options(root.path(), "all")
            };
            let error = install(&options).unwrap_err().to_string();
            assert!(error.contains("http transport was removed"), "{error}");
            assert_eq!(before, snapshot(root.path()));
        }
    }
}

#[test]
fn an_unknown_transport_is_refused_without_changes() {
    let root = temp();
    let options = Options {
        transport: "sse".into(),
        ..options(root.path(), "all")
    };
    let error = install(&options).unwrap_err().to_string();
    assert!(error.contains("unsupported transport \"sse\""), "{error}");
    assert_eq!(snapshot(root.path()), snapshot(temp().path()));
}

/// What `init --transport http` of an earlier version left behind.
fn put_http_install(root: &Path) {
    let entry =
        r#"{"mcpServers":{"repoquiver":{"type":"http","url":"http://localhost:3000/mcp"}}}"#;
    put(root, ".mcp.json", entry);
    put(root, ".cursor/mcp.json", entry);
    put(root, ".claude/settings.json", &settings_with(&[HTTP_HOOK]));
}

#[test]
fn earlier_http_installs_are_removed_and_replaced() {
    let root = temp();
    let root = root.path();
    put_http_install(root);
    let result = remove(root).unwrap();
    assert_eq!(
        result.removed_files,
        [".mcp.json", ".claude/settings.json", ".cursor/mcp.json"]
    );
    assert!(snapshot(root).is_empty());

    put_http_install(root);
    install(&options(root, "claude")).unwrap();
    assert!(!get(root, ".mcp.json").contains("http"));
    let commands = post_tool_commands(root);
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(
        commands[0].contains(" sync --hook --project "),
        "{commands:?}"
    );
}

#[test]
fn markers_in_prose_are_not_blocks() {
    let root = temp();
    let root = root.path();
    let prose = format!("Do not edit between `{MARKER_START}` and the end.\nImportant rule.\n");
    put(root, "CLAUDE.md", &prose);
    for _ in 0..2 {
        install(&options(root, "claude")).unwrap();
    }
    let got = get(root, "CLAUDE.md");
    assert!(got.starts_with(&prose), "{got}");
    assert_eq!(got.matches(&format!("\n{MARKER_START}\n")).count(), 1);
    remove(root).unwrap();
    assert_eq!(get(root, "CLAUDE.md"), prose);
}

#[test]
fn unpaired_marker_aborts_without_changes() {
    for (name, content) in [
        ("start only", format!("a\n{MARKER_START}\nkeep me\n")),
        ("end only", format!("a\n{MARKER_END}\nkeep me\n")),
        (
            "reversed",
            format!("{MARKER_END}\nkeep me\n{MARKER_START}\n"),
        ),
        (
            "start twice",
            format!("{MARKER_START}\nkeep me\n{MARKER_START}\nx\n{MARKER_END}\n"),
        ),
    ] {
        let root = temp();
        put(root.path(), "CLAUDE.md", &content);
        let before = snapshot(root.path());
        assert!(
            install(&options(root.path(), "claude")).is_err(),
            "init must abort: {name}"
        );
        assert!(remove(root.path()).is_err(), "uninstall must abort: {name}");
        assert_eq!(before, snapshot(root.path()), "{name}");
    }
}

#[test]
fn text_that_is_not_utf8_is_carried_through() {
    let root = temp();
    let path = root.path().join("AGENTS.md");
    fs::write(&path, b"caf\xe9 \xff\n").unwrap();
    install(&options(root.path(), "universal")).unwrap();
    assert!(fs::read(&path)
        .unwrap()
        .starts_with(b"caf\xe9 \xff\n\n<!-- "));
    remove(root.path()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"caf\xe9 \xff\n");
}

#[test]
fn deeply_nested_config_is_rewritten() {
    let root = temp();
    let deep = format!("{{\"a\":{}{}}}", "[".repeat(2_000), "]".repeat(2_000));
    put(root.path(), ".mcp.json", &deep);
    install(&options(root.path(), "universal")).unwrap();
    assert!(get(root.path(), ".mcp.json").contains("repoquiver"));
}

#[cfg(unix)]
#[test]
fn hook_command_quotes_its_paths() {
    use std::os::unix::fs::PermissionsExt;
    let base = temp();
    let base = base.path();
    let root = base.join("my repo's $(touch INJECTED) `touch INJECTED`");
    let binary = base.join("bin dir/repoquiver");
    put(
        base,
        "bin dir/repoquiver",
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.args\"\n",
    );
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir_all(&root).unwrap();
    install(&Options {
        binary_path: binary.to_str().unwrap().to_string(),
        ..options(&root, "claude")
    })
    .unwrap();
    let commands = post_tool_commands(&root);
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(&commands[0])
        .current_dir(base)
        .status()
        .unwrap();
    assert!(status.success());
    let args = get(base, "bin dir/repoquiver.args");
    assert!(
        args.contains(&format!("--project\n{}\n", root.display())),
        "{args:?}"
    );
    assert!(!base.join("INJECTED").exists(), "the path was executed");
    assert!(
        GENERATED_HOOK.is_match(&commands[0]),
        "uninstall would not recognize {}",
        commands[0]
    );
}

#[test]
fn hand_written_cursor_rule_is_left_alone() {
    let edited = format!("{CURSOR_FRONTMATTER}\n{AUTONOMOUS_RULES}\nMy own extra rule.\n");
    for content in ["my rule about repoquiver\n", &edited] {
        let root = temp();
        put(root.path(), CURSOR_RULE_PATH, content);
        let result = install(&options(root.path(), "cursor")).unwrap();
        assert_eq!(result.skipped_files, [CURSOR_RULE_PATH], "{result:?}");
        assert!(
            !result.written_files.contains(&CURSOR_RULE_PATH),
            "{result:?}"
        );
        remove(root.path()).unwrap();
        assert_eq!(get(root.path(), CURSOR_RULE_PATH), content);
    }
}

#[test]
fn generated_cursor_rule_is_updated_and_removed() {
    let current = format!("{CURSOR_FRONTMATTER}\n{AUTONOMOUS_RULES}\n");
    for (name, content) in [
        ("absent", String::new()),
        ("unmarked", current.clone()),
        ("crlf", current.replace('\n', "\r\n")),
        (
            "workbench",
            format!("{CURSOR_FRONTMATTER}\n{WORKBENCH_RULES}\n"),
        ),
        (
            "released",
            format!("{CURSOR_FRONTMATTER}\n{RELEASED_RULES}\n"),
        ),
        (
            "marked",
            format!("{CURSOR_FRONTMATTER}\n{}", marked("old rules")),
        ),
    ] {
        let root = temp();
        if !content.is_empty() {
            put(root.path(), CURSOR_RULE_PATH, &content);
        }
        install(&options(root.path(), "cursor")).unwrap();
        let want = format!("{CURSOR_FRONTMATTER}\n{}", marked(AUTONOMOUS_RULES));
        assert_eq!(get(root.path(), CURSOR_RULE_PATH), want, "{name}");
        remove(root.path()).unwrap();
        assert!(!root.path().join(CURSOR_RULE_PATH).exists(), "{name}");
    }
}

#[test]
fn results_print_as_the_previous_implementation_did() {
    let result = InstallResult {
        project_root: "/a<b>&c".into(),
        transport: "stdio-go",
        selected_harnesses: vec!["universal"],
        ..InstallResult::default()
    };
    assert_eq!(
        result.to_json(),
        "{\n  \"projectRoot\": \"/a\\u003cb\\u003e\\u0026c\",\n  \"transport\": \"stdio-go\",\n  \
         \"dryRun\": false,\n  \"selectedHarnesses\": [\n    \"universal\"\n  ],\n  \"writtenFiles\": null\n}"
    );
    let result = UninstallResult {
        project_root: "/p".into(),
        dry_run: true,
        ..Default::default()
    };
    assert_eq!(
        result.to_json(),
        "{\n  \"projectRoot\": \"/p\",\n  \"dryRun\": true,\n  \"cleanedFiles\": [],\n  \"removedFiles\": []\n}"
    );
}

#[test]
fn errors_name_what_was_wrong() {
    let root = temp();
    let missing = root.path().join("nope");
    for error in [
        install(&options(&missing, "all")).unwrap_err(),
        remove(&missing).unwrap_err(),
    ] {
        assert_eq!(
            error.to_string(),
            format!("project directory not found: {}", missing.display())
        );
    }
    let error = install(&options(root.path(), " Emacs "))
        .unwrap_err()
        .to_string();
    assert_eq!(
        error,
        "unsupported harness \"emacs\" (use auto, all, claude, cursor, windsurf, vscode, or universal)"
    );
    fs::create_dir(root.path().join("AGENTS.md")).unwrap();
    let error = install(&options(root.path(), "universal"))
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("read AGENTS.md: "), "{error}");
    // Windows reports opening a directory as a refusal of access.
    assert!(
        cfg!(windows) || error.ends_with("AGENTS.md: is a directory (no files were changed)"),
        "{error}"
    );
}

#[test]
fn markers_in_code_blocks_are_the_users_text() {
    let example = format!("{MARKER_START}\nMY OWN NOTES\n{MARKER_END}\n");
    for (name, content) in [
        ("backticks", format!("# doc\n```\n{example}```\n")),
        ("tildes", format!("# doc\n~~~markdown\n{example}~~~\n")),
        (
            "longer fence",
            format!("````\n```\n{example}```\n````\ntail\n"),
        ),
        (
            "in a list",
            format!("- ```\n  {MARKER_START}\n  x\n  ```\n"),
        ),
        (
            "indented block",
            format!("text\n\n    {MARKER_START}\n    x\n"),
        ),
        ("start only", format!("```\n{MARKER_START}\n```\n")),
    ] {
        let root = temp();
        let root = root.path();
        put(root, "AGENTS.md", &content);
        for _ in 0..2 {
            install(&options(root, "universal")).unwrap();
        }
        let got = get(root, "AGENTS.md");
        assert!(got.starts_with(content.trim_end()), "{name}: {got}");
        assert_eq!(got.matches("sync_after_edit(files").count(), 1, "{name}");
        remove(root).unwrap();
        assert_eq!(get(root, "AGENTS.md"), content, "{name}");
    }
}

#[test]
fn rules_are_not_appended_into_an_unclosed_code_block() {
    let content = "# doc\n\n```sh\nmake test\n";
    let root = temp();
    let root = root.path();
    put(root, "AGENTS.md", content);
    for _ in 0..2 {
        install(&options(root, "universal")).unwrap();
    }
    assert_eq!(
        get(root, "AGENTS.md"),
        format!("# doc\n\n{}\n```sh\nmake test\n", marked(AUTONOMOUS_RULES))
    );
    remove(root).unwrap();
    assert_eq!(get(root, "AGENTS.md"), content);

    // Where earlier versions put them, they are still found and removed.
    put(
        root,
        "AGENTS.md",
        &format!("{content}\n{}", marked(AUTONOMOUS_RULES)),
    );
    install(&options(root, "universal")).unwrap();
    assert_eq!(get(root, "AGENTS.md").matches(MARKER_START).count(), 1);
    remove(root).unwrap();
    assert_eq!(get(root, "AGENTS.md"), content);
}

#[test]
fn indentation_after_a_block_is_kept() {
    let root = temp();
    let root = root.path();
    put(
        root,
        "AGENTS.md",
        &format!("{}\n    code\n", marked("old rules")),
    );
    install(&options(root, "universal")).unwrap();
    assert!(get(root, "AGENTS.md").ends_with(&format!("{MARKER_END}\n\n    code\n")));
    remove(root).unwrap();
    assert_eq!(get(root, "AGENTS.md"), "    code\n");
}

fn utf16(text: &str, big_endian: bool) -> Vec<u8> {
    std::iter::once(0xfeff)
        .chain(text.encode_utf16())
        .flat_map(|unit| match big_endian {
            true => unit.to_be_bytes(),
            false => unit.to_le_bytes(),
        })
        .collect()
}

#[test]
fn utf16_rule_files_are_not_edited() {
    for big_endian in [false, true] {
        let root = temp();
        let root = root.path();
        fs::write(root.join("CLAUDE.md"), utf16("# Mine\n", big_endian)).unwrap();
        let before = snapshot(root);
        let error = install(&options(root, "claude")).unwrap_err().to_string();
        assert!(
            error.starts_with("CLAUDE.md: the file is UTF-16"),
            "{error}"
        );
        assert!(error.ends_with("(no files were changed)"), "{error}");
        assert_eq!(before, snapshot(root));
        remove(root).unwrap();
        assert_eq!(before, snapshot(root));

        // A block saved as UTF-16 is not silently left behind.
        let saved = utf16(&marked(AUTONOMOUS_RULES), big_endian);
        fs::write(root.join("CLAUDE.md"), saved).unwrap();
        let error = remove(root).unwrap_err().to_string();
        assert!(
            error.contains("UTF-16; save it as UTF-8 and run uninstall"),
            "{error}"
        );
    }
}

#[test]
fn uninstall_repairs_a_utf16_file_an_earlier_version_appended_to() {
    for big_endian in [false, true] {
        let root = temp();
        let root = root.path();
        let original = utf16("# Mine\n", big_endian);
        // What 2.1.0 wrote: trailing white space bytes trimmed, then UTF-8.
        let mut broken = original.clone();
        if big_endian {
            broken.pop();
        }
        broken.extend_from_slice(b"\n\n");
        broken.extend_from_slice(marked(AUTONOMOUS_RULES).as_bytes());
        fs::write(root.join("CLAUDE.md"), &broken).unwrap();
        remove(root).unwrap();
        assert_eq!(fs::read(root.join("CLAUDE.md")).unwrap(), original);
    }
}

/// The server entry of a config file.
fn server(root: &Path, rel: &str) -> serde_json::Value {
    let config: serde_json::Value = serde_json::from_str(&get(root, rel)).unwrap();
    config["mcpServers"]["repoquiver"].clone()
}

#[test]
fn users_additions_to_the_server_entry_are_kept() {
    let root = temp();
    let root = root.path();
    put(
        root,
        ".mcp.json",
        r#"{"mcpServers":{"repoquiver":{"command":"/opt/my/repoquiver","disabled":true,
            "args":["--lsp","--project","/old","--refresh-interval","5s"],
            "env":{"REPOQUIVER_TOOLS":"core","WATCH":"false","TOKEN":"s3cret"}}}}"#,
    );
    let options = Options {
        binary_path: "/new/repoquiver".to_string(),
        ..options(root, "all")
    };
    let dry = install(&Options {
        dry_run: true,
        ..options.clone()
    })
    .unwrap();
    let first = install(&options).unwrap();
    assert_eq!(dry.warnings, first.warnings);
    let report = first.warnings.join("\n");
    for want in [
        ".mcp.json: changed the command from /opt/my/repoquiver to /new/repoquiver",
        ".mcp.json: changed --project from /old to ",
        ".mcp.json: kept your settings: --lsp, --refresh-interval, 5s, \
         REPOQUIVER_TOOLS=core, TOKEN, WATCH=false, disabled",
    ] {
        assert!(report.contains(want), "missing {want:?} in {report}");
    }
    assert!(!report.contains("s3cret"), "{report}");
    assert!(first.to_json().contains("\"warnings\""));

    let project = root.to_str().unwrap();
    let entry = server(root, ".mcp.json");
    assert_eq!(entry["command"], "/new/repoquiver");
    assert_eq!(
        entry["args"],
        serde_json::json!(["--lsp", "--project", project, "--refresh-interval", "5s"])
    );
    assert_eq!(
        entry["env"],
        serde_json::json!({"PROJECT_PATH": project, "REPOQUIVER_TOOLS": "core",
            "TOKEN": "s3cret", "WATCH": "false"})
    );
    assert_eq!(entry["disabled"], true);

    let before = snapshot(root);
    install(&options).unwrap();
    assert_eq!(before, snapshot(root), "a second run changes nothing");
}

#[test]
fn project_flag_is_added_to_arguments_that_lack_it() {
    let root = temp();
    let root = root.path();
    put(
        root,
        ".mcp.json",
        r#"{"mcpServers":{"repoquiver":{"command":"C:\\tools\\repoquiver.EXE","args":["serve","--lsp"]}}}"#,
    );
    install(&options(root, "universal")).unwrap();
    assert_eq!(
        server(root, ".mcp.json")["args"],
        serde_json::json!(["serve", "--project", root.to_str().unwrap(), "--lsp"])
    );
}

#[test]
fn a_server_entry_of_another_program_is_left_alone() {
    for entry in [
        r#"{"command":"docker","args":["run","-i","repoquiver"]}"#,
        r#"{"type":"http","url":"https://me:s3cret@example.com/mcp","headers":{}}"#,
        r#""disabled""#,
    ] {
        let root = temp();
        let root = root.path();
        let config = format!("{{\"mcpServers\": {{\"repoquiver\": {entry}}}}}");
        put(root, ".mcp.json", &config);
        let result = install(&options(root, "all")).unwrap();
        assert_eq!(get(root, ".mcp.json"), config);
        assert_eq!(result.skipped_files, [".mcp.json"], "{entry}");
        assert!(!result.written_files.contains(&".mcp.json"), "{entry}");
        assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
        assert!(
            result.warnings[0].contains("left your repoquiver entry unchanged"),
            "{:?}",
            result.warnings
        );
        assert!(
            !result.warnings[0].contains("s3cret"),
            "{:?}",
            result.warnings
        );
    }
}

#[test]
fn a_fresh_install_has_nothing_to_warn_about() {
    let root = temp();
    for _ in 0..2 {
        let result = install(&options(root.path(), "all")).unwrap();
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    }
}
