//! Runs install.sh and install.ps1 against a stand-in toolchain: one small
//! program that acts as `cargo`, as the C compiler, and as the `repoquiver`
//! binary it "builds", and records how each was run.
//!
//! install.sh is run on macOS and Linux, install.ps1 wherever `pwsh` is
//! installed (on CI, everywhere).

use std::env::consts::EXE_SUFFIX;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

const FAKE: &str = r#"
use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

fn main() {
    let exe = env::current_exe().unwrap();
    let name = exe.file_stem().unwrap().to_string_lossy().into_owned();
    let args: Vec<String> = env::args().skip(1).collect();
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(env::var_os("FAKE_LOG").unwrap())
        .unwrap();
    writeln!(log, "{name} {}", args.join("|")).unwrap();

    let command = args.first().map(String::as_str).unwrap_or_default();
    if name == "repoquiver" {
        if env::var_os("FAKE_INIT_FAILS").is_some() && command == "init" {
            std::process::exit(3);
        }
        return;
    }
    let after = |flag: &str| {
        let at = args.iter().position(|a| a == flag).unwrap();
        PathBuf::from(&args[at + 1])
    };
    let out = match command {
        "install" => after("--root").join("bin"),
        "build" => after("--target-dir").join("release"),
        _ => return println!("cargo 1.91.0 (stand-in)"),
    };
    if env::var_os("FAKE_BUILD_FAILS").is_some() {
        std::process::exit(101);
    }
    fs::create_dir_all(&out).unwrap();
    fs::copy(&exe, out.join(format!("repoquiver{}", env::consts::EXE_SUFFIX))).unwrap();
}
"#;

/// The compiled stand-in.
fn fake() -> &'static Path {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("install-script");
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fake.rs");
        fs::write(&source, FAKE).unwrap();
        let program = dir.join(format!("fake{EXE_SUFFIX}"));
        let beside_cargo = Path::new(env!("CARGO")).with_file_name(format!("rustc{EXE_SUFFIX}"));
        let rustc = if beside_cargo.is_file() {
            beside_cargo
        } else {
            PathBuf::from("rustc")
        };
        let status = Command::new(rustc)
            .args(["--edition", "2021", "-o"])
            .arg(&program)
            .arg(&source)
            .status()
            .expect("run rustc");
        assert!(status.success(), "the stand-in did not compile");
        program
    })
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(format!("{name}{EXE_SUFFIX}")))
        .find(|file| file.is_file())
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Script {
    Sh,
    Ps1,
}

/// The scripts that can be run here.
fn scripts() -> Vec<Script> {
    let mut found = Vec::new();
    if cfg!(unix) {
        found.push(Script::Sh);
    }
    if on_path("pwsh").is_some() {
        found.push(Script::Ps1);
    } else {
        assert!(
            std::env::var_os("GITHUB_ACTIONS").is_none(),
            "pwsh is needed on CI"
        );
        eprintln!("skipped install.ps1: pwsh is not installed");
    }
    found
}

#[derive(Default)]
struct Run<'a> {
    harness: Option<&'a str>,
    dry_run: bool,
    uninstall: bool,
    env: &'a [(&'a str, &'a str)],
}

struct Sandbox {
    script: Script,
    root: tempfile::TempDir,
}

impl Sandbox {
    fn new(script: Script) -> Sandbox {
        let sandbox = Sandbox {
            script,
            root: tempfile::tempdir().unwrap(),
        };
        for dir in [
            "tools",
            "system",
            "home",
            "cargo-home",
            "target",
            "my project",
        ] {
            fs::create_dir(sandbox.dir(dir)).unwrap();
        }
        for name in ["cargo", "fake-cc"] {
            let tool = sandbox.dir("tools").join(format!("{name}{EXE_SUFFIX}"));
            fs::copy(fake(), tool).unwrap();
        }
        // Only what the scripts themselves need, so that no real cargo or
        // repoquiver on this machine can be picked up.
        #[cfg(unix)]
        for name in ["bash", "sh", "dirname", "sed", "head", "uname"] {
            if let Some(real) = on_path(name) {
                std::os::unix::fs::symlink(real, sandbox.dir("system").join(name)).unwrap();
            }
        }
        sandbox
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn remove_cargo(&self) {
        fs::remove_file(self.dir("tools").join(format!("cargo{EXE_SUFFIX}"))).unwrap();
    }

    fn path(&self) -> OsString {
        let system = match std::env::var_os("SystemRoot") {
            Some(windows) if cfg!(windows) => PathBuf::from(windows).join("System32"),
            _ => self.dir("system"),
        };
        std::env::join_paths([self.dir("tools"), system]).unwrap()
    }

    fn run(&self, run: Run) -> Output {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        let project = self.dir("my project");
        let mut command;
        match self.script {
            Script::Sh => {
                command = Command::new("bash");
                command.arg(repo.join("install.sh"));
                command.arg("--project").arg(project);
                if let Some(harness) = run.harness {
                    command.args(["--harness", harness]);
                }
                if run.dry_run {
                    command.arg("--dry-run");
                }
                if run.uninstall {
                    command.arg("--uninstall");
                }
            }
            Script::Ps1 => {
                command = Command::new(on_path("pwsh").unwrap());
                command.args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                ]);
                command.arg("-File").arg(repo.join("install.ps1"));
                command.arg("-Project").arg(project);
                if let Some(harness) = run.harness {
                    command.args(["-Harness", harness]);
                }
                if run.dry_run {
                    command.arg("-DryRun");
                }
                if run.uninstall {
                    command.arg("-Uninstall");
                }
            }
        }
        command
            .env("PATH", self.path())
            .env("HOME", self.dir("home"))
            .env("CARGO_HOME", self.dir("cargo-home"))
            .env("CARGO_TARGET_DIR", self.dir("target"))
            .env_remove("CARGO_INSTALL_ROOT")
            .env("CC", "fake-cc")
            .env("FAKE_LOG", self.dir("log"))
            .envs(run.env.iter().copied())
            .output()
            .expect("run the installer")
    }

    /// The commands run since the last call.
    fn calls(&self) -> Vec<String> {
        let log = fs::read_to_string(self.dir("log")).unwrap_or_default();
        let _ = fs::remove_file(self.dir("log"));
        log.lines()
            .filter(|line| *line != "cargo --version")
            .map(str::to_string)
            .collect()
    }

    fn install_call(&self) -> String {
        format!(
            "cargo install|--path|{}|--locked|--force|--root|{}",
            env!("CARGO_MANIFEST_DIR"),
            self.dir("cargo-home").display()
        )
    }

    /// A `repoquiver` call for this sandbox's project.
    fn call(&self, command: &str, rest: &str) -> String {
        let project = self.dir("my project");
        format!("repoquiver {command}|--project|{}{rest}", project.display())
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[track_caller]
fn succeeded(output: &Output) {
    assert!(output.status.success(), "{}", text(output));
}

#[test]
fn installs_configures_and_uninstalls() {
    for script in scripts() {
        let sandbox = Sandbox::new(script);

        succeeded(&sandbox.run(Run::default()));
        assert_eq!(
            sandbox.calls(),
            [
                sandbox.install_call(),
                sandbox.call("init", "|--harness|auto|--transport|stdio-go"),
                sandbox.call("doctor", ""),
            ],
            "{script:?}"
        );

        // A dry run installs nothing and skips the health check.
        succeeded(&sandbox.run(Run {
            harness: Some("claude"),
            dry_run: true,
            ..Run::default()
        }));
        assert_eq!(
            sandbox.calls(),
            [sandbox.call("init", "|--harness|claude|--transport|stdio-go|--dry-run")],
            "{script:?}"
        );

        succeeded(&sandbox.run(Run {
            uninstall: true,
            ..Run::default()
        }));
        assert_eq!(
            sandbox.calls(),
            [
                sandbox.install_call(),
                sandbox.call("uninstall", "|--harness|auto"),
            ],
            "{script:?}"
        );
    }
}

#[test]
fn dry_run_without_an_installed_binary_builds_in_the_checkout() {
    for script in scripts() {
        let sandbox = Sandbox::new(script);
        succeeded(&sandbox.run(Run {
            dry_run: true,
            uninstall: true,
            ..Run::default()
        }));
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let build = format!(
            "cargo build|--release|--locked|--manifest-path|{}|--target-dir|{}",
            manifest.display(),
            sandbox.dir("target").display()
        );
        assert_eq!(
            sandbox.calls(),
            [
                build,
                sandbox.call("uninstall", "|--harness|auto|--dry-run"),
            ],
            "{script:?}"
        );
        assert!(!sandbox.dir("cargo-home").join("bin").exists());
    }
}

#[test]
fn without_cargo_the_release_binary_is_suggested() {
    // macOS binaries are published with major versions only.
    let version = match cfg!(target_os = "macos") {
        true => concat!(env!("CARGO_PKG_VERSION_MAJOR"), ".0.0"),
        false => env!("CARGO_PKG_VERSION"),
    };
    let asset = format!("repoquiver-{version}-");
    for script in scripts() {
        let sandbox = Sandbox::new(script);
        sandbox.remove_cargo();
        let output = sandbox.run(Run::default());
        let message = text(&output);
        assert!(!output.status.success(), "{script:?}: {message}");
        for want in [
            "cargo was not found",
            "https://rustup.rs",
            "https://github.com/kunalmalvi/repoquiver/releases",
            "repoquiver init --project",
        ] {
            assert!(message.contains(want), "{script:?}: no {want:?}: {message}");
        }
        // Asset names are only offered for the systems that have them.
        if script == Script::Sh || cfg!(windows) {
            assert!(message.contains(&asset), "{script:?}: {message}");
        }
        assert_eq!(sandbox.calls(), Vec::<String>::new(), "{script:?}");
    }
}

#[cfg(unix)]
#[test]
fn without_a_c_compiler_nothing_is_built() {
    let sandbox = Sandbox::new(Script::Sh);
    let output = sandbox.run(Run {
        env: &[("CC", "no-such-compiler")],
        ..Run::default()
    });
    let message = text(&output);
    assert!(!output.status.success(), "{message}");
    assert!(message.contains("no C compiler"), "{message}");
    assert!(message.contains("release binary"), "{message}");
    assert_eq!(sandbox.calls(), Vec::<String>::new());
}

#[test]
fn a_failed_build_configures_nothing() {
    for script in scripts() {
        let sandbox = Sandbox::new(script);
        let output = sandbox.run(Run {
            env: &[("FAKE_BUILD_FAILS", "1")],
            ..Run::default()
        });
        let message = text(&output);
        assert!(!output.status.success(), "{script:?}: {message}");
        assert!(
            message.contains("the build failed"),
            "{script:?}: {message}"
        );
        assert_eq!(sandbox.calls(), [sandbox.install_call()], "{script:?}");
    }
}

#[test]
fn a_failed_init_fails_the_installer() {
    for script in scripts() {
        let sandbox = Sandbox::new(script);
        let output = sandbox.run(Run {
            env: &[("FAKE_INIT_FAILS", "1")],
            ..Run::default()
        });
        assert_eq!(
            output.status.code(),
            Some(3),
            "{script:?}: {}",
            text(&output)
        );
        assert!(
            !sandbox
                .calls()
                .iter()
                .any(|c| c.starts_with("repoquiver doctor")),
            "{script:?}"
        );
    }
}

/// bash 3.2 (macOS) rejects a bare empty array under `set -u`; newer bash does
/// not, so running the script cannot show it.
#[test]
fn empty_arrays_are_expanded_safely() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("install.sh");
    let source = fs::read_to_string(script).unwrap();
    assert_eq!(
        source.matches(r#""${EXTRA_FLAGS[@]}""#).count(),
        source
            .matches(r#"${EXTRA_FLAGS[@]+"${EXTRA_FLAGS[@]}"}"#)
            .count(),
        r#"EXTRA_FLAGS must be expanded as ${{EXTRA_FLAGS[@]+"${{EXTRA_FLAGS[@]}}"}}"#
    );
}
