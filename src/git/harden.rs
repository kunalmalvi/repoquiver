//! The projects this server reads are untrusted, and git runs programs that a
//! repository's own configuration names. These settings stop it. The user's
//! system and global configuration stay in force.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use anyhow::{bail, Result};
use sha2::{Digest, Sha256};

use super::{capture, os_arg, MAX_OUTPUT_BYTES};
use crate::util::{self, Stamp};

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
/// Maximum number of `(dir, submodules)` override entries kept in memory.
const MAX_CACHE_ENTRIES: usize = 64;
/// Config files larger than this are never hashed during same-second rechecks.
const MAX_CONFIG_HASH_BYTES: u64 = 64 << 10;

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

#[derive(Hash, PartialEq, Eq)]
struct CacheKey {
    dir: PathBuf,
    submodules: bool,
    env: Vec<Option<OsString>>,
}

struct WatchedConfig {
    path: PathBuf,
    stamp: Option<Stamp>,
    hash: Option<[u8; 32]>,
}

struct WatchedIndex {
    path: PathBuf,
    stamp: Option<Stamp>,
}

struct CachedOverrides {
    overrides: Vec<(Vec<u8>, Vec<u8>)>,
    configs: Vec<WatchedConfig>,
    indices: Vec<WatchedIndex>,
}

static OVERRIDE_CACHE: LazyLock<Mutex<HashMap<CacheKey, CachedOverrides>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cache_key(dir: &Path, submodules: bool) -> Option<CacheKey> {
    // Dynamic config-override env vars make caching unsafe; bypass.
    if std::env::var_os("GIT_CONFIG_COUNT").is_some()
        || std::env::var_os("GIT_CONFIG_PARAMETERS").is_some()
        || std::env::var_os("GIT_CONFIG").is_some()
    {
        return None;
    }
    let env = [
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "HOME",
        "XDG_CONFIG_HOME",
    ]
    .into_iter()
    .map(std::env::var_os)
    .collect();
    Some(CacheKey {
        dir: dir.to_path_buf(),
        submodules,
        env,
    })
}

fn config_hash(path: &Path) -> Option<[u8; 32]> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_CONFIG_HASH_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    Some(Sha256::digest(&bytes).into())
}

fn path_just_written(path: &Path) -> bool {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .is_some_and(util::just_written)
}

impl CachedOverrides {
    fn is_valid(&self) -> bool {
        for watched in &self.configs {
            let now = Stamp::of(&watched.path);
            if now != watched.stamp {
                return false;
            }
            if now.is_some() && path_just_written(&watched.path) {
                match (watched.hash, config_hash(&watched.path)) {
                    (Some(old), Some(cur)) if old == cur => {}
                    _ => return false,
                }
            }
        }
        for watched in &self.indices {
            let now = Stamp::of(&watched.path);
            if now != watched.stamp {
                return false;
            }
            if now.is_some() && path_just_written(&watched.path) {
                return false;
            }
        }
        true
    }
}

/// Resolves the `.git` directory (handling `.git` files in worktrees/submodules).
fn resolve_git_dir(dir: &Path) -> Option<PathBuf> {
    let dot_git = dir.join(".git");
    let meta = fs::metadata(&dot_git).ok()?;
    if meta.is_dir() {
        return Some(dot_git);
    }
    if meta.is_file() && meta.len() <= 4096 {
        let content = fs::read_to_string(&dot_git).ok()?;
        return Some(dir.join(content.strip_prefix("gitdir:")?.trim()));
    }
    None
}

fn collect_standard_config_paths(
    dir: &Path,
    configs: &mut BTreeSet<PathBuf>,
    indices: &mut BTreeSet<PathBuf>,
    submodules: bool,
) {
    if let Some(git_dir) = resolve_git_dir(dir) {
        configs.insert(git_dir.join("config"));
        configs.insert(git_dir.join("config.worktree"));
        if let Ok(common) = fs::read_to_string(git_dir.join("commondir")) {
            let common_dir = git_dir.join(common.trim());
            configs.insert(common_dir.join("config"));
        }
        if submodules {
            indices.insert(git_dir.join("index"));
        }
    }
    if submodules {
        configs.insert(dir.join(".gitmodules"));
    }
}

fn collect_user_config_paths(configs: &mut BTreeSet<PathBuf>) {
    if let Some(global) = std::env::var_os("GIT_CONFIG_GLOBAL") {
        if !global.is_empty() {
            configs.insert(PathBuf::from(global));
        }
    } else {
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            configs.insert(home.join(".gitconfig"));
            configs.insert(home.join(".config").join("git").join("config"));
        }
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                configs.insert(PathBuf::from(xdg).join("git").join("config"));
            }
        }
    }
    if let Some(system) = std::env::var_os("GIT_CONFIG_SYSTEM") {
        if !system.is_empty() {
            configs.insert(PathBuf::from(system));
        }
    } else if std::env::var_os("GIT_CONFIG_NOSYSTEM").is_none() {
        configs.insert(PathBuf::from("/etc/gitconfig"));
    }
}

fn apply_overrides(command: &mut Command, overrides: &[(Vec<u8>, Vec<u8>)]) {
    // "--config-env" splits at the last "=", while "-c" splits at the first,
    // which a filter name may contain.
    for (index, (key, value)) in overrides.iter().enumerate() {
        let variable = format!("REPOQUIVER_GIT_CONFIG_{index}");
        let mut arg = OsString::from("--config-env=");
        arg.push(os_arg(key));
        arg.push("=");
        arg.push(&variable);
        command.arg(arg).env(variable, os_arg(value));
    }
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
    let key = cache_key(dir, submodules);
    if let Some(key) = &key {
        let cache = OVERRIDE_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = cache.get(key) {
            if entry.is_valid() {
                apply_overrides(command, &entry.overrides);
                return Ok(());
            }
        }
    }

    let mut settings = Settings::default();
    let mut watched_configs = BTreeSet::new();
    let mut watched_indices = BTreeSet::new();
    let mut cacheable = key.is_some();
    collect_user_config_paths(&mut watched_configs);

    let mut pending: Vec<(PathBuf, usize)> = vec![(dir.to_path_buf(), 0)];
    while let Some((dir, depth)) = pending.pop() {
        collect_standard_config_paths(&dir, &mut watched_configs, &mut watched_indices, submodules);
        let mut list = self::command(&dir);
        list.args(["config", "--list", "--show-origin", "--show-scope", "-z"]);
        let listing = capture(list, None, timeout, MAX_OUTPUT_BYTES)?;
        if !settings.add_with_origin(&dir, &listing, &mut watched_configs) {
            cacheable = false;
        }
        if submodules {
            let found = checked_out_submodules(&dir, timeout)?;
            if depth >= MAX_SUBMODULE_DEPTH && !found.is_empty() {
                bail!("submodules are nested too deeply");
            }
            pending.extend(found.into_iter().map(|sub| (sub, depth + 1)));
        }
    }
    let overrides = settings.overrides();
    apply_overrides(command, &overrides);

    if cacheable {
        if let Some(key) = key {
            let configs = watched_configs
                .into_iter()
                .map(|path| {
                    let stamp = Stamp::of(&path);
                    let hash = stamp.as_ref().and_then(|_| config_hash(&path));
                    WatchedConfig { path, stamp, hash }
                })
                .collect();
            let indices = watched_indices
                .into_iter()
                .map(|path| {
                    let stamp = Stamp::of(&path);
                    WatchedIndex { path, stamp }
                })
                .collect();
            let mut cache = OVERRIDE_CACHE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if cache.len() >= MAX_CACHE_ENTRIES && !cache.contains_key(&key) {
                cache.clear();
            }
            cache.insert(
                key,
                CachedOverrides {
                    overrides,
                    configs,
                    indices,
                },
            );
        }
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
    fn add_entry(&mut self, scope: &[u8], entry: &[u8]) {
        let mut parts = entry.splitn(2, |&b| b == b'\n');
        let key = parts.next().unwrap_or_default();
        // A key without a value is a true boolean.
        let value = parts.next().unwrap_or(b"true");
        if !(key.starts_with(b"filter.")
            || key.starts_with(b"gpg.")
            || key.starts_with(b"lfs.extension."))
        {
            return;
        }
        if !matches!(scope, b"system" | b"global" | b"command") {
            self.repository.insert(key.to_vec());
            return;
        }
        if key == b"gpg.program" || key == b"gpg.openpgp.program" {
            self.openpgp = Some(value.to_vec());
        }
        self.trusted.insert(key.to_vec(), value.to_vec());
    }

    #[cfg(test)]
    fn add(&mut self, listing: &[u8]) {
        let mut fields = listing.split(|&b| b == 0);
        while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
            self.add_entry(scope, entry);
        }
    }

    /// Parses `git config --list --show-origin --show-scope -z` output,
    /// recording every file origin read. Returns `false` if a non-file origin
    /// (such as a git blob) was encountered so callers skip caching.
    fn add_with_origin(
        &mut self,
        dir: &Path,
        listing: &[u8],
        origins: &mut BTreeSet<PathBuf>,
    ) -> bool {
        let mut cacheable = true;
        let mut fields = listing.split(|&b| b == 0);
        while let (Some(scope), Some(origin), Some(entry)) =
            (fields.next(), fields.next(), fields.next())
        {
            if let Some(raw_path) = origin.strip_prefix(b"file:") {
                let path = PathBuf::from(os_arg(raw_path));
                let full = if path.is_absolute() {
                    path
                } else {
                    dir.join(path)
                };
                origins.insert(full);
            } else if !origin.starts_with(b"command line:") && !origin.is_empty() {
                cacheable = false;
            }
            self.add_entry(scope, entry);
        }
        cacheable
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
