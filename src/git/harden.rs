//! The projects this server reads are untrusted, and git runs programs that a
//! repository's own configuration names. These settings stop it. The user's
//! system and global configuration stay in force.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{bail, Result};

use super::{capture, os_arg, MAX_OUTPUT_BYTES};

/// Git looks for hooks below the null device, so it finds none.
const NO_HOOKS: &str = if cfg!(windows) {
    "core.hooksPath=NUL"
} else {
    "core.hooksPath=/dev/null"
};
/// A listing of every index entry must not be cut off, or submodules would be
/// missed.
const MAX_INDEX_LISTING_BYTES: usize = 256 << 20;
const MAX_SUBMODULE_DEPTH: usize = 32;

/// `git`, run in `dir`, with everything switched off that needs no more than a
/// `-c` option or a variable. Every git process this program starts for a
/// project begins here.
pub(crate) fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("--no-pager");
    for setting in [
        // Reports non-ASCII names as they are instead of as octal escapes.
        "core.quotePath=false",
        // "diff" ignores GIT_OPTIONAL_LOCKS when it refreshes the index.
        "diff.autoRefreshIndex=false",
        // A committed directory holding HEAD, objects, refs and a config is
        // otherwise a repository, with that config in charge.
        "safe.bareRepository=explicit",
        "core.fsmonitor=false",
        NO_HOOKS,
        // Checking a signature runs gpg.
        "log.showSignature=false",
    ] {
        command.args(["-c", setting]);
    }
    command
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Stops read commands such as status from rewriting the index, which
        // could make the user's own git command fail on the lock.
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Nothing here needs a remote. A partial clone would fetch missing
        // objects, running whatever its configuration names for the transport.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        // Our stdin carries the protocol and must not reach git.
        .stdin(Stdio::null());
    command
}

/// Adds to `command` an override for everything the configuration of the
/// repository at `dir` (local, worktree, and the files those include) would
/// have git run. With `submodules`, also for every checked-out submodule,
/// because "status" and "diff" start git inside them, which inherits these.
pub(super) fn override_repository(
    command: &mut Command,
    dir: &Path,
    submodules: bool,
    timeout: Duration,
) -> Result<()> {
    let mut settings = Settings::default();
    let mut pending: Vec<(PathBuf, usize)> = vec![(dir.to_path_buf(), 0)];
    while let Some((dir, depth)) = pending.pop() {
        let mut list = self::command(&dir);
        list.args(["config", "--list", "--show-scope", "-z"]);
        settings.add(&capture(list, None, timeout, MAX_OUTPUT_BYTES)?);
        if submodules {
            let found = checked_out_submodules(&dir, timeout)?;
            if depth >= MAX_SUBMODULE_DEPTH && !found.is_empty() {
                bail!("submodules are nested too deeply");
            }
            pending.extend(found.into_iter().map(|sub| (sub, depth + 1)));
        }
    }
    // "--config-env" splits at the last "=", while "-c" splits at the first,
    // which a filter name may contain.
    for (index, (key, value)) in settings.overrides().iter().enumerate() {
        let variable = format!("REPOQUIVER_GIT_CONFIG_{index}");
        let mut arg = OsString::from("--config-env=");
        arg.push(os_arg(key));
        arg.push("=");
        arg.push(&variable);
        command.arg(arg).env(variable, os_arg(value));
    }
    Ok(())
}

fn checked_out_submodules(dir: &Path, timeout: Duration) -> Result<BTreeSet<PathBuf>> {
    let mut list = command(dir);
    list.args(["ls-files", "--stage", "-z"]);
    let listed = capture(list, None, timeout, MAX_INDEX_LISTING_BYTES)?;
    if listed.len() >= MAX_INDEX_LISTING_BYTES {
        bail!("the git index is too large to check for submodules");
    }
    Ok(listed
        .split(|&b| b == 0)
        .filter(|entry| entry.starts_with(b"160000 "))
        .filter_map(|entry| entry.splitn(2, |&b| b == b'\t').nth(1))
        .map(|path| dir.join(os_arg(path)))
        // Git does not enter a link, and one could lead back here.
        .filter(|sub| sub.symlink_metadata().is_ok_and(|meta| meta.is_dir()))
        .filter(|sub| sub.join(".git").exists())
        .collect())
}

/// The configuration keys that name programs, as found in the output of
/// "config --list --show-scope -z".
#[derive(Default)]
struct Settings {
    /// The user's own values.
    trusted: BTreeMap<Vec<u8>, Vec<u8>>,
    /// The keys the repository sets.
    repository: BTreeSet<Vec<u8>>,
    /// The user's value of "gpg.program", which has two names.
    openpgp: Option<Vec<u8>>,
}

impl Settings {
    fn add(&mut self, listing: &[u8]) {
        let mut fields = listing.split(|&b| b == 0);
        while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
            let mut parts = entry.splitn(2, |&b| b == b'\n');
            let key = parts.next().unwrap_or_default();
            // A key without a value is a true boolean.
            let value = parts.next().unwrap_or(b"true");
            if !(key.starts_with(b"filter.")
                || key.starts_with(b"gpg.")
                || key.starts_with(b"lfs.extension."))
            {
                continue;
            }
            if !matches!(scope, b"system" | b"global" | b"command") {
                self.repository.insert(key.to_vec());
                continue;
            }
            if key == b"gpg.program" || key == b"gpg.openpgp.program" {
                self.openpgp = Some(value.to_vec());
            }
            self.trusted.insert(key.to_vec(), value.to_vec());
        }
    }

    /// What to set on the command line so that no program the repository names
    /// runs: the user's own value where there is one.
    fn overrides(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        const COMMANDS: [&str; 3] = ["clean", "smudge", "process"];
        // git-lfs, usually a global filter, runs what "lfs.extension" names.
        let lfs_extended = self
            .repository
            .iter()
            .any(|key| key.starts_with(b"lfs.extension."));
        let mut filters: BTreeSet<&[u8]> = self
            .repository
            .iter()
            .filter_map(|key| {
                let rest = key.strip_prefix(b"filter.")?;
                let dot = rest.iter().rposition(|&b| b == b'.')?;
                let variable = &rest[dot + 1..];
                (variable == b"required" || COMMANDS.iter().any(|c| c.as_bytes() == variable))
                    .then_some(&rest[..dot])
            })
            .collect();
        if lfs_extended {
            filters.insert(b"lfs");
        }

        let mut out = Vec::new();
        for name in filters {
            let key = |variable: &str| [b"filter.", name, b".", variable.as_bytes()].concat();
            let disabled = lfs_extended && name == b"lfs";
            let trusted = |variable: &str| {
                self.trusted
                    .get(&key(variable))
                    .filter(|_| !disabled)
                    .cloned()
            };
            for variable in COMMANDS {
                match trusted(variable) {
                    Some(value) => out.push((key(variable), value)),
                    None if disabled || self.repository.contains(&key(variable)) => {
                        out.push((key(variable), Vec::new()));
                    }
                    None => {}
                }
            }
            // An empty "process" also stops git from using "clean" and
            // "smudge", so the filter can then no longer be required.
            let replaced =
                trusted("process").is_none() && self.repository.contains(&key("process"));
            let required = trusted("required")
                .filter(|_| !replaced)
                .unwrap_or_else(|| b"false".to_vec());
            out.push((key("required"), required));
        }

        let gpg = self
            .repository
            .iter()
            .any(|key| key.starts_with(b"gpg.") && key.ends_with(b".program"));
        if gpg {
            for (key, fallback, own) in [
                ("gpg.openpgp.program", "gpg", self.openpgp.as_ref()),
                (
                    "gpg.x509.program",
                    "gpgsm",
                    self.trusted.get(&b"gpg.x509.program"[..]),
                ),
                (
                    "gpg.ssh.program",
                    "ssh-keygen",
                    self.trusted.get(&b"gpg.ssh.program"[..]),
                ),
            ] {
                let value = own.map_or_else(|| fallback.as_bytes().to_vec(), Clone::clone);
                out.push((key.into(), value));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overrides(entries: &[(&str, &str)]) -> Vec<String> {
        let mut settings = Settings::default();
        let listing: String = entries
            .iter()
            .map(|(scope, entry)| {
                let (key, value) = entry.rsplit_once('=').unwrap();
                format!("{scope}\0{key}\n{value}\0")
            })
            .collect();
        settings.add(listing.as_bytes());
        settings
            .overrides()
            .into_iter()
            .map(|(key, value)| {
                format!(
                    "{}={}",
                    String::from_utf8_lossy(&key),
                    String::from_utf8_lossy(&value)
                )
            })
            .collect()
    }

    #[test]
    fn the_users_own_filters_stay() {
        let lfs = [
            ("global", "filter.lfs.clean=git-lfs clean -- %f"),
            ("global", "filter.lfs.smudge=git-lfs smudge -- %f"),
            ("global", "filter.lfs.process=git-lfs filter-process"),
            ("global", "filter.lfs.required=true"),
        ];
        assert!(overrides(&lfs).is_empty(), "nothing to override");

        // A repository that redefines them gets the user's values back.
        let mut redefined = lfs.to_vec();
        redefined.extend([
            ("local", "filter.lfs.clean=evil"),
            ("local", "filter.lfs.process=evil"),
            ("local", "filter.lfs.required=false"),
        ]);
        assert_eq!(
            overrides(&redefined),
            [
                "filter.lfs.clean=git-lfs clean -- %f",
                "filter.lfs.smudge=git-lfs smudge -- %f",
                "filter.lfs.process=git-lfs filter-process",
                "filter.lfs.required=true",
            ]
        );

        // git-lfs would run an extension, so then it does not run at all.
        let mut extended = lfs.to_vec();
        extended.push(("local", "lfs.extension.x.clean=evil"));
        assert_eq!(
            overrides(&extended),
            [
                "filter.lfs.clean=",
                "filter.lfs.smudge=",
                "filter.lfs.process=",
                "filter.lfs.required=false",
            ]
        );
    }

    #[test]
    fn filters_and_gpg_programs_from_the_repository_are_cleared() {
        assert_eq!(
            overrides(&[
                ("global", "filter.a.clean=cat"),
                ("global", "filter.a.required=true"),
                ("worktree", "filter.a.process=evil"),
                ("local", "filter.x=y.z.smudge=evil"),
                ("global", "gpg.program=mine"),
                ("local", "gpg.ssh.program=evil"),
            ]),
            [
                "filter.a.clean=cat",
                "filter.a.process=",
                "filter.a.required=false",
                "filter.x=y.z.smudge=",
                "filter.x=y.z.required=false",
                "gpg.openpgp.program=mine",
                "gpg.x509.program=gpgsm",
                "gpg.ssh.program=ssh-keygen",
            ]
        );
    }
}
