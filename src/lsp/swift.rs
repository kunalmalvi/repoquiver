//! Swift. `sourcekit-lsp` finds references through the index that the compiler
//! writes while it builds, and a build normally means running `Package.swift`,
//! which is project code. So the sources are copied, grouped into modules by the
//! directory convention of the Swift Package Manager, and compiled here with a
//! command line of our own. Nothing of the project's is run: no manifest, no
//! plugins, and no macros, which would have to be built first.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{json, Value};

use super::project::Project;
use super::servers::Launch;

/// Left of the deadline for the server to load what was built.
const SERVER_MARGIN: Duration = Duration::from_secs(10);

static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^[ \t]*(?:@\w+(?:\([^)\n]*\))?[ \t]+)*",
        r"(?:(?:public|package|internal|private|fileprivate)[ \t]+)?",
        r"import[ \t]+(?:(?:typealias|struct|class|enum|protocol|let|var|func)[ \t]+)?(\w+)",
    ))
    .expect("valid pattern")
});

pub(super) fn prepare(project: &Project) -> Result<Launch, String> {
    let compiler = compiler(project);
    let server = project.resolve("sourcekit-lsp").or_else(|missing| {
        // Some installations put only the compiler on PATH.
        let name = if cfg!(windows) {
            "sourcekit-lsp.exe"
        } else {
            "sourcekit-lsp"
        };
        let beside = compiler.as_ref().map(|c| c.swiftc.with_file_name(name));
        beside
            .ok()
            .filter(|path| project.outside_file(path).is_some())
            .ok_or(missing)
    })?;
    let mut launch = Launch::new(server);
    launch.args = ["--default-workspace-type", "compilationDatabase"]
        .map(Into::into)
        .to_vec();
    launch.compiler = Some(compiler?);
    launch.after_initialize = Some(("workspace/synchronize", json!({"index": true})));
    Ok(launch)
}

/// The compiler, and on macOS the SDK it needs, which Apple's `xcrun` names.
#[derive(Clone)]
pub(super) struct Compiler {
    swiftc: PathBuf,
    sdk: Option<String>,
    environment: Vec<(&'static str, std::ffi::OsString)>,
}

fn compiler(project: &Project) -> Result<Compiler, String> {
    let mut swiftc = project.resolve("swiftc")?;
    let mut sdk = None;
    if cfg!(target_os = "macos") {
        if let Ok(xcrun) = project.resolve("xcrun") {
            let ask = |args: &[&str]| {
                let mut command = Command::new(&xcrun);
                command
                    .args(args)
                    .current_dir(std::env::temp_dir())
                    .envs(project.environment());
                let out = super::project::output(command, Duration::from_secs(30), false)?;
                let text = String::from_utf8_lossy(&out).trim().to_string();
                (!text.is_empty()).then_some(text)
            };
            if let Some(found) = ask(&["--find", "swiftc"]) {
                swiftc = project
                    .outside_file(Path::new(&found))
                    .map_or(swiftc, |_| found.into());
            }
            sdk = ask(&["--show-sdk-path"]);
        }
    }
    swiftc = in_toolchain(project, &swiftc).unwrap_or(swiftc);
    Ok(Compiler {
        swiftc,
        sdk,
        environment: project.environment(),
    })
}

/// The compiler inside its toolchain. The server finds the toolchain from the
/// path the compiler is named by, which a link or a version manager's proxy in
/// a `bin` directory elsewhere would mislead.
fn in_toolchain(project: &Project, swiftc: &Path) -> Option<PathBuf> {
    let mut command = Command::new(swiftc);
    super::manager::withhold_secrets(&mut command);
    command
        .arg("-print-target-info")
        // Outside the project, so that `.swift-version` files do not apply.
        .current_dir(std::env::temp_dir())
        .envs(project.environment());
    let out = super::project::output(command, Duration::from_secs(30), false)?;
    let info: Value = serde_json::from_slice(&out).ok()?;
    // `<toolchain>/usr/lib/swift`.
    let resources = Path::new(info["paths"]["runtimeResourcePath"].as_str()?);
    let name = if cfg!(windows) {
        "swiftc.exe"
    } else {
        "swiftc"
    };
    let found = resources.parent()?.parent()?.join("bin").join(name);
    project.outside_file(&found)?;
    Some(found)
}

/// One target: the files that are compiled together.
#[derive(Default)]
struct Target {
    /// In the mirror.
    files: Vec<PathBuf>,
    imports: BTreeSet<String>,
    /// Has a `main.swift`, so that top-level code is allowed.
    executable: bool,
}

/// Where a file belongs: `Sources/<target>/…` or `Tests/<target>/…`; all other
/// files are taken as one target.
fn target_of(rel: &str) -> String {
    let parts: Vec<&str> = rel.split('/').collect();
    let directories = &parts[..parts.len() - 1];
    let name = directories
        .iter()
        .rposition(|&part| part == "Sources" || part == "Tests")
        .and_then(|at| directories.get(at + 1))
        .copied()
        .unwrap_or("Project");
    // As the package manager names modules.
    let mut module: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    if module.starts_with(|c: char| c.is_ascii_digit()) {
        module.insert(0, '_');
    }
    module
}

pub(super) fn is_manifest(rel: &str) -> bool {
    let name = crate::util::base(rel);
    name == "Package.swift" || (name.starts_with("Package@") && name.ends_with(".swift"))
}

/// The targets, each after those it imports. Cycles are broken anywhere.
fn build_order(targets: &BTreeMap<String, Target>) -> Vec<&str> {
    let mut order = Vec::with_capacity(targets.len());
    let mut seen = BTreeSet::new();
    for start in targets.keys() {
        let mut stack = vec![(start.as_str(), false)];
        while let Some((name, ready)) = stack.pop() {
            if ready {
                order.push(name);
            } else if seen.insert(name) {
                stack.push((name, true));
                for import in &targets[name].imports {
                    if targets.contains_key(import) && !seen.contains(import.as_str()) {
                        stack.push((import, false));
                    }
                }
            }
        }
    }
    order
}

/// A response file, one quoted argument per line.
fn response_file(arguments: &[String]) -> String {
    arguments
        .iter()
        .map(|a| format!("\"{}\"\n", a.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect()
}

/// Runs a build, stopping it and what it started at `deadline` or once
/// `cancelled`. Whether it ran to its end.
fn run(mut command: Command, deadline: Instant, cancelled: &dyn Fn() -> bool) -> io::Result<bool> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline || cancelled() {
            #[cfg(unix)]
            if let Ok(group) = libc::pid_t::try_from(child.id()) {
                // SAFETY: the child leads a group of its own and is not reaped.
                unsafe { libc::killpg(group, libc::SIGKILL) };
            }
            let _ = child.kill();
            let _ = child.wait();
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(true)
}

/// Compiles the mirrored sources and tells the server how each was compiled.
pub(super) fn workspace(
    launch: &mut Launch,
    scratch: &Path,
    _root: &Path,
    _files: &HashMap<String, String>,
) -> Result<(), String> {
    let failed = |e: io::Error| crate::harness::files::reason(&e);
    let compiler = launch
        .compiler
        .clone()
        .ok_or("the Swift compiler is not known")?;
    let deadline = launch
        .deadline
        .and_then(|at| at.checked_sub(SERVER_MARGIN))
        .ok_or("no time is left to compile the Swift sources")?;
    let mirror = scratch.join("mirror");
    let out = scratch.join("build");
    fs::create_dir_all(&out).map_err(failed)?;

    // The mirror keeps the project's directories, which name the targets.
    let mut sources: Vec<PathBuf> = walkdir::WalkDir::new(&mirror)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(walkdir::DirEntry::into_path)
        .collect();
    sources.sort();
    let mut targets: BTreeMap<String, Target> = BTreeMap::new();
    for file in sources {
        let rel = crate::util::to_slash(file.strip_prefix(&mirror).unwrap_or(&file));
        let content = fs::read(&file).map_err(failed)?;
        let target = targets.entry(target_of(&rel)).or_default();
        target.executable |= crate::util::base(&rel) == "main.swift";
        for found in IMPORT.captures_iter(&String::from_utf8_lossy(&content)) {
            target.imports.insert(found[1].to_string());
        }
        target.files.push(file);
    }

    let text = |path: &Path| path.display().to_string();
    let jobs = crate::config::default_workers().to_string();
    let store = text(&out.join("index"));
    let mut commands: Vec<Value> = Vec::new();
    for name in build_order(&targets) {
        let target = &targets[name];
        let mut shared = vec![
            "-module-name".to_string(),
            name.to_string(),
            "-I".to_string(),
            text(&out),
            "-index-store-path".to_string(),
            store.clone(),
            "-enable-testing".to_string(),
        ];
        if !target.executable {
            shared.push("-parse-as-library".to_string());
        }
        if let Some(sdk) = &compiler.sdk {
            shared.extend(["-sdk".to_string(), sdk.clone()]);
        }
        let sources: Vec<String> = target.files.iter().map(|f| text(f)).collect();
        let list = out.join(format!("{name}.files"));
        fs::write(&list, response_file(&sources)).map_err(failed)?;
        let list = format!("@{}", text(&list));

        let mut command = Command::new(&compiler.swiftc);
        super::manager::withhold_secrets(&mut command);
        command
            .args(&shared)
            // In batches over all CPUs: ten times as fast as one frontend.
            .args(["-enable-batch-mode", "-j", &jobs])
            .arg("-emit-module")
            .arg("-emit-module-path")
            .arg(out.join(format!("{name}.swiftmodule")))
            // Third-party modules are missing; index what can be understood.
            .args([
                "-Xfrontend",
                "-experimental-allow-module-with-compiler-errors",
            ])
            .arg(&list)
            .current_dir(scratch)
            .envs(compiler.environment.iter().map(|(k, v)| (k, v)));
        if !run(command, deadline, &launch.cancelled).map_err(failed)? {
            return Err("compiling the Swift sources took too long".to_string());
        }

        for file in &sources {
            let mut arguments = vec![text(&compiler.swiftc)];
            arguments.extend(shared.iter().cloned());
            arguments.extend(["-c".to_string(), list.clone()]);
            commands.push(json!({"directory": out, "file": file, "arguments": arguments}));
        }
    }
    if !commands.is_empty() && !out.join("index").exists() {
        return Err("the Swift compiler could not index the sources".to_string());
    }
    fs::write(
        mirror.join("compile_commands.json"),
        Value::Array(commands).to_string(),
    )
    .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_grouped_by_the_package_layout() {
        for (path, target) in [
            ("Sources/Core/Store.swift", "Core"),
            ("Packages/x/Sources/my-kit/a/b.swift", "my_kit"),
            ("Tests/CoreTests/T.swift", "CoreTests"),
            ("Sources/main.swift", "Project"),
            ("App/View.swift", "Project"),
            ("Sources/2d/A.swift", "_2d"),
        ] {
            assert_eq!(target_of(path), target, "{path}");
        }
    }

    #[test]
    fn imported_targets_are_built_first() {
        let target = |imports: &[&str]| Target {
            imports: imports.iter().map(|s| (*s).to_string()).collect(),
            ..Target::default()
        };
        let targets = BTreeMap::from([
            ("App".to_string(), target(&["Core", "Foundation", "Net"])),
            ("Core".to_string(), target(&["App"])),
            ("Net".to_string(), target(&["Core"])),
        ]);
        let order = build_order(&targets);
        let at = |name| order.iter().position(|&n| n == name).unwrap();
        assert_eq!(order.len(), 3);
        assert!(at("Core") < at("Net") && at("Net") < at("App"));
    }

    #[test]
    fn imports_are_found_however_they_are_written() {
        let source = "import Core\n@testable import App\n  public import struct Net.Url\n// import No\n@_exported @preconcurrency import Kit\n";
        let found: Vec<&str> = IMPORT
            .captures_iter(source)
            .filter_map(|c| c.get(1).map(|m| m.as_str()))
            .collect();
        assert_eq!(found, ["Core", "App", "Net", "Kit"]);
    }

    #[test]
    fn response_files_quote_every_argument() {
        assert_eq!(
            response_file(&["a b.swift".to_string(), "q\"\\.swift".to_string()]),
            "\"a b.swift\"\n\"q\\\"\\\\.swift\"\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_build_is_stopped_with_what_it_started() {
        let sleep = || {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30 & wait"]);
            command
        };
        let started = Instant::now();
        let later = started + Duration::from_secs(60);
        assert!(!run(sleep(), later, &|| true).unwrap());
        assert!(!run(sleep(), started, &|| false).unwrap());
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
