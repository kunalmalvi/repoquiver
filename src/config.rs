//! Server configuration from defaults, an optional YAML file, environment
//! variables, and command-line flags, in that order.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;

use crate::indexer::Budgets;

pub const DEFAULT_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// The keys a config file may set, the fields of `FileConfig`.
const FILE_KEYS: [&str; 15] = [
    "project_path",
    "watch",
    "verbose",
    "workers",
    "refresh_interval",
    "history_dir",
    "lsp",
    "lsp_restricted",
    "tools",
    "max_file_size",
    "max_files",
    "max_total_size",
    "max_memory",
    "index_timeout",
    "parse_timeout",
];

/// The budget settings: config file key, environment variable, and, with
/// dashes for underscores, command-line flag.
pub const BUDGET_KEYS: [(&str, &str); 6] = [
    ("max_file_size", "REPOQUIVER_MAX_FILE_SIZE"),
    ("max_files", "REPOQUIVER_MAX_FILES"),
    ("max_total_size", "REPOQUIVER_MAX_TOTAL_SIZE"),
    ("max_memory", "REPOQUIVER_MAX_MEMORY"),
    ("index_timeout", "REPOQUIVER_INDEX_TIMEOUT"),
    ("parse_timeout", "REPOQUIVER_PARSE_TIMEOUT"),
];

/// Longer than any scan, and short enough to add to the current time.
const LONGEST_TIMEOUT: Duration = Duration::from_secs(30 * 24 * 3600);

/// The keys of a config file that set nothing.
fn unknown_keys(data: &str) -> Vec<String> {
    let parsed = serde_yaml_ng::from_str::<serde_yaml_ng::Mapping>(data).unwrap_or_default();
    parsed
        .keys()
        .filter_map(|key| key.as_str())
        .filter(|key| !FILE_KEYS.contains(key))
        .map(str::to_string)
        .collect()
}

#[derive(Clone, Debug)]
pub struct Config {
    pub project_path: PathBuf,
    pub watch: bool,
    pub verbose: bool,
    /// Suppress info logs (used by standalone CLI query subcommands).
    pub quiet: bool,
    pub workers: usize,
    /// How stale the index may get before a query rescans. `None` means the
    /// project is scanned only once per process.
    pub refresh_interval: Option<Duration>,
    /// Empty means the user configuration directory.
    pub history_dir: Option<PathBuf>,
    /// Ask installed language servers about references. Off by default because
    /// they can execute code from the project.
    pub lsp: bool,
    /// Start language servers without network access, sight of credential
    /// files, or environment variables beyond those toolchains use.
    pub lsp_restricted: bool,
    /// Offer agents only the core tools, which costs less of their context.
    pub core_tools: bool,
    /// Limits on what is indexed. None by default.
    pub budgets: Budgets,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct FileConfig {
    project_path: Option<String>,
    watch: Option<bool>,
    verbose: Option<bool>,
    workers: Option<i64>,
    refresh_interval: Option<serde_yaml_ng::Value>,
    history_dir: Option<String>,
    lsp: Option<bool>,
    lsp_restricted: Option<bool>,
    tools: Option<String>,
    max_file_size: Option<serde_yaml_ng::Value>,
    max_files: Option<serde_yaml_ng::Value>,
    max_total_size: Option<serde_yaml_ng::Value>,
    max_memory: Option<serde_yaml_ng::Value>,
    index_timeout: Option<serde_yaml_ng::Value>,
    parse_timeout: Option<serde_yaml_ng::Value>,
}

/// One parser thread per CPU the process may use, up to a number beyond which
/// little is gained for the memory spent.
pub fn default_workers() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get().min(MAX_DEFAULT_WORKERS))
}

const MAX_DEFAULT_WORKERS: usize = 8;

impl Default for Config {
    fn default() -> Self {
        Config {
            project_path: PathBuf::from("."),
            watch: true,
            verbose: false,
            quiet: false,
            workers: default_workers(),
            refresh_interval: Some(DEFAULT_REFRESH_INTERVAL),
            history_dir: None,
            lsp: false,
            lsp_restricted: false,
            core_tools: false,
            budgets: Budgets::default(),
        }
    }
}

impl Config {
    pub fn load(file: &Path) -> Result<Config> {
        // The file may be one that a repository ships, or links to a device.
        let data = crate::util::read_regular(file, crate::util::MAX_NAMED_FILE_BYTES)
            .and_then(|data| String::from_utf8(data).map_err(std::io::Error::other))
            .context("failed to read config file")?;
        let parsed: FileConfig = if data.trim().is_empty() {
            FileConfig::default()
        } else {
            serde_yaml_ng::from_str(&data)
                .with_context(|| format!("failed to parse config file {}", file.display()))?
        };
        let unknown = unknown_keys(&data);
        if !unknown.is_empty() {
            crate::log_warn!(
                "config file {}: ignoring unknown keys: {}",
                file.display(),
                unknown.join(", ")
            );
        }
        let mut config = Config::default();
        if let Some(value) = parsed.project_path {
            config.project_path = PathBuf::from(value);
        }
        config.watch = parsed.watch.unwrap_or(config.watch);
        config.verbose = parsed.verbose.unwrap_or(config.verbose);
        config.lsp = parsed.lsp.unwrap_or(config.lsp);
        config.lsp_restricted = parsed.lsp_restricted.unwrap_or(config.lsp_restricted);
        if let Some(tools) = parsed.tools {
            config.core_tools = parse_toolset(&tools)?;
        }
        if let Some(workers) = parsed.workers {
            config.workers = workers.max(0) as usize;
        }
        if let Some(value) = parsed.refresh_interval {
            let text = match value {
                serde_yaml_ng::Value::String(s) => s,
                serde_yaml_ng::Value::Number(n) => n.to_string(),
                serde_yaml_ng::Value::Bool(false) => "off".to_string(),
                _ => bail!("invalid refresh interval: use a duration like 2s, 0, or off"),
            };
            if !text.trim().is_empty() {
                config.refresh_interval = parse_refresh_interval(&text)?;
            }
        }
        for (key, value) in [
            ("max_file_size", parsed.max_file_size),
            ("max_files", parsed.max_files),
            ("max_total_size", parsed.max_total_size),
            ("max_memory", parsed.max_memory),
            ("index_timeout", parsed.index_timeout),
            ("parse_timeout", parsed.parse_timeout),
        ] {
            let text = match value {
                None => continue,
                Some(serde_yaml_ng::Value::String(text)) => text,
                Some(serde_yaml_ng::Value::Number(number)) => number.to_string(),
                Some(serde_yaml_ng::Value::Bool(false)) => "off".to_string(),
                Some(_) => bail!("invalid {key}: use a number, or off"),
            };
            config.set_budget(key, &text)?;
        }
        config.history_dir = parsed
            .history_dir
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from);
        config.normalize()?;
        Ok(config)
    }

    /// Overlays the environment variables that are set.
    pub fn apply_env(&mut self) -> Result<()> {
        let var = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        if let Some(value) = var("PROJECT_PATH") {
            self.project_path = PathBuf::from(value);
        }
        for (name, target) in [
            ("WATCH", &mut self.watch),
            ("VERBOSE", &mut self.verbose),
            ("REPOQUIVER_LSP", &mut self.lsp),
            ("REPOQUIVER_LSP_RESTRICTED", &mut self.lsp_restricted),
        ] {
            if let Some(value) = var(name) {
                *target = parse_bool(&value)
                    .map_err(|e| anyhow!("invalid {name} {}: {e}", crate::util::quote(&value)))?;
            }
        }
        if let Some(value) = var("REPOQUIVER_TOOLS") {
            self.core_tools = parse_toolset(&value)?;
        }
        if let Some(value) = var("WORKERS") {
            let workers: i64 = value.parse().map_err(|e: std::num::ParseIntError| {
                use std::num::IntErrorKind::{NegOverflow, PosOverflow};
                let why = match e.kind() {
                    PosOverflow | NegOverflow => "value out of range",
                    _ => "invalid syntax",
                };
                let quoted = crate::util::quote(&value);
                anyhow!("invalid WORKERS {quoted}: strconv.Atoi: parsing {quoted}: {why}")
            })?;
            self.workers = workers.max(0) as usize;
        }
        if let Some(value) = var("REFRESH_INTERVAL") {
            self.refresh_interval = parse_refresh_interval(&value)?;
        }
        if let Some(value) = var("HISTORY_DIR") {
            self.history_dir = Some(PathBuf::from(value));
        }
        for (key, name) in BUDGET_KEYS {
            if let Some(value) = var(name) {
                self.set_budget(key, &value)?;
            }
        }
        self.normalize()
    }

    /// Defaults overlaid with the environment; invalid values are ignored.
    pub fn from_env() -> Config {
        let mut config = Config::default();
        if config.apply_env().is_err() {
            return Config::default();
        }
        config
    }

    /// Sets the budget named `key`, one of [`BUDGET_KEYS`]. "0" and "off"
    /// remove it.
    pub fn set_budget(&mut self, key: &str, value: &str) -> Result<()> {
        let invalid = |wanted: &str| {
            anyhow!(
                "invalid {key} {}: use {wanted}, or off",
                crate::util::quote(value)
            )
        };
        let size = || parse_size(value).ok_or_else(|| invalid("a size like 500KB, 20MB or 2GB"));
        let time = || match parse_refresh_interval(value) {
            Ok(time) => Ok(time
                .filter(|time| !time.is_zero())
                .map(|time| time.min(LONGEST_TIMEOUT))),
            Err(_) => Err(invalid("a duration like 500ms, 30s or 2m")),
        };
        let budgets = &mut self.budgets;
        match key {
            "max_file_size" => budgets.max_file_size = size()?,
            "max_total_size" => budgets.max_total_size = size()?,
            "max_memory" => budgets.max_memory = size()?,
            "max_files" => {
                budgets.max_files = match value.trim().to_lowercase().as_str() {
                    "off" => None,
                    text => Some(text.parse().map_err(|_| invalid("a number of files"))?)
                        .filter(|&files| files > 0),
                }
            }
            "index_timeout" => budgets.index_timeout = time()?,
            "parse_timeout" => budgets.parse_timeout = time()?,
            _ => bail!("unknown budget {key}"),
        }
        Ok(())
    }

    /// Clamps the worker count and makes paths absolute.
    pub fn normalize(&mut self) -> Result<()> {
        if self.workers == 0 {
            self.workers = default_workers();
        }
        self.workers = self.workers.min(64);
        if self
            .project_path
            .as_os_str()
            .to_string_lossy()
            .trim()
            .is_empty()
        {
            self.project_path = PathBuf::from(".");
        }
        self.project_path = absolute(&self.project_path).context("invalid project path")?;
        if let Some(history) = &self.history_dir {
            self.history_dir = Some(absolute(history).context("invalid history dir")?);
        }
        Ok(())
    }
}

/// An absolute, lexically normalized form of a path.
pub fn absolute(path: &Path) -> std::io::Result<PathBuf> {
    use std::path::Component;
    let full = std::path::absolute(path)?;
    let mut out = PathBuf::new();
    for component in full.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

/// Accepts "2s", "500ms", a number of seconds, "0", or "off".
pub fn parse_refresh_interval(value: &str) -> Result<Option<Duration>> {
    let value = value.trim().to_lowercase();
    match value.as_str() {
        "off" | "never" | "false" | "disabled" | "-1" => return Ok(None),
        "0" | "always" => return Ok(Some(Duration::ZERO)),
        _ => {}
    }
    let invalid = || {
        anyhow!(
            "invalid refresh interval {}: use a duration like 2s, 0, or off",
            crate::util::quote(&value)
        )
    };
    if let Ok(seconds) = value.parse::<f64>() {
        if seconds < 0.0 {
            return Ok(None);
        }
        return Duration::try_from_secs_f64(seconds)
            .map(Some)
            .map_err(|_| invalid());
    }
    let negative = value.starts_with('-');
    let mut rest = value.trim_start_matches(['-', '+']);
    let mut total = 0.0_f64;
    if rest.is_empty() {
        return Err(invalid());
    }
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .ok_or_else(invalid)?;
        let number: f64 = rest[..digits].parse().map_err(|_| invalid())?;
        rest = &rest[digits..];
        let end = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        let unit = match &rest[..end] {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return Err(invalid()),
        };
        total += number * unit;
        rest = &rest[end..];
    }
    if negative && total > 0.0 {
        return Ok(None);
    }
    Duration::try_from_secs_f64(total)
        .map(Some)
        .map_err(|_| invalid())
}

/// Bytes, or a number with KB, MB or GB (1024 each): `Some(None)` for "0" and
/// "off", `None` for anything else.
fn parse_size(value: &str) -> Option<Option<u64>> {
    let value = value.trim().to_lowercase();
    if value == "off" {
        return Some(None);
    }
    let digits = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    let unit: u64 = match value[digits..].trim() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        _ => return None,
    };
    let number: u64 = value[..digits].parse().ok()?;
    Some(Some(number.saturating_mul(unit)).filter(|&bytes| bytes > 0))
}

/// "core" or "all": which tools `tools/list` offers.
pub fn parse_toolset(value: &str) -> Result<bool> {
    match value.trim().to_lowercase().as_str() {
        "core" => Ok(true),
        "all" | "" => Ok(false),
        _ => bail!(
            "invalid tools {}: use core or all",
            crate::util::quote(value)
        ),
    }
}

pub fn parse_bool(value: &str) -> Result<bool> {
    match value.trim().to_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => bail!("expected a boolean"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_and_booleans() {
        assert_eq!(
            parse_refresh_interval("2s").unwrap(),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            parse_refresh_interval("1m30s").unwrap(),
            Some(Duration::from_secs(90))
        );
        assert_eq!(
            parse_refresh_interval("500ms").unwrap(),
            Some(Duration::from_millis(500))
        );
        assert_eq!(parse_refresh_interval("off").unwrap(), None);
        assert_eq!(parse_refresh_interval("-3s").unwrap(), None);
        assert!(parse_refresh_interval("soon").is_err());
        assert!(parse_bool("On").unwrap());
        assert!(parse_bool("maybe").is_err());
        assert!(parse_toolset("Core").unwrap());
        assert!(!parse_toolset("all").unwrap());
        assert!(parse_toolset("some").is_err());
    }

    #[test]
    fn file_then_environment() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.yaml");
        std::fs::write(
            &file,
            "workers: 100\nrefresh_interval: 5\nlsp: true\nport: 9\n",
        )
        .unwrap();
        assert_eq!(
            unknown_keys(&std::fs::read_to_string(&file).unwrap()),
            ["port"]
        );
        let config = Config::load(&file).unwrap();
        assert_eq!((config.workers, config.lsp), (64, true));
        assert_eq!(config.refresh_interval, Some(Duration::from_secs(5)));
        assert!(config.project_path.is_absolute());
        assert_eq!(config.budgets, Budgets::default());
    }

    #[test]
    fn budgets_are_off_unless_set() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.yaml");
        std::fs::write(
            &file,
            "max_file_size: 2MB\nmax_files: 100\nmax_total_size: 1gb\nmax_memory: off\n\
             index_timeout: 30s\nparse_timeout: 5\n",
        )
        .unwrap();
        let config = Config::load(&file).unwrap();
        assert_eq!(
            config.budgets,
            Budgets {
                max_file_size: Some(2 << 20),
                max_files: Some(100),
                max_total_size: Some(1 << 30),
                max_memory: None,
                index_timeout: Some(Duration::from_secs(30)),
                parse_timeout: Some(Duration::from_secs(5)),
            }
        );
        let mut config = config;
        for (key, _) in BUDGET_KEYS {
            config.set_budget(key, "0").unwrap();
        }
        assert_eq!(config.budgets, Budgets::default());
        config.set_budget("max_files", "off").unwrap();
        config.set_budget("max_file_size", "500 KB").unwrap();
        assert_eq!(config.budgets.max_file_size, Some(500 << 10));
        for (key, value) in [
            ("max_file_size", "2TBs"),
            ("max_file_size", "1.5MB"),
            ("max_files", "-1"),
            ("max_files", "many"),
            ("parse_timeout", "soon"),
        ] {
            let error = config.set_budget(key, value).unwrap_err().to_string();
            assert!(error.starts_with(&format!("invalid {key}")), "{error}");
        }
    }
}
