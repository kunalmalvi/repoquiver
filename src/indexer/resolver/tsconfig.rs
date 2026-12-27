//! Path mappings from tsconfig.json and jsconfig.json.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::util::{clean, dir, ext, join};

pub(super) struct Alias {
    pub prefix: String,
    pub targets: Vec<String>,
}

/// The mapping of one config file with its extends chain applied. Directories
/// are project-relative.
pub(super) struct TsConfig {
    /// "" when unset or the project root.
    pub base_url: String,
    /// Longest prefix first.
    pub aliases: Vec<Alias>,
}

#[derive(Default)]
struct Options {
    base_url: Option<String>,
    paths: Option<BTreeMap<String, Option<Vec<String>>>>,
    /// The directory of the file that declares `paths`.
    paths_dir: String,
}

#[derive(Deserialize, Default)]
struct RawConfig {
    extends: Option<Value>,
    #[serde(rename = "compilerOptions")]
    compiler_options: Option<CompilerOptions>,
}

#[derive(Deserialize, Default)]
struct CompilerOptions {
    #[serde(rename = "baseUrl")]
    base_url: Option<String>,
    paths: Option<BTreeMap<String, Option<Vec<String>>>>,
}

/// The config declared in the directory `at`, if it has one.
pub(super) fn load(root: &Path, at: &str) -> Option<TsConfig> {
    let options = ["tsconfig.json", "jsconfig.json"]
        .iter()
        .find_map(|name| read_options(root, &join(&[at, name]), 0))?;
    // paths are relative to baseUrl, else to the file that declares them.
    let mut base = options.paths_dir;
    let mut base_url = String::new();
    if let Some(declared) = options.base_url {
        base = declared;
        if base != "." {
            base_url.clone_from(&base);
        }
    }
    let mut aliases = Vec::new();
    for (alias, targets) in options.paths.unwrap_or_default() {
        let targets: Vec<String> = targets
            .unwrap_or_default()
            .iter()
            .map(|target| {
                let target = crate::util::to_slash(Path::new(target));
                let target = target.strip_suffix('*').unwrap_or(&target);
                let target = target.strip_prefix("./").unwrap_or(target);
                // Tolerate targets that repeat baseUrl.
                if base == "." || !target.starts_with(&format!("{base}/")) {
                    clean(&join(&[&base, target]))
                } else {
                    clean(target)
                }
            })
            .collect();
        if !targets.is_empty() {
            let prefix = alias.strip_suffix('*').unwrap_or(&alias).to_string();
            aliases.push(Alias { prefix, targets });
        }
    }
    aliases.sort_by_key(|a| std::cmp::Reverse(a.prefix.len()));
    Some(TsConfig { base_url, aliases })
}

/// Reads a config file (tolerating JSONC) and the relative files it extends.
/// Package presets in node_modules are not followed.
fn read_options(root: &Path, rel: &str, depth: usize) -> Option<Options> {
    if depth > 8 || rel == ".." || rel.starts_with("../") {
        return None;
    }
    let data = std::fs::read(root.join(rel)).ok()?;
    let json: Value = serde_json::from_str(&strip_jsonc(&data)).ok()?;
    let config = Option::<RawConfig>::deserialize(json)
        .ok()?
        .unwrap_or_default();

    let parents = match config.extends {
        Some(Value::String(parent)) => vec![parent],
        Some(Value::Array(list)) => list
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    let mut options = Options::default();
    for parent in parents.iter().filter(|p| p.starts_with('.')) {
        let target = join(&[&dir(rel), parent]);
        let inherited = read_options(root, &target, depth + 1).or_else(|| {
            (ext(&target) != ".json")
                .then(|| read_options(root, &format!("{target}.json"), depth + 1))
                .flatten()
        });
        let Some(inherited) = inherited else {
            continue;
        };
        if inherited.base_url.is_some() {
            options.base_url = inherited.base_url;
        }
        if inherited.paths.is_some() {
            options.paths = inherited.paths;
            options.paths_dir = inherited.paths_dir;
        }
    }
    let own = config.compiler_options.unwrap_or_default();
    if let Some(base) = own.base_url {
        options.base_url = Some(join(&[&dir(rel), &crate::util::to_slash(Path::new(&base))]));
    }
    if own.paths.is_some() {
        options.paths = own.paths;
        options.paths_dir = dir(rel);
    }
    Some(options)
}

/// Removes `//` and `/* */` comments and trailing commas.
fn strip_jsonc(source: &[u8]) -> String {
    let mut uncommented = Vec::with_capacity(source.len());
    let (mut in_string, mut escaped) = (false, false);
    let mut i = 0;
    while i < source.len() {
        let c = source[i];
        let next = source.get(i + 1).copied();
        if in_string {
            uncommented.push(c);
            (escaped, in_string) = (!escaped && c == b'\\', escaped || c != b'"');
        } else if c == b'/' && next == Some(b'/') {
            while i < source.len() && source[i] != b'\n' {
                i += 1;
            }
            if i < source.len() {
                uncommented.push(b'\n');
            }
        } else if c == b'/' && next == Some(b'*') {
            i += 2;
            while i + 1 < source.len() && (source[i] != b'*' || source[i + 1] != b'/') {
                i += 1;
            }
            i += 1;
        } else {
            in_string = c == b'"';
            uncommented.push(c);
        }
        i += 1;
    }

    let mut out = Vec::with_capacity(uncommented.len());
    (in_string, escaped) = (false, false);
    for (i, &c) in uncommented.iter().enumerate() {
        if in_string {
            (escaped, in_string) = (!escaped && c == b'\\', escaped || c != b'"');
        } else if c == b',' {
            let next = uncommented[i + 1..]
                .iter()
                .find(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
            if matches!(next, Some(b'}' | b']')) {
                continue;
            }
        } else {
            in_string = c == b'"';
        }
        out.push(c);
    }
    String::from_utf8_lossy(&out).into_owned()
}
