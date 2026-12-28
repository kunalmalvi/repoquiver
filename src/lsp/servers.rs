//! The supported language servers and how each is started so that it runs as
//! little of the project as possible.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::client::{Configure, Readiness};
use super::mirror::{Layout, SOURCE_ROOTS};
use super::project::{go_env, Env, Project};
use super::swift;

/// How to run one server for a project.
pub(super) struct Launch {
    pub path: PathBuf,
    pub args: Vec<OsString>,
    pub env: Env,
    /// `initializationOptions`.
    pub options: Value,
    pub configure: Configure,
    /// Replaces the server's usual readiness.
    pub need: Option<Readiness>,
    /// Sent once the server has started.
    pub after_initialize: Option<(&'static str, Value)>,
    /// What the workspace is built with, for a server that needs it built.
    pub compiler: Option<swift::Compiler>,
    /// When the workspace must be ready.
    pub deadline: Option<Instant>,
    /// Whether to give up on the workspace because servers are shutting down.
    pub cancelled: Box<dyn Fn() -> bool>,
}

impl Launch {
    pub(super) fn new(path: PathBuf) -> Self {
        Launch {
            path,
            args: Vec::new(),
            env: Vec::new(),
            options: Value::Null,
            configure: Box::new(|_| Value::Null),
            need: None,
            after_initialize: None,
            compiler: None,
            deadline: None,
            cancelled: Box::new(|| false),
        }
    }
}

pub(super) struct ServerSpec {
    pub name: &'static str,
    /// The parser keys this server understands.
    pub languages: &'static [&'static str],
    /// The LSP language identifiers of the files it is told about.
    pub language_ids: &'static [&'static str],
    /// How long the server must report no work before it is asked.
    pub quiet: Duration,
    pub need: Readiness,
    pub prepare: fn(&Project) -> Result<Launch, String>,
    pub workspace: Workspace,
    pub refresh: Refresh,
}

/// What the server is shown.
#[derive(Clone, Copy)]
pub(super) enum Workspace {
    /// The project itself.
    Project,
    /// The project itself, with settings kept in a private directory.
    Staged(Stage),
    /// Only a copy of its source files, in a private directory.
    Mirror(Layout, Stage),
}

/// Writes what a server needs into its private directory and completes its
/// launch. Gets the project root and the files the server is told about.
pub(super) type Stage =
    fn(&mut Launch, &Path, &Path, &HashMap<String, String>) -> Result<(), String>;

/// How a running server learns of changes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Refresh {
    Notify,
    /// It reads changes from disk in its own time, ignoring the notification:
    /// hold created and changed files open, which it must take as current.
    HoldOpen,
    /// It misses new files: restart it when files come or go.
    RestartOnNewFiles,
    /// It keeps what it indexed at start: restart it on every change.
    Restart,
}

pub(super) static SERVERS: &[ServerSpec] = &[
    ServerSpec {
        name: "gopls",
        languages: &["go"],
        language_ids: &["go"],
        quiet: Duration::from_millis(200),
        need: Readiness::Quiet,
        prepare: gopls,
        workspace: Workspace::Project,
        refresh: Refresh::Notify,
    },
    ServerSpec {
        name: "typescript-language-server",
        languages: &["ts", "js"],
        language_ids: &[
            "typescript",
            "typescriptreact",
            "javascript",
            "javascriptreact",
        ],
        quiet: Duration::from_secs(1),
        need: Readiness::Quiet,
        prepare: typescript,
        workspace: Workspace::Project,
        refresh: Refresh::HoldOpen,
    },
    ServerSpec {
        name: "pyright",
        languages: &["py"],
        language_ids: &["python"],
        quiet: Duration::from_secs(1),
        need: Readiness::Scanned,
        prepare: pyright,
        workspace: Workspace::Project,
        refresh: Refresh::Notify,
    },
    ServerSpec {
        name: "rust-analyzer",
        languages: &["rs"],
        language_ids: &["rust"],
        quiet: Duration::from_secs(1),
        need: Readiness::Status,
        prepare: rust_analyzer,
        workspace: Workspace::Project,
        refresh: Refresh::Notify,
    },
    ServerSpec {
        name: "clangd",
        languages: &["c", "cpp"],
        language_ids: &["c", "cpp"],
        quiet: Duration::from_secs(1),
        need: Readiness::Indexed,
        prepare: clangd,
        workspace: Workspace::Staged(compile_commands),
        refresh: Refresh::Restart,
    },
    ServerSpec {
        name: "jdtls",
        languages: &["java"],
        language_ids: &["java"],
        quiet: Duration::from_secs(2),
        need: Readiness::Service,
        prepare: jdtls,
        workspace: Workspace::Mirror(Layout::JavaPackages, jdtls_workspace),
        refresh: Refresh::Notify,
    },
    ServerSpec {
        name: "kotlin-language-server",
        languages: &["kt"],
        language_ids: &["kotlin"],
        quiet: Duration::from_secs(2),
        need: Readiness::Quiet,
        prepare: kotlin,
        workspace: Workspace::Mirror(Layout::Project, kotlin_workspace),
        refresh: Refresh::RestartOnNewFiles,
    },
    ServerSpec {
        name: "sourcekit-lsp",
        languages: &["swift"],
        language_ids: &["swift"],
        quiet: Duration::from_secs(1),
        need: Readiness::Quiet,
        prepare: swift::prepare,
        workspace: Workspace::Mirror(Layout::UniqueNames, swift::workspace),
        refresh: Refresh::Restart,
    },
];

fn gopls(project: &Project) -> Result<Launch, String> {
    let mut launch = Launch::new(project.resolve("gopls")?);
    // No module downloads, toolchain switches, or go.mod edits.
    launch.env = go_env();
    Ok(launch)
}

fn typescript(project: &Project) -> Result<Launch, String> {
    let mut launch = Launch::new(project.resolve("typescript-language-server")?);
    // Left to itself the server runs the TypeScript found in the project's
    // node_modules, which is project code.
    let tsserver = project.global_tsserver(&launch.path)?;
    launch.args = vec!["--stdio".into()];
    launch.options = json!({
        // While a project loads, the syntax server would answer from the open
        // file alone.
        "tsserver": {"path": tsserver, "useSyntaxServer": "never"},
        "plugins": [],
        "disableAutomaticTypingAcquisition": true,
    });
    Ok(launch)
}

fn pyright(project: &Project) -> Result<Launch, String> {
    let mut launch = Launch::new(project.resolve("pyright-langserver")?);
    // Name an interpreter so that one inside the project is never run.
    let python = project
        .resolve("python3")
        .or_else(|_| project.resolve("python"))?;
    launch.args = vec!["--stdio".into()];
    launch.configure = Box::new(move |section| match section {
        "python" => json!({"pythonPath": python}),
        "python.analysis" => json!({"autoSearchPaths": true, "indexing": true}),
        _ => Value::Null,
    });
    Ok(launch)
}

fn rust_analyzer(project: &Project) -> Result<Launch, String> {
    let mut launch = Launch::new(project.resolve("rust-analyzer")?);
    // Build scripts and procedural macros are project code.
    let options = json!({
        "cargo": {"buildScripts": {"enable": false}},
        "procMacro": {"enable": false},
        "checkOnSave": false,
    });
    launch.env = project.rust_env()?;
    launch.options = options.clone();
    launch.configure = Box::new(move |section| match section {
        "rust-analyzer" => options.clone(),
        _ => Value::Null,
    });
    Ok(launch)
}

fn write(path: &Path, content: &[u8]) -> Result<(), String> {
    fs::write(path, content).map_err(|e| {
        format!(
            "write {}: {}",
            path.display(),
            crate::harness::files::reason(&e)
        )
    })
}

fn clangd(project: &Project) -> Result<Launch, String> {
    let mut launch = Launch::new(project.resolve("clangd")?);
    launch.args = [
        // Never read `.clangd`, which can change how files are compiled.
        "--enable-config=false",
        "--background-index",
        "--clang-tidy=false",
        "--header-insertion=never",
    ]
    .map(OsString::from)
    .to_vec();
    Ok(launch)
}

/// The most include directories given to clangd.
const MAX_INCLUDE_DIRS: usize = 256;

/// Our own compilation database, so that the project's, which can name any
/// compiler and flags, is never read. clangd does not run the compiler.
fn compile_commands(
    launch: &mut Launch,
    scratch: &Path,
    root: &Path,
    files: &HashMap<String, String>,
) -> Result<(), String> {
    let mut includes = BTreeSet::new();
    let mut sources = BTreeSet::new();
    for path in files.keys() {
        match crate::util::ext(path).to_lowercase().as_str() {
            ".h" | ".hh" | ".hpp" => {
                // Any directory above a header may be what an include starts at.
                let mut dir = crate::util::dir(path);
                while includes.insert(dir.clone()) && dir != "." {
                    dir = crate::util::dir(&dir);
                }
            }
            extension => {
                sources.insert((path, extension == ".c"));
            }
        }
    }
    let includes: Vec<String> = includes
        .iter()
        .take(MAX_INCLUDE_DIRS)
        .map(|dir| format!("-I{}", root.join(dir).display()))
        .collect();
    let commands: Vec<Value> = sources
        .iter()
        .map(|(path, is_c)| {
            let file = root.join(path);
            let mut arguments = match is_c {
                true => vec!["clang".to_string(), "-xc".to_string()],
                false => vec!["clang++".to_string(), "-xc++".to_string()],
            };
            arguments.extend(includes.iter().cloned());
            arguments.push("-c".to_string());
            arguments.push(file.display().to_string());
            json!({"directory": root, "file": file, "arguments": arguments})
        })
        .collect();
    write(
        &scratch.join("compile_commands.json"),
        Value::Array(commands).to_string().as_bytes(),
    )?;
    let mut directory = OsString::from("--compile-commands-dir=");
    directory.push(scratch);
    launch.args.push(directory);
    if sources.is_empty() {
        launch.need = Some(Readiness::Quiet); // there is nothing to index
    }
    Ok(())
}

/// The release number of a `java.version`.
fn major(version: &str) -> u32 {
    version
        .split(['.', '-', '+'])
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn jdtls(project: &Project) -> Result<Launch, String> {
    let mut launch = Launch::new(project.resolve("jdtls")?);
    let java = project.java()?;
    if major(&java.version) < 21 {
        return Err(format!(
            "jdtls needs Java 21 or newer, and found {}",
            java.version
        ));
    }
    let mut executable = OsString::from("--java-executable=");
    executable.push(&java.executable);
    launch.args = vec![executable, "--jvm-arg=-Xms256m".into()];
    launch.env = vec![("JAVA_HOME", java.home.into())];
    // The mirror holds no build files; the importers are off all the same.
    let settings = json!({"java": {
        "import": {
            "gradle": {"enabled": false, "wrapper": {"enabled": false}},
            "maven": {"enabled": false},
        },
        "autobuild": {"enabled": false},
        "project": {"sourcePaths": SOURCE_ROOTS},
    }});
    launch.options = json!({"settings": settings});
    launch.configure = Box::new(move |section| match section {
        "java" => settings["java"].clone(),
        _ => Value::Null,
    });
    Ok(launch)
}

fn jdtls_workspace(
    launch: &mut Launch,
    scratch: &Path,
    _root: &Path,
    _files: &HashMap<String, String>,
) -> Result<(), String> {
    for (flag, dir) in [("-data", "data"), ("-configuration", "config")] {
        launch.args.push(flag.into());
        launch.args.push(scratch.join(dir).into());
    }
    Ok(())
}

fn kotlin(project: &Project) -> Result<Launch, String> {
    let mut launch = Launch::new(project.resolve("kotlin-language-server")?);
    let java = project.java()?;
    // Its Kotlin compiler rejects the version number of newer releases.
    if major(&java.version) >= 25 {
        return Err(format!(
            "kotlin-language-server cannot run on Java {}; set JAVA_HOME to Java 21",
            java.version
        ));
    }
    launch.env = vec![("JAVA_HOME", java.home.into())];
    Ok(launch)
}

/// The standard library jar that comes with the Kotlin server.
fn bundled_stdlib(server: &Path) -> Option<PathBuf> {
    let real = crate::harness::files::eval_symlinks(server).ok()?;
    let lib = real.parent()?.parent()?.join("lib");
    fs::read_dir(lib)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            name.strip_prefix("kotlin-stdlib-").is_some_and(|rest| {
                rest.starts_with(|c: char| c.is_ascii_digit()) && rest.ends_with(".jar")
            })
        })
}

fn kotlin_workspace(
    launch: &mut Launch,
    scratch: &Path,
    _root: &Path,
    _files: &HashMap<String, String>,
) -> Result<(), String> {
    launch.options = json!({"storagePath": scratch});
    // Without a build tool the server knows no standard library, and misses
    // calls inside `forEach`, `apply`, and the like. It asks a script called
    // kls-classpath in its workspace, here our mirror, for the class path.
    let Some(jar) = bundled_stdlib(&launch.path) else {
        return Ok(());
    };
    let jar = jar.display().to_string();
    let (name, script) = match cfg!(windows) {
        true => ("kls-classpath.bat", format!("@echo off\r\necho {jar}\r\n")),
        false => (
            "kls-classpath",
            format!("#!/bin/sh\necho '{}'\n", jar.replace('\'', r"'\''")),
        ),
    };
    let path = scratch.join("mirror").join(name);
    write(&path, script.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .map_err(|e| crate::harness::files::reason(&e))?;
    }
    Ok(())
}

pub(super) fn server_for(language: &str) -> Option<usize> {
    SERVERS
        .iter()
        .position(|spec| spec.languages.contains(&language))
}

/// The LSP identifier for a file.
pub(super) fn language_id(path: &str) -> &'static str {
    match crate::util::ext(path).to_lowercase().as_str() {
        ".go" => "go",
        ".ts" | ".mts" | ".cts" => "typescript",
        ".tsx" => "typescriptreact",
        ".js" | ".mjs" | ".cjs" => "javascript",
        ".jsx" => "javascriptreact",
        ".py" | ".pyi" => "python",
        ".rs" => "rust",
        ".c" | ".h" => "c",
        ".cc" | ".cpp" | ".cxx" | ".hpp" | ".hh" => "cpp",
        ".java" => "java",
        // `.kts` scripts are left out: they are programs for build tools.
        ".kt" => "kotlin",
        ".swift" => "swift",
        _ => "",
    }
}
