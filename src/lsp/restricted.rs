//! Restricted mode: a language server, and whatever it starts, has no network,
//! cannot see the usual credential files, and receives only the environment
//! variables that toolchains use. Where a system cannot enforce that, the
//! server is not started at all.

use std::ffi::OsStr;
#[cfg(target_os = "macos")]
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

use super::project::Project;

/// The variables passed on. Any other is withheld, whatever its name.
const KEPT: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "TERM",
    "TZ",
    "LANG",
    "LANGUAGE",
    "TMPDIR",
    "TMP",
    "TEMP",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "GOPATH",
    "GOCACHE",
    "GOMODCACHE",
    "GOROOT",
    "GOFLAGS",
    "GOENV",
    "GOOS",
    "GOARCH",
    "GOWORK",
    "GOTMPDIR",
    "GOEXPERIMENT",
    "CGO_ENABLED",
    "CARGO_HOME",
    "CARGO_TARGET_DIR",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "JAVA_HOME",
    "NODE_PATH",
    "NVM_DIR",
    "VOLTA_HOME",
    "PYENV_ROOT",
    "PYENV_VERSION",
    "VIRTUAL_ENV",
    "PYTHONHOME",
    "PYTHONPATH",
    "ASDF_DIR",
    "ASDF_DATA_DIR",
    "MISE_DATA_DIR",
    "MISE_CACHE_DIR",
    "MISE_CONFIG_DIR",
    "SDKROOT",
    "DEVELOPER_DIR",
    "TOOLCHAINS",
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "LIBRARY_PATH",
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
];

/// Where credentials are usually kept, below the home directory.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
const HIDDEN: &[&str] = &[
    ".ssh",
    ".aws",
    ".azure",
    ".gnupg",
    ".kube",
    ".docker",
    ".config/gcloud",
    ".config/gh",
    ".config/git/credentials",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".gem/credentials",
    ".m2/settings.xml",
    ".gradle/gradle.properties",
];

/// Leaves `command` with only the variables in [`KEPT`], and `LC_*`, of this
/// process.
pub(super) fn restrict_environment(command: &mut Command) {
    command.env_clear();
    command.envs(std::env::vars_os().filter(|(name, _)| kept(name)));
}

fn kept(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    name.starts_with("LC_") || KEPT.contains(&name)
}

/// The local sockets through which a program can have something outside its
/// isolation act for it: container engines, the session bus and key agents.
#[cfg(target_os = "linux")]
fn sockets() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = ["/run/docker.sock", "/run/podman/podman.sock"]
        .map(PathBuf::from)
        .into();
    // SAFETY: getuid has no requirements.
    let uid = unsafe { libc::getuid() };
    found.push(format!("/run/user/{uid}").into());
    found.extend(std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from));
    let agents = std::fs::read_dir("/tmp").into_iter().flatten().flatten();
    found.extend(
        agents
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("ssh-"))
            .map(|entry| entry.path()),
    );
    found
}

/// The credential files and directories, and on Linux the sockets, that exist.
/// Left alone are any that the project or the temporary copies are inside of.
/// On macOS no socket can be reached without the network.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn hidden(project: &Project) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let credentials = home
        .iter()
        .flat_map(|home| HIDDEN.iter().map(|below| home.join(below)));
    #[cfg(target_os = "linux")]
    let credentials = credentials.chain(sockets());
    let real = |path: PathBuf| crate::harness::files::eval_symlinks(&path).ok();
    let temporary = real(std::env::temp_dir());
    let mut found: Vec<PathBuf> = credentials
        .filter_map(real)
        .filter(|path| {
            !project.root.starts_with(path)
                && !temporary.as_ref().is_some_and(|t| t.starts_with(path))
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

/// Why a server cannot work in isolation here, for one that cannot.
pub(super) fn cannot(server: &str) -> Option<&'static str> {
    (cfg!(target_os = "macos") && server == "sourcekit-lsp")
        .then_some("its sourcekitd service does not start inside the macOS sandbox")
}

/// A command that runs `program`, and then whatever arguments are added, in
/// isolation.
pub(super) fn command(project: &Project, program: &OsStr) -> Result<Command, String> {
    isolate(project, program, hidden(project))
}

/// As [`command`], hiding the paths given.
#[cfg(target_os = "linux")]
fn isolate(project: &Project, program: &OsStr, hidden: Vec<PathBuf>) -> Result<Command, String> {
    /// Hides each path before `--`, then runs what follows it in a namespace
    /// of its own, where those mounts are locked: nothing there can undo them,
    /// whatever user it runs as.
    const SCRIPT: &str = "set -e
unshare=$1 user=$2 group=$3
shift 3
while [ \"$1\" != -- ]; do
  if [ -d \"$1\" ]; then mount -t tmpfs tmpfs \"$1\"; else mount --bind /dev/null \"$1\"; fi
  shift
done
shift
exec \"$unshare\" -U --map-user=\"$user\" --map-group=\"$group\" -m -- \"$@\"";
    // SAFETY: getuid and getgid have no requirements.
    let (user, group) = unsafe { (libc::getuid(), libc::getgid()) };
    let unshare = project
        .resolve("unshare")
        .map_err(|e| format!("needs unshare from util-linux: {e}"))?;
    let isolated = |program: &OsStr| {
        let mut command = Command::new(&unshare);
        // New user, network and mount namespaces.
        command.args(["-rnm", "--", "/bin/sh", "-c", SCRIPT, "sh"]);
        command.arg(&unshare);
        command.args([user.to_string(), group.to_string()]);
        command.args(&hidden).arg("--").arg(program);
        command
    };
    let mut probe = isolated(OsStr::new("true"));
    probe.current_dir("/").envs(project.environment());
    match probe.output() {
        Ok(output) if output.status.success() => Ok(isolated(program)),
        Ok(output) => Err(format!(
            "this system does not let it isolate a process ({})",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Err(error) => Err(format!("unshare did not run: {error}")),
    }
}

/// As above, with the system's sandbox.
#[cfg(target_os = "macos")]
fn isolate(_project: &Project, program: &OsStr, hidden: Vec<PathBuf>) -> Result<Command, String> {
    const SANDBOX: &str = "/usr/bin/sandbox-exec";
    if !std::path::Path::new(SANDBOX).is_file() {
        return Err(format!("{SANDBOX} is missing"));
    }
    let mut command = Command::new(SANDBOX);
    // Neither may it have another program, outside the sandbox, act for it.
    let mut profile = String::from(
        "(version 1)(allow default)(deny network*)\
         (deny appleevent-send)(deny job-creation)(deny lsopen)",
    );
    // Paths are passed as parameters, so that none is read as part of the
    // profile.
    for (at, path) in hidden.iter().enumerate() {
        let mut definition = OsString::from(format!("H{at}="));
        definition.push(path);
        command.arg("-D").arg(definition);
        profile.push_str(&format!(
            "(deny file-read* file-write* (subpath (param \"H{at}\")))"
        ));
    }
    command.arg("-p").arg(profile).arg(program);
    Ok(command)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn isolate(_project: &Project, _program: &OsStr, _hidden: Vec<PathBuf>) -> Result<Command, String> {
    Err("not available on this operating system".to_string())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    /// What a restricted process can reach: no network, not the hidden files,
    /// and no variable beyond the kept ones.
    #[cfg(unix)]
    #[test]
    fn an_isolated_process_reaches_neither_network_nor_hidden_files() {
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        let root = crate::harness::files::eval_symlinks(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("keys")).unwrap();
        std::fs::write(root.join("keys/id"), "hidden-key").unwrap();
        std::fs::write(root.join("netrc"), "hidden-password").unwrap();
        std::fs::write(root.join("open"), "readable").unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.write_all(b"HTTP/1.0 200 OK\r\n\r\nreached-network");
            }
        });

        let project = super::Project::new(root.clone());
        let hidden = vec![root.join("keys"), root.join("netrc")];
        let mut command = match super::isolate(&project, OsStr::new("/bin/sh"), hidden) {
            Ok(command) => command,
            Err(why) => {
                let required = std::env::var_os("REQUIRE_RESTRICTED_MODE").is_some();
                assert!(!required, "restricted mode unavailable: {why}");
                eprintln!("skipped: restricted mode unavailable: {why}");
                return;
            }
        };
        super::restrict_environment(&mut command);
        // Also with what a hostile program would try: unmounting, a namespace
        // of its own, and the files as a process outside sees them.
        let outside = format!("/proc/{}/root{}", std::process::id(), root.display());
        let script = format!(
            "cat open; cat keys/id netrc; curl -s --max-time 5 http://{address}/; env; \
             umount keys netrc; cat keys/id netrc; \
             unshare -rm sh -c 'umount keys netrc; cat keys/id netrc'; \
             cat {outside}/keys/id; true"
        );
        let output = command
            .args(["-c", &script])
            .current_dir(&root)
            .output()
            .unwrap();
        let seen = String::from_utf8_lossy(&output.stdout);
        assert!(seen.contains("readable"), "{output:?}");
        for never in [
            "hidden-key",
            "hidden-password",
            "reached-network",
            "CARGO_PKG_NAME",
        ] {
            assert!(!seen.contains(never), "{never}: {seen}");
        }
    }

    #[test]
    fn only_toolchain_variables_are_kept() {
        for name in [
            "HOME",
            "PATH",
            "LC_ALL",
            "GOPATH",
            "CARGO_HOME",
            "JAVA_HOME",
        ] {
            assert!(super::kept(OsStr::new(name)), "{name}");
        }
        // Whatever they are called, including names that no pattern marks.
        for name in [
            "DATABASE_URL",
            "MY_CO_PAT",
            "GITHUB_TOKEN",
            "SSH_AUTH_SOCK",
            "AWS_PROFILE",
            "HTTPS_PROXY",
        ] {
            assert!(!super::kept(OsStr::new(name)), "{name}");
        }
    }
}
