//! Detects installed AI coding harnesses and non-destructively installs
//! RepoQuiver's MCP configuration, agent rules, and post-edit hooks in a
//! project.

mod entry;
pub(crate) mod files;
mod json;
mod markdown;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{anyhow, bail, Result};
use regex::Regex;

use self::files::{lexical_clean, ChangeSet};
use self::json::{object, Map, Value};
use self::markdown::{Stripped, AUTONOMOUS_RULES, CURSOR_RULE_PATH};
use crate::util;

/// What to install or uninstall, and where.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Empty means the working directory.
    pub project_root: PathBuf,
    /// auto, all, claude, cursor, windsurf, vscode, or universal. Empty means
    /// auto for install and all for uninstall.
    pub harness: String,
    /// `stdio-go`, the default. `http` is rejected. Ignored by uninstall.
    pub transport: String,
    /// The program harnesses run; "repoquiver" when empty.
    pub binary_path: String,
    /// Overrides the home directory used for detection.
    pub home_dir: Option<PathBuf>,
    /// Report planned changes without modifying files.
    pub dry_run: bool,
    /// Start the server with type-aware references enabled.
    pub lsp: bool,
    /// Configure the server to offer only the core tools.
    pub core_tools: bool,
}

/// What install wrote, or would write in a dry run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstallResult {
    pub project_root: String,
    pub transport: &'static str,
    pub dry_run: bool,
    pub selected_harnesses: Vec<&'static str>,
    pub written_files: Vec<&'static str>,
    /// Files that were edited or written by hand, so are left alone.
    pub skipped_files: Vec<&'static str>,
    /// What was changed in, or kept of, a server entry the user had edited.
    pub warnings: Vec<String>,
}

/// What uninstall removed or cleaned.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UninstallResult {
    pub project_root: String,
    pub dry_run: bool,
    pub cleaned_files: Vec<String>,
    pub removed_files: Vec<String>,
}

fn strings<S: AsRef<str>>(items: &[S]) -> Value {
    Value::Array(items.iter().map(|s| Value::from(s.as_ref())).collect())
}

impl InstallResult {
    /// The indented JSON printed by `init --json`.
    pub fn to_json(&self) -> String {
        let written = match self.written_files.is_empty() {
            true => Value::Null,
            false => strings(&self.written_files),
        };
        let mut members = vec![
            ("projectRoot", Value::from(self.project_root.as_str())),
            ("transport", Value::from(self.transport)),
            ("dryRun", Value::Bool(self.dry_run)),
            ("selectedHarnesses", strings(&self.selected_harnesses)),
            ("writtenFiles", written),
        ];
        if !self.skipped_files.is_empty() {
            members.push(("skippedFiles", strings(&self.skipped_files)));
        }
        if !self.warnings.is_empty() {
            members.push(("warnings", strings(&self.warnings)));
        }
        json::to_ordered(&members)
    }
}

impl UninstallResult {
    /// The indented JSON printed by `uninstall --json`.
    pub fn to_json(&self) -> String {
        json::to_ordered(&[
            ("projectRoot", Value::from(self.project_root.as_str())),
            ("dryRun", Value::Bool(self.dry_run)),
            ("cleanedFiles", strings(&self.cleaned_files)),
            ("removedFiles", strings(&self.removed_files)),
        ])
    }
}

const ALL: [&str; 5] = ["claude", "cursor", "windsurf", "vscode", "universal"];

fn user_home() -> PathBuf {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// The harnesses present in the project or the user's home directory.
pub fn detect(project_root: &Path, home_dir: Option<&Path>) -> Vec<&'static str> {
    let home = match home_dir {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => user_home(),
    };
    let project = |rel: &str| lexical_clean(&project_root.join(rel));
    let user = |rel: &str| lexical_clean(&home.join(rel));
    let checks = [
        (
            "claude",
            vec![
                project(".claude"),
                project("CLAUDE.md"),
                project(".mcp.json"),
                user(".claude"),
                user(".claude.json"),
            ],
        ),
        (
            "cursor",
            vec![project(".cursor"), project(".cursorrules"), user(".cursor")],
        ),
        (
            "windsurf",
            vec![
                project(".windsurf"),
                project(".windsurfrules"),
                user(".codeium/windsurf"),
            ],
        ),
        (
            "vscode",
            vec![
                project(".vscode"),
                project(".github/copilot-instructions.md"),
                user(".vscode"),
            ],
        ),
        (
            "universal",
            vec![project("AGENTS.md"), user(".codex"), user(".opencode")],
        ),
    ];
    checks
        .into_iter()
        .filter(|(_, paths)| paths.iter().any(|p| p.exists()))
        .map(|(id, _)| id)
        .collect()
}

/// The harnesses that currently have RepoQuiver configured in the project.
pub fn installed(project_root: &Path) -> Vec<&'static str> {
    let checks: [(&str, &[&str]); 5] = [
        (
            "claude",
            &[".mcp.json", ".claude/settings.json", "CLAUDE.md"],
        ),
        ("cursor", &[".cursor/mcp.json", CURSOR_RULE_PATH]),
        ("windsurf", &[".windsurf/mcp.json", ".windsurfrules"]),
        (
            "vscode",
            &[".vscode/mcp.json", ".github/copilot-instructions.md"],
        ),
        ("universal", &["AGENTS.md", ".mcp.json"]),
    ];
    let configured = |rel: &&str| {
        let file = lexical_clean(&project_root.join(rel));
        util::read_within(project_root, &file, util::MAX_NAMED_FILE_BYTES).is_ok_and(|raw| {
            let lower = String::from_utf8_lossy(&raw).to_lowercase();
            // The second mark is the hook of the removed HTTP transport.
            lower.contains("repoquiver") || lower.contains("/api/harness/sync")
        })
    };
    checks
        .into_iter()
        .filter(|(_, files)| files.iter().all(configured))
        .map(|(id, _)| id)
        .collect()
}

fn project_dir(path: &Path) -> Result<PathBuf> {
    let root = files::absolute(path)
        .map_err(|e| anyhow!("resolve project root: {}", files::reason(&e)))?;
    if !root.is_dir() {
        bail!("project directory not found: {}", root.display());
    }
    Ok(root)
}

fn unsupported(target: &str, choices: &str) -> anyhow::Error {
    anyhow!(
        "unsupported harness {} (use {choices})",
        crate::util::quote(target)
    )
}

/// How one harness file is produced.
enum Content {
    Json(Value),
    Markdown,
    CursorRule,
}

/// The files of one harness and what goes into each.
fn files_for(id: &str, entry: &Value, hook_command: &str) -> Vec<(&'static str, Content)> {
    let servers = |key: &str, entry: &Value| {
        Content::Json(object([(key, object([("repoquiver", entry.clone())]))]))
    };
    match id {
        "claude" => {
            let hook = object([("type", "command".into()), ("command", hook_command.into())]);
            let group = object([
                ("matcher", "Edit|Write|MultiEdit".into()),
                ("hooks", Value::Array(vec![hook])),
            ]);
            let hooks = object([(
                "hooks",
                object([("PostToolUse", Value::Array(vec![group]))]),
            )]);
            vec![
                (".mcp.json", servers("mcpServers", entry)),
                (".claude/settings.json", Content::Json(hooks)),
                ("CLAUDE.md", Content::Markdown),
            ]
        }
        "cursor" => vec![
            (".cursor/mcp.json", servers("mcpServers", entry)),
            (CURSOR_RULE_PATH, Content::CursorRule),
        ],
        "windsurf" => vec![
            (".windsurf/mcp.json", servers("mcpServers", entry)),
            (".windsurfrules", Content::Markdown),
        ],
        "vscode" => vec![
            (".vscode/mcp.json", servers("servers", entry)),
            (".github/copilot-instructions.md", Content::Markdown),
        ],
        _ => vec![
            ("AGENTS.md", Content::Markdown),
            (".mcp.json", servers("mcpServers", entry)),
        ],
    }
}

/// Single-quotes a value for the shell that runs hooks, so that spaces and $()
/// in a path stay literal. Windows paths get forward slashes, which Git Bash
/// accepts.
fn shell_word(value: &str) -> String {
    let value = crate::util::to_slash(Path::new(value));
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Writing and dropping a deeply nested document recurse, and a thread's default
/// stack (1 MiB for the main thread on Windows) is too small for the depth the
/// parser accepts.
fn on_deep_stack<T: Send>(run: impl FnOnce() -> T + Send) -> Result<T> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn_scoped(scope, run)?;
        match thread.join() {
            Ok(value) => Ok(value),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

/// Writes, or merges into what exists, RepoQuiver's configs, rules, and hooks.
pub fn install(options: &Options) -> Result<InstallResult> {
    on_deep_stack(|| install_files(options))?
}

fn install_files(options: &Options) -> Result<InstallResult> {
    let root = project_dir(&options.project_root)?;
    match options.transport.trim().to_lowercase().as_str() {
        "" | "stdio" | "stdio-go" => {}
        "http" => bail!(
            "the http transport was removed in RepoQuiver 2.0.0 together with the web console; \
             use --transport stdio-go (the default)"
        ),
        other => bail!(
            "unsupported transport {} (use stdio-go, the default)",
            crate::util::quote(other)
        ),
    }
    let binary = match options.binary_path.trim() {
        "" => "repoquiver",
        path => path,
    };
    let target = match options.harness.trim().to_lowercase() {
        empty if empty.is_empty() => "auto".to_string(),
        target => target,
    };
    let selected = match target.as_str() {
        "all" => ALL.to_vec(),
        "auto" => {
            let mut found = detect(&root, options.home_dir.as_deref());
            if !found.contains(&"universal") {
                found.push("universal");
            }
            found
        }
        other => match ALL.iter().find(|id| **id == other) {
            Some(id) => vec![*id],
            None => {
                return Err(unsupported(
                    other,
                    "auto, all, claude, cursor, windsurf, vscode, or universal",
                ))
            }
        },
    };

    let root_text = root.to_string_lossy().into_owned();
    let mut env = Map::from([
        ("PROJECT_PATH".to_string(), Value::from(root_text.as_str())),
        ("WATCH".to_string(), Value::from("true")),
    ]);
    if options.lsp {
        env.insert("REPOQUIVER_LSP".to_string(), Value::from("1"));
    }
    if options.core_tools {
        env.insert("REPOQUIVER_TOOLS".to_string(), Value::from("core"));
    }
    let entry = object([
        ("command", binary.into()),
        ("args", strings(&["--project", &root_text])),
        ("env", Value::Object(env)),
    ]);
    let hook_command = format!(
        r#"{} sync --hook --project {} --summary "PostToolUse auto-sync" 2>/dev/null || true"#,
        shell_word(binary),
        shell_word(&root_text)
    );

    let unchanged = |e: String| anyhow!("{e} (no files were changed)");
    let mut changes = ChangeSet::new(&root).map_err(|e| anyhow!(e))?;
    let mut written = Vec::new();
    let mut skipped = Vec::new();
    let mut warnings = Vec::new();
    // Plan every file first: nothing is written unless all of them can be.
    for &id in &selected {
        for (rel, content) in files_for(id, &entry, &hook_command) {
            let file = changes.open(rel).map_err(unchanged)?;
            let next = match content {
                Content::Json(incoming) => merge_json(&file.content, &incoming, rel, &mut warnings),
                Content::Markdown => {
                    markdown::merge_marked(&file.content, &markdown::marked(AUTONOMOUS_RULES))
                        .map(Some)
                }
                Content::CursorRule => {
                    let generated = format!(
                        "{}\n{}",
                        markdown::CURSOR_FRONTMATTER,
                        markdown::marked(AUTONOMOUS_RULES)
                    );
                    markdown::merge_cursor_rule(&file.content, &generated)
                }
            };
            let next = next.map_err(|e| anyhow!("{rel}: {e} (no files were changed)"))?;
            let Some(next) = next else {
                if !skipped.contains(&rel) {
                    skipped.push(rel);
                }
                continue;
            };
            file.set(next).map_err(unchanged)?;
            if !written.contains(&rel) {
                written.push(rel);
            }
        }
    }
    if !options.dry_run {
        changes.commit().map_err(|e| anyhow!(e))?;
    }
    Ok(InstallResult {
        project_root: root_text,
        transport: "stdio-go",
        dry_run: options.dry_run,
        selected_harnesses: selected,
        written_files: written,
        skipped_files: skipped,
        warnings,
    })
}

/// Removes only what RepoQuiver manages: its MCP server entries, its Claude
/// PostToolUse hooks, and its marked markdown blocks. Everything the user wrote
/// stays.
pub fn uninstall(options: &Options) -> Result<UninstallResult> {
    on_deep_stack(|| uninstall_files(options))?
}

fn uninstall_files(options: &Options) -> Result<UninstallResult> {
    let root = project_dir(&options.project_root)?;
    let target = match options.harness.trim().to_lowercase() {
        target if target.is_empty() || target == "auto" => "all".to_string(),
        target => target,
    };
    const ALL_JSON: &[&str] = &[
        ".mcp.json",
        ".claude/settings.json",
        ".cursor/mcp.json",
        ".windsurf/mcp.json",
        ".vscode/mcp.json",
    ];
    const ALL_MARKDOWN: &[&str] = &[
        "CLAUDE.md",
        ".windsurfrules",
        ".github/copilot-instructions.md",
        "AGENTS.md",
    ];
    let (json_files, markdown_files, cursor_rule): (&[&str], &[&str], bool) = match target.as_str()
    {
        "all" => (ALL_JSON, ALL_MARKDOWN, true),
        "claude" => (
            &[".mcp.json", ".claude/settings.json"],
            &["CLAUDE.md"],
            false,
        ),
        "cursor" => (&[".cursor/mcp.json"], &[], true),
        "windsurf" => (&[".windsurf/mcp.json"], &[".windsurfrules"], false),
        "vscode" => (
            &[".vscode/mcp.json"],
            &[".github/copilot-instructions.md"],
            false,
        ),
        "universal" => (&[".mcp.json"], &["AGENTS.md"], false),
        other => {
            return Err(unsupported(
                other,
                "all, auto, claude, cursor, windsurf, vscode, or universal",
            ))
        }
    };

    let mut changes = ChangeSet::new(&root).map_err(|e| anyhow!(e))?;
    let unchanged = |e: String| anyhow!("{e} (no files were changed)");
    for rel in json_files {
        plan(&mut changes, rel, |content| strip_json(content, rel)).map_err(unchanged)?;
    }
    for rel in markdown_files {
        plan(&mut changes, rel, markdown::strip_marked).map_err(unchanged)?;
    }
    if cursor_rule {
        plan(&mut changes, CURSOR_RULE_PATH, markdown::strip_cursor_rule).map_err(unchanged)?;
    }
    if !options.dry_run {
        changes.commit().map_err(|e| anyhow!(e))?;
    }

    let mut result = UninstallResult {
        project_root: root.to_string_lossy().into_owned(),
        dry_run: options.dry_run,
        ..UninstallResult::default()
    };
    for file in changes.files.into_iter().filter(|f| f.changed) {
        if !file.present && !file.linked {
            result.removed_files.push(file.rel);
        } else {
            result.cleaned_files.push(file.rel);
        }
    }
    Ok(result)
}

/// Plans the removal of our content from one file.
fn plan(
    changes: &mut ChangeSet,
    rel: &str,
    strip: impl Fn(&[u8]) -> Result<Stripped, String>,
) -> Result<(), String> {
    let file = changes.open(rel)?;
    if !file.present {
        return Ok(());
    }
    match strip(&file.content).map_err(|e| format!("{rel}: {e}"))? {
        Stripped::Unchanged => Ok(()),
        Stripped::Empty => file.remove(),
        Stripped::Changed(content) => file.set(content),
    }
}

fn not_a(key: &str, kind: &str) -> String {
    format!("{} is not a JSON {kind}", crate::util::quote(key))
}

/// Takes an object member that must be an object when present and not null.
fn take_object(map: &mut Map, key: &str) -> Result<Map, String> {
    match map.remove(key) {
        Some(Value::Object(inner)) => Ok(inner),
        None | Some(Value::Null) => Ok(Map::new()),
        Some(_) => Err(not_a(key, "object")),
    }
}

/// Adds our server entry, and in Claude's settings our hook, to a config file.
/// `None` means the file has an entry of the user's own, which stays.
fn merge_json(
    existing: &[u8],
    incoming: &Value,
    rel: &str,
    warnings: &mut Vec<String>,
) -> Result<Option<Vec<u8>>, String> {
    let mut existing = json::parse_object(existing)?;
    let Some(incoming) = incoming.as_object() else {
        return Err("internal: the incoming config is not an object".to_string());
    };
    for key in ["mcpServers", "servers"] {
        let Some(added) = incoming.get(key).and_then(Value::as_object) else {
            continue;
        };
        let mut current = take_object(&mut existing, key)?;
        for (name, ours) in added {
            let (Some(old), Some(ours)) = (current.get(name), ours.as_object()) else {
                current.insert(name.clone(), ours.clone());
                continue;
            };
            let (merged, notes) = entry::merge(old, ours);
            for note in notes {
                // One file can belong to two harnesses.
                let warning = format!("{rel}: {note}");
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
            let Some(merged) = merged else {
                return Ok(None);
            };
            current.insert(name.clone(), Value::Object(merged));
        }
        existing.insert(key.to_string(), Value::Object(current));
    }
    if rel == ".claude/settings.json" {
        if let Some(added) = incoming.get("hooks").and_then(Value::as_object) {
            let mut hooks = take_object(&mut existing, "hooks")?;
            let current = match hooks.remove("PostToolUse") {
                Some(Value::Array(groups)) => groups,
                None | Some(Value::Null) => Vec::new(),
                Some(_) => return Err(not_a("hooks.PostToolUse", "array")),
            };
            let (mut groups, _) = remove_generated_hooks(current);
            let ours = added
                .get("PostToolUse")
                .and_then(Value::as_array)
                .unwrap_or_default();
            groups.extend_from_slice(ours);
            hooks.insert("PostToolUse".to_string(), Value::Array(groups));
            existing.insert("hooks".to_string(), Value::Object(hooks));
        }
    }
    Ok(Some(json::to_file(&existing).into_bytes()))
}

/// Matches only the commands this module writes or earlier versions wrote,
/// including the `curl` hook of the removed HTTP transport. A user's own hook
/// that merely mentions repoquiver does not match.
static GENERATED_HOOK: LazyLock<Regex> = LazyLock::new(|| {
    let single = r"'(?:[^']|'\\'')*'";
    let double = r#""(?:[^"\\]|\\.)*""#;
    // Earlier versions left the binary unquoted: its default name or a full path.
    let bare = r#"(?:repoquiver|(?:/|[A-Za-z]:[\\/]|\\\\)[^;&|<>'"$\n`]*)"#;
    let sync = format!(
        r#"(?:{single}|{bare}) sync --project (?:{single}|{double}) --summary "PostToolUse auto-sync""#
    );
    let curl = format!(
        r#"curl -fsS -X POST (?:{single}|{double}) -H "Content-Type: application/json" -d '\{{"trigger":"post-edit-hook","summary":"RepoQuiver PostToolUse auto-sync"\}}'"#
    );
    // The current form leaves standard output to the agent.
    let hook = format!(
        r#"(?:{single}|{bare}) sync --hook --project (?:{single}|{double}) --summary "PostToolUse auto-sync""#
    );
    Regex::new(&format!(
        r"^(?:(?:{sync}|{curl}) >/dev/null 2>&1|{hook} 2>/dev/null) \|\| true$"
    ))
    .expect("the pattern is constant")
});

fn is_generated_hook(hook: &Value) -> bool {
    hook.as_object()
        .and_then(|fields| fields.get("command"))
        .and_then(Value::as_str)
        .is_some_and(|command| GENERATED_HOOK.is_match(command))
}

/// Drops our commands from a PostToolUse list. A group is dropped only when
/// that leaves it without any hook.
fn remove_generated_hooks(groups: Vec<Value>) -> (Vec<Value>, bool) {
    let mut removed = false;
    let kept = groups
        .into_iter()
        .filter_map(|mut group| {
            if let Value::Object(fields) = &mut group {
                if let Some(Value::Array(hooks)) = fields.get_mut("hooks") {
                    let before = hooks.len();
                    hooks.retain(|hook| !is_generated_hook(hook));
                    if hooks.len() < before {
                        removed = true;
                        if hooks.is_empty() {
                            return None;
                        }
                    }
                }
            }
            Some(group)
        })
        .collect();
    (kept, removed)
}

/// Removes our server entries and hooks from a config file.
fn strip_json(raw: &[u8], rel: &str) -> Result<Stripped, String> {
    let mut existing = match json::parse_object(raw) {
        Ok(map) => map,
        Err(error) => {
            let lower = String::from_utf8_lossy(raw).to_lowercase();
            let ours = ["repoquiver", "/api/harness/sync", "posttooluse auto-sync"];
            if ours.iter().any(|mark| lower.contains(mark)) {
                return Err(error);
            }
            return Ok(Stripped::Unchanged); // nothing of ours to remove
        }
    };
    let mut changed = false;
    for key in ["mcpServers", "servers"] {
        if let Some(Value::Object(servers)) = existing.get_mut(key) {
            if servers.remove("repoquiver").is_some() {
                changed = true;
                if servers.is_empty() {
                    existing.remove(key);
                }
            }
        }
    }
    if rel == ".claude/settings.json" {
        if let Some(Value::Object(hooks)) = existing.get_mut("hooks") {
            if let Some(Value::Array(groups)) = hooks.get_mut("PostToolUse") {
                let (kept, removed) = remove_generated_hooks(std::mem::take(groups));
                *groups = kept;
                if removed {
                    changed = true;
                    if groups.is_empty() {
                        hooks.remove("PostToolUse");
                    }
                    if hooks.is_empty() {
                        existing.remove("hooks");
                    }
                }
            }
        }
    }
    Ok(match (changed, existing.is_empty()) {
        (false, _) => Stripped::Unchanged,
        (true, true) => Stripped::Empty,
        (true, false) => Stripped::Changed(json::to_file(&existing).into_bytes()),
    })
}
