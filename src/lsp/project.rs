//! Finding programs for a project without ever running one that the project
//! supplies.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use crate::harness::files::{eval_symlinks, lexical_clean};

pub(super) type Env = Vec<(&'static str, OsString)>;

/// The project the servers are started for.
pub(super) struct Project {
    /// Absolute, with links resolved.
    pub root: PathBuf,
    /// Tests replace the PATH of this process.
    pub path_override: Option<OsString>,
    rust_toolchain: OnceLock<Result<Option<String>, String>>,
    java: OnceLock<Result<Java, String>>,
}

/// A Java installation outside the project.
#[derive(Clone, Debug)]
pub(super) struct Java {
    pub home: PathBuf,
    pub executable: PathBuf,
    /// The `java.version` property.
    pub version: String,
}

fn same_component(a: Component<'_>, b: Component<'_>) -> bool {
    if cfg!(windows) {
        a.as_os_str().to_string_lossy().to_lowercase()
            == b.as_os_str().to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// `path` relative to `dir`, when it is `dir` or lies below it by name.
pub(super) fn relative_within(dir: &Path, path: &Path) -> Option<PathBuf> {
    let (dir, path) = (lexical_clean(dir), lexical_clean(path));
    let mut rest = path.components();
    for want in dir.components() {
        if !same_component(want, rest.next()?) {
            return None;
        }
    }
    Some(rest.as_path().to_path_buf())
}

pub(super) fn within(dir: &Path, path: &Path) -> bool {
    relative_within(dir, path).is_some()
}

#[cfg(unix)]
fn executable(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let info = std::fs::metadata(path).ok()?;
    (!info.is_dir() && info.permissions().mode() & 0o111 != 0).then(|| path.to_path_buf())
}

/// The file Windows would run for a name without an extension.
#[cfg(not(unix))]
fn executable(path: &Path) -> Option<PathBuf> {
    let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".com;.exe;.bat;.cmd".to_string());
    if path.extension().is_some() && path.is_file() {
        return Some(path.to_path_buf());
    }
    extensions
        .split(';')
        .filter(|e| !e.is_empty())
        .find_map(|extension| {
            let mut name = path.as_os_str().to_owned();
            name.push(extension.to_lowercase());
            let candidate = PathBuf::from(name);
            candidate.is_file().then_some(candidate)
        })
}

/// What a command that succeeds in time writes to standard output, or to
/// standard error when that is where it reports.
pub(super) fn output(mut command: Command, timeout: Duration, errors: bool) -> Option<Vec<u8>> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if errors {
        command.stderr(Stdio::piped());
    } else {
        command.stdout(Stdio::piped());
    }
    let mut child = command.spawn().ok()?;
    let mut pipe: Box<dyn Read + Send> = match child.stderr.take() {
        Some(stderr) => Box::new(stderr),
        None => Box::new(child.stdout.take()?),
    };
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        pipe.read_to_end(&mut out).map(|_| out)
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return reader.join().ok()?.ok(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

impl Project {
    pub fn new(root: PathBuf) -> Self {
        Project {
            root,
            path_override: None,
            rust_toolchain: OnceLock::new(),
            java: OnceLock::new(),
        }
    }

    fn real_root(&self) -> Result<PathBuf, String> {
        eval_symlinks(&self.root)
    }

    /// PATH without relative entries and directories of the project.
    pub fn search_path(&self) -> Vec<PathBuf> {
        let real_root = self.real_root().unwrap_or_else(|_| self.root.clone());
        let path = self
            .path_override
            .clone()
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        std::env::split_paths(&path)
            .filter(|dir| {
                dir.is_absolute()
                    && eval_symlinks(dir)
                        .is_ok_and(|real| !within(&self.root, dir) && !within(&real_root, &real))
            })
            .collect()
    }

    /// What a server and its helpers, such as node or go, run with, on top of
    /// the environment of this process.
    pub fn environment(&self) -> Env {
        vec![
            (
                "PATH",
                std::env::join_paths(self.search_path()).unwrap_or_default(),
            ),
            // Windows otherwise looks in the working directory, the project, first.
            ("NoDefaultCurrentDirectoryInExePath", "1".into()),
            ("MISE_IGNORED_CONFIG_PATHS", self.ignored_by_mise()),
        ]
    }

    /// A shim of the mise version manager found on PATH obeys the config files
    /// of the directory it runs in, and `.tool-versions` may say
    /// `go path:./anything`. Tells mise to ignore those in the project.
    fn ignored_by_mise(&self) -> OsString {
        let mut paths: Vec<PathBuf> = std::env::var_os("MISE_IGNORED_CONFIG_PATHS")
            .map(|value| std::env::split_paths(&value).collect())
            .unwrap_or_default();
        paths.push(self.root.clone());
        std::env::join_paths(paths).unwrap_or_else(|_| self.root.clone().into())
    }

    /// Finds a program on PATH, never one that the project supplies.
    pub fn resolve(&self, name: &str) -> Result<PathBuf, String> {
        let real_root = self.real_root()?;
        self.search_path()
            .iter()
            .filter_map(|dir| executable(&dir.join(name)))
            .find(|path| eval_symlinks(path).is_ok_and(|real| !within(&real_root, &real)))
            .ok_or_else(|| format!("{name} is not installed outside the project"))
    }

    /// A regular file outside the project, with its links resolved.
    pub fn outside_file(&self, candidate: &Path) -> Option<PathBuf> {
        let real_root = self.real_root().ok()?;
        let real = eval_symlinks(candidate).ok()?;
        (!within(&real_root, &real) && real.is_file()).then_some(real)
    }

    /// Overrides what `.cargo/config.toml` and `rust-toolchain.toml` could
    /// otherwise use to run a program from the project.
    pub fn rust_env(&self) -> Result<Env, String> {
        let rustc = self.resolve("rustc")?;
        let mut env: Env = vec![
            ("RUSTC", rustc.into()),
            ("RUSTC_WRAPPER", "".into()),
            ("RUSTC_WORKSPACE_WRAPPER", "".into()),
            ("CARGO_NET_OFFLINE", "true".into()),
        ];
        let toolchain = self.rust_toolchain.get_or_init(|| {
            // Not a rustup installation: there is no toolchain file to obey.
            let Ok(rustup) = self.resolve("rustup") else {
                return Ok(None);
            };
            let mut command = Command::new(rustup);
            super::manager::withhold_secrets(&mut command);
            // Outside the project, so its files do not apply.
            command
                .arg("default")
                .current_dir(std::env::temp_dir())
                .envs(self.environment());
            output(command, Duration::from_secs(15), false)
                .and_then(|out| {
                    String::from_utf8_lossy(&out)
                        .split_whitespace()
                        .next()
                        .map(str::to_string)
                })
                .map(Some)
                .ok_or_else(|| {
                    "cannot determine the default Rust toolchain (rustup default)".to_string()
                })
        });
        if let Some(name) = toolchain.as_ref().map_err(Clone::clone)? {
            env.push(("RUSTUP_TOOLCHAIN", name.into()));
        }
        Ok(env)
    }

    /// The Java named by `JAVA_HOME`, or else by PATH, when it is outside the
    /// project.
    pub fn java(&self) -> Result<Java, String> {
        self.java.get_or_init(|| self.find_java()).clone()
    }

    fn find_java(&self) -> Result<Java, String> {
        let binary = if cfg!(windows) { "java.exe" } else { "java" };
        let named = std::env::var_os("JAVA_HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .and_then(|home| self.outside_file(&home.join("bin").join(binary)));
        let program = match named {
            Some(program) => program,
            None => self.resolve("java")?,
        };
        // Asking Java where it lives sees through version manager shims. It runs
        // outside the project, so that the project does not choose the answer.
        let mut command = Command::new(program);
        super::manager::withhold_secrets(&mut command);
        command
            .args(["-XshowSettings:properties", "-version"])
            .current_dir(std::env::temp_dir())
            .envs(self.environment());
        let report = output(command, Duration::from_secs(30), true).ok_or("java does not run")?;
        let report = String::from_utf8_lossy(&report);
        let property = |name: &str| {
            report.lines().find_map(|line| {
                line.trim()
                    .strip_prefix(name)?
                    .trim_start()
                    .strip_prefix('=')
                    .map(str::trim)
            })
        };
        let (Some(home), Some(version)) = (property("java.home"), property("java.version")) else {
            return Err("java did not say where it is installed".to_string());
        };
        let executable = self
            .outside_file(&Path::new(home).join("bin").join(binary))
            .ok_or("java is not installed outside the project")?;
        Ok(Java {
            home: PathBuf::from(home),
            executable,
            version: version.to_string(),
        })
    }

    /// Finds a `tsserver.js` installed outside the project: next to the
    /// language server, or belonging to the `tsc` on PATH.
    pub fn global_tsserver(&self, server: &Path) -> Result<PathBuf, String> {
        self.real_root()?;
        let mut candidates = Vec::new();
        let library = Path::new("lib").join("tsserver.js");
        if let Ok(tsc) = self.resolve("tsc") {
            if let Ok(real) = eval_symlinks(&tsc) {
                candidates.extend(
                    real.parent()
                        .and_then(Path::parent)
                        .map(|d| d.join(&library)),
                );
            }
            // Windows npm shims sit beside node_modules.
            candidates.extend(
                tsc.parent()
                    .map(|d| d.join("node_modules/typescript").join(&library)),
            );
        }
        if let Ok(real) = eval_symlinks(server) {
            let modules = real.parent().and_then(Path::parent).and_then(Path::parent);
            candidates.extend(modules.map(|d| d.join("typescript").join(&library)));
        }
        candidates.iter().find_map(|candidate| self.outside_file(candidate)).ok_or_else(|| {
            "TypeScript 5 is not installed outside the project (npm install -g typescript@5; version 7 has no tsserver)"
                .to_string()
        })
    }
}

/// Keeps gopls from downloading anything or editing go.mod, while keeping the
/// user's build flags.
pub(super) fn go_env() -> Env {
    let mut flags = std::env::var_os("GOFLAGS").unwrap_or_default();
    if !flags.to_string_lossy().contains("-mod=") {
        let text = format!("{} -mod=readonly", flags.to_string_lossy());
        flags = text.trim().into();
    }
    vec![
        ("GOFLAGS", flags),
        // GOPROXY alone does not stop direct fetches of GOPRIVATE modules.
        ("GOPROXY", "off".into()),
        ("GOVCS", "*:off".into()),
        ("GOTOOLCHAIN", "local".into()),
    ]
}
