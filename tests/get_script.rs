//! Runs get.sh and get.ps1 against a local stand-in for the GitHub releases, so
//! that nothing is downloaded from the network.
//!
//! get.sh is run on macOS and Linux (with `uname` replaced to try the other
//! system), get.ps1 on Windows with each PowerShell installed.

use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;
use std::thread;

use sha2::{Digest, Sha256};

const PLATFORMS: [&str; 6] = [
    "linux-amd64",
    "linux-arm64",
    "darwin-amd64",
    "darwin-arm64",
    "windows-amd64",
    "windows-arm64",
];

/// The releases of the stand-in, listed newest first as GitHub does. Only the
/// first version has macOS binaries, and the newest is a pre-release. Sorted as
/// text, 1.9.0 would come after 1.10.0.
const RELEASES: [(&str, bool); 4] = [
    ("1.11.0-rc.1", false),
    ("1.10.0", false),
    ("1.9.0", false),
    ("1.0.0", true),
];

const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "amd64"
};
const OS: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "darwin"
} else {
    "linux"
};

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(format!("{name}{EXE_SUFFIX}")))
        .find(|file| file.is_file())
}

/// The shells that can run an installer here.
fn shells() -> Vec<PathBuf> {
    let found: Vec<PathBuf> = if cfg!(windows) {
        ["pwsh", "powershell"]
            .into_iter()
            .filter_map(on_path)
            .collect()
    } else if on_path("curl").is_some() {
        on_path("sh").into_iter().collect()
    } else {
        Vec::new()
    };
    if found.is_empty() {
        assert!(
            std::env::var_os("GITHUB_ACTIONS").is_none(),
            "the tools to run the installer are needed on CI"
        );
        eprintln!("skipped: the installer cannot be run here");
    }
    found
}

/// A program that stands in for a release binary on Windows.
fn windows_program() -> &'static [u8] {
    static PROGRAM: OnceLock<Vec<u8>> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("get-script");
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fake.rs");
        fs::write(&source, "fn main() { println!(\"repoquiver stand-in\"); }").unwrap();
        let program = dir.join("fake.exe");
        let beside_cargo = Path::new(env!("CARGO")).with_file_name(format!("rustc{EXE_SUFFIX}"));
        let rustc = if beside_cargo.is_file() {
            beside_cargo
        } else {
            PathBuf::from("rustc")
        };
        let status = Command::new(rustc)
            .arg("-o")
            .arg(&program)
            .arg(&source)
            .status()
            .expect("run rustc");
        assert!(status.success(), "the stand-in did not compile");
        fs::read(program).unwrap()
    })
}

fn asset_name(version: &str, platform: &str) -> String {
    let exe = if platform.starts_with("windows") {
        ".exe"
    } else {
        ""
    };
    format!("repoquiver-{version}-{platform}{exe}")
}

/// The content of an asset, which tells which one was installed.
fn asset(version: &str, platform: &str) -> Vec<u8> {
    if platform.starts_with("windows") && cfg!(windows) {
        // Bytes after a program do not stop it running.
        let mark = format!("\n{version} {platform}");
        [windows_program(), mark.as_bytes()].concat()
    } else {
        format!("#!/bin/sh\necho 'repoquiver {version}' # {platform}\n").into_bytes()
    }
}

/// A directory laid out as `REPOQUIVER_BASE_URL` expects.
fn publish(mirror: &Path) {
    let mut releases = Vec::new();
    for (version, mac) in RELEASES {
        let dir = mirror.join("download").join(format!("v{version}"));
        fs::create_dir_all(&dir).unwrap();
        let mut assets = Vec::new();
        let mut checksums = String::new();
        for platform in PLATFORMS {
            if platform.starts_with("darwin") && !mac {
                continue;
            }
            let (name, content) = (asset_name(version, platform), asset(version, platform));
            let hash: String = Sha256::digest(&content)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            checksums.push_str(&format!("{hash}  {name}\n"));
            fs::write(dir.join(&name), content).unwrap();
            assets.push(serde_json::json!({
                "name": name,
                "browser_download_url":
                    format!("https://github.com/o/r/releases/download/v{version}/{name}"),
            }));
        }
        fs::write(dir.join("checksums.txt"), checksums).unwrap();
        releases.push(serde_json::json!({
            "tag_name": format!("v{version}"),
            "body": "Notes, with \"browser_download_url\": \"/download/v9.9.9/x\" quoted.",
            "assets": assets,
        }));
    }
    let listing = serde_json::Value::Array(releases).to_string();
    fs::write(mirror.join("releases.json"), listing).unwrap();
}

/// Serves the files below `root` on a port of this machine. PowerShell cannot
/// download `file://` URLs.
fn serve(root: PathBuf) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let root = root.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(&stream);
                let mut request = String::new();
                if reader.read_line(&mut request).is_err() {
                    return;
                }
                let mut header = String::new();
                while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                    header.clear();
                }
                let path = request.split_whitespace().nth(1).unwrap_or_default();
                let file = root.join(path.trim_start_matches('/'));
                let (status, body) = match fs::read(file) {
                    Ok(body) => ("200 OK", body),
                    Err(_) => ("404 Not Found", Vec::new()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let mut out = &stream;
                let _ = out
                    .write_all(head.as_bytes())
                    .and_then(|()| out.write_all(&body));
            });
        }
    });
    format!("http://{address}")
}

struct Sandbox {
    shell: PathBuf,
    root: tempfile::TempDir,
    base_url: String,
}

impl Sandbox {
    fn new(shell: PathBuf) -> Sandbox {
        let root = tempfile::tempdir().unwrap();
        for dir in ["mirror", "home", "tools", "temp"] {
            fs::create_dir(root.path().join(dir)).unwrap();
        }
        let mirror = root.path().join("mirror");
        publish(&mirror);
        let base_url = if cfg!(windows) {
            serve(mirror)
        } else {
            format!("file://{}", mirror.display())
        };
        Sandbox {
            shell,
            root,
            base_url,
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn installed(&self) -> PathBuf {
        self.dir("my bin").join(format!("repoquiver{EXE_SUFFIX}"))
    }

    fn script(&self) -> PathBuf {
        let name = if cfg!(windows) { "get.ps1" } else { "get.sh" };
        Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
    }

    /// The installer, run as the one-line command runs it.
    fn command(&self) -> Command {
        let mut command = Command::new(&self.shell);
        if cfg!(windows) {
            let script = self.script().display().to_string().replace('\'', "''");
            command.args(["-NoProfile", "-NonInteractive", "-Command"]);
            // The message alone: PowerShell 7 wraps errors it formats itself.
            command.arg(format!(
                "try {{ Invoke-Expression (Get-Content -Raw -LiteralPath '{script}') }} \
                 catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}"
            ));
            // PowerShell 7 puts its own modules here, which 5.1 cannot load.
            command.env_remove("PSModulePath");
        } else {
            command.stdin(Stdio::from(fs::File::open(self.script()).unwrap()));
        }
        let system = std::env::var_os("PATH").unwrap();
        let mut path = vec![self.dir("tools")];
        path.extend(std::env::split_paths(&system));
        command
            .current_dir(self.root.path())
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("HOME", self.dir("home"))
            .env("LOCALAPPDATA", self.dir("home"))
            .env("TMPDIR", self.dir("temp"))
            .env("REPOQUIVER_BASE_URL", &self.base_url)
            .env("REPOQUIVER_INSTALL_DIR", self.dir("my bin"))
            .env_remove("REPOQUIVER_VERSION");
        command
    }

    fn run(&self, env: &[(&str, &str)]) -> Output {
        self.command()
            .envs(env.iter().copied())
            .output()
            .expect("run the installer")
    }

    /// The names in the install directory.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.dir("my bin"))
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[track_caller]
    fn has_installed(&self, version: &str, platform: &str) {
        assert_eq!(
            fs::read(self.installed()).unwrap(),
            asset(version, platform)
        );
        let want = format!("repoquiver{EXE_SUFFIX}");
        assert_eq!(self.names(), [want], "nothing else is left behind");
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
fn succeeded(output: &Output) -> String {
    let text = text(output);
    assert!(output.status.success(), "{text}");
    text
}

#[track_caller]
fn refused(output: &Output, why: &str) {
    let text = text(output);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains(why), "{why:?}: {text}");
}

#[test]
fn installs_the_newest_release_and_updates_it() {
    for shell in shells() {
        let sandbox = Sandbox::new(shell);
        let platform = format!("{OS}-{ARCH}");
        let newest = if OS == "darwin" { "1.0.0" } else { "1.10.0" };

        let message = succeeded(&sandbox.run(&[]));
        sandbox.has_installed(newest, &platform);
        assert!(message.contains("Add it to your PATH"), "{message}");
        assert!(message.contains("repoquiver init"), "{message}");

        // A chosen version replaces it, and needs no list of releases.
        fs::remove_file(sandbox.dir("mirror").join("releases.json")).unwrap();
        for version in ["v1.9.0", "1.11.0-rc.1"] {
            if OS == "darwin" {
                break;
            }
            succeeded(&sandbox.run(&[("REPOQUIVER_VERSION", version)]));
            sandbox.has_installed(version.trim_start_matches('v'), &platform);
        }
        refused(&sandbox.run(&[]), "releases");
    }
}

#[test]
fn installs_into_the_home_directory_by_default() {
    for shell in shells() {
        let sandbox = Sandbox::new(shell);
        let message = succeeded(&sandbox.run(&[("REPOQUIVER_INSTALL_DIR", "")]));
        let directory = if cfg!(windows) {
            "home/Programs/repoquiver"
        } else {
            "home/.local/bin"
        };
        let installed = sandbox
            .dir(directory)
            .join(format!("repoquiver{EXE_SUFFIX}"));
        assert!(installed.is_file(), "{message}");
    }
}

#[test]
fn a_bad_download_installs_nothing() {
    for shell in shells() {
        let sandbox = Sandbox::new(shell);
        let platform = format!("{OS}-{ARCH}");
        succeeded(&sandbox.run(&[("REPOQUIVER_VERSION", "1.0.0")]));

        // A release with a binary for this system: macOS has only the first.
        let version = if OS == "darwin" { "1.0.0" } else { "1.10.0" };
        let release = sandbox
            .dir("mirror")
            .join("download")
            .join(format!("v{version}"));
        let file = release.join(asset_name(version, &platform));
        fs::write(&file, b"tampered with").unwrap();
        let choose: &[(&str, &str)] = &[("REPOQUIVER_VERSION", version)];
        refused(&sandbox.run(choose), "checksum mismatch");
        sandbox.has_installed("1.0.0", &platform);

        fs::write(release.join("checksums.txt"), "0000  something-else\n").unwrap();
        refused(&sandbox.run(choose), "does not list");
        fs::remove_file(release.join("checksums.txt")).unwrap();
        refused(&sandbox.run(choose), "checksums.txt");
        fs::remove_file(&file).unwrap();
        assert!(!sandbox.run(choose).status.success());
        sandbox.has_installed("1.0.0", &platform);
    }
}

#[test]
fn only_https_and_local_mirrors_are_used() {
    for shell in shells() {
        let sandbox = Sandbox::new(shell);
        for url in ["http://example.com/mirror", "ftp://example.com/mirror"] {
            refused(&sandbox.run(&[("REPOQUIVER_BASE_URL", url)]), "https");
        }
        refused(
            &sandbox.run(&[("REPOQUIVER_VERSION", "1/../..")]),
            "not a version",
        );
        assert_eq!(sandbox.names(), Vec::<String>::new());
    }
}

/// `uname` is replaced, so that the rules for macOS are tried on Linux too.
#[cfg(unix)]
#[test]
fn macos_falls_back_to_the_newest_release_with_its_binaries() {
    use std::os::unix::fs::PermissionsExt;
    for shell in shells() {
        let sandbox = Sandbox::new(shell);
        let uname = sandbox.dir("tools").join("uname");
        let fake = "#!/bin/sh\ncase $1 in -s) echo Darwin ;; -m) echo arm64 ;; esac\n";
        fs::write(&uname, fake).unwrap();
        fs::set_permissions(&uname, fs::Permissions::from_mode(0o755)).unwrap();

        let message = succeeded(&sandbox.run(&[]));
        sandbox.has_installed("1.0.0", "darwin-arm64");
        for want in [
            "Release v1.10.0 has no darwin-arm64 binary; installing v1.0.0",
            "macOS binaries are published with x.0.0 versions only",
        ] {
            assert!(message.contains(want), "{message}");
        }
        refused(
            &sandbox.run(&[("REPOQUIVER_VERSION", "1.10.0")]),
            "x.0.0 versions only",
        );
    }
}

/// `curl | sh` runs what has arrived when a download breaks off.
#[cfg(unix)]
#[test]
fn a_truncated_script_does_nothing() {
    for shell in shells() {
        let sandbox = Sandbox::new(shell.clone());
        let script = fs::read_to_string(sandbox.script()).unwrap();
        let body = script
            .strip_suffix("main \"$@\"\n")
            .expect("main is called on the last line");
        let lines = body.match_indices('\n').map(|(at, _)| at + 1);
        let partial_call = ["m", "mai", "main \"", "main \"$"].map(|call| format!("{body}{call}"));
        let cuts = lines.map(|at| script[..at].to_string()).chain(partial_call);
        for (number, cut) in cuts.enumerate() {
            let file = sandbox.dir("temp").join("cut.sh");
            fs::write(&file, &cut).unwrap();
            let output = sandbox
                .command()
                .stdin(Stdio::from(fs::File::open(&file).unwrap()))
                .output()
                .unwrap();
            assert!(
                !sandbox.dir("my bin").exists(),
                "cut {number} ran: {}",
                text(&output)
            );
        }
    }
}
