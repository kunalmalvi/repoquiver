//! Server configuration from defaults, an optional YAML file, environment
//! variables, and command-line flags, in that order.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;

pub const DEFAULT_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// The keys a config file may set, the fields of `FileConfig`.
const FILE_KEYS: [&str; 8] = [
    "project_path",
    "watch",
    "verbose",
    "workers",
    "refresh_interval",
    "history_dir",
    "lsp",
    "tools",
];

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
    pub workers: usize,
    /// How stale the index may get before a query rescans. `None` means the
    /// project is scanned only once per process.
    pub refresh_interval: Option<Duration>,
    /// Empty means the user configuration directory.
    pub history_dir: Option<PathBuf>,
    /// Ask installed language servers about references. Off by default because
    /// they can execute code from the project.
    pub lsp: bool,
    /// Offer agents only the core tools, which costs less of their context.
    pub core_tools: bool,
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
    tools: Option<String>,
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
            workers: default_workers(),
            refresh_interval: Some(DEFAULT_REFRESH_INTERVAL),
            history_dir: None,
            lsp: false,
            core_tools: false,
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
    }
}
