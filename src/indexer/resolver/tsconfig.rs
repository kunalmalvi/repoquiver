//! Path mappings from tsconfig.json and jsconfig.json.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::util::{self, clean, dir, ext, join};

/// How many parents deep an `extends` chain is followed.
const MAX_DEPTH: usize = 8;
/// How many files one chain may try to read. A file can name many parents, and
/// each of those as many again.
const MAX_READS: usize = 64;

pub(super) struct TargetPattern {
    pub prefix: String,
    pub suffix: String,
    pub wildcard: bool,
}

impl TargetPattern {
    /// Applies this target pattern to the captured wildcard `rest`.
    pub(super) fn apply(&self, rest: &str) -> String {
        if !self.wildcard {
            return self.prefix.clone();
        }
        clean(&format!("{}{rest}{}", self.prefix, self.suffix))
    }
}

pub(super) struct Alias {
    pub prefix: String,
    pub suffix: String,
    pub wildcard: bool,
    pub targets: Vec<TargetPattern>,
}

impl Alias {
    /// Matches `imported` against this alias pattern, returning the wildcard
    /// capture (empty for exact matches) if it fits.
    pub(super) fn match_import<'a>(&self, imported: &'a str) -> Option<&'a str> {
        if !self.wildcard {
            return (imported == self.prefix).then_some("");
        }
        let rest = imported.strip_prefix(&self.prefix)?;
        rest.strip_suffix(&self.suffix)
    }
}

/// The mapping of one config file with its extends chain applied. Directories
/// are project-relative.
pub(super) struct TsConfig {
    /// "" when unset or the project root.
    pub base_url: String,
    /// Exact matches first, then longest prefix+suffix first.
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

/// Substitutes TypeScript 5.5 `${configDir}` placeholders with the config's directory.
fn expand_config_dir(value: &str, config_dir: &str) -> String {
    if !value.contains("${configDir}") {
        return value.to_string();
    }
    let replacement = if config_dir.is_empty() {
        "."
    } else {
        config_dir
    };
    value.replace("${configDir}", replacement)
}

/// The config declared in the directory `at`, if it has one.
pub(super) fn load(root: &Path, at: &str) -> Option<TsConfig> {
    let options = ["tsconfig.json", "jsconfig.json"]
        .iter()
        .find_map(|name| read_options(root, &join(&[at, name]), &mut Chain::default()))?;
    let config_dir = if at == "." { "" } else { at };
    // paths are relative to baseUrl, else to the file that declares them.
    let mut base = options.paths_dir;
    let mut base_url = String::new();
    if let Some(declared) = options.base_url {
        base = clean(&expand_config_dir(&declared, config_dir));
        if base != "." {
            base_url.clone_from(&base);
        }
    }
    let mut aliases = Vec::new();
    for (alias, targets) in options.paths.unwrap_or_default() {
        let targets: Vec<TargetPattern> = targets
            .unwrap_or_default()
            .iter()
            .map(|target| {
                let expanded = expand_config_dir(target, config_dir);
                let target = crate::util::to_slash(Path::new(&expanded));
                let target = target.strip_prefix("./").unwrap_or(&target);
                let resolve_base = |part: &str| {
                    if base == "." || !part.starts_with(&format!("{base}/")) {
                        clean(&join(&[&base, part]))
                    } else {
                        clean(part)
                    }
                };
                match target.split_once('*') {
                    Some((pre, suf)) => {
                        let prefix = if pre.is_empty() {
                            if base == "." {
                                String::new()
                            } else {
                                format!("{base}/")
                            }
                        } else {
                            let resolved = resolve_base(pre);
                            if pre.ends_with('/') && !resolved.ends_with('/') {
                                format!("{resolved}/")
                            } else {
                                resolved
                            }
                        };
                        TargetPattern {
                            prefix,
                            suffix: suf.to_string(),
                            wildcard: true,
                        }
                    }
                    None => TargetPattern {
                        prefix: resolve_base(target),
                        suffix: String::new(),
                        wildcard: false,
                    },
                }
            })
            .collect();
        if !targets.is_empty() {
            let (prefix, suffix, wildcard) = match alias.split_once('*') {
                Some((pre, suf)) => (pre.to_string(), suf.to_string(), true),
                None => (alias, String::new(), false),
            };
            aliases.push(Alias {
                prefix,
                suffix,
                wildcard,
                targets,
            });
        }
    }
    aliases.sort_by_key(|a| {
        (
            a.wildcard,
            std::cmp::Reverse(a.prefix.len() + a.suffix.len()),
        )
    });
    Some(TsConfig { base_url, aliases })
}

/// What following one `extends` chain has used so far.
#[derive(Default)]
struct Chain {
    /// The files whose parents are being read, to stop at a cycle.
    open: Vec<String>,
    reads: usize,
}

/// Reads a config file (tolerating JSONC) and the relative files it extends.
/// Package presets in node_modules are not followed.
fn read_options(root: &Path, rel: &str, chain: &mut Chain) -> Option<Options> {
    if chain.open.len() > MAX_DEPTH
        || chain.reads >= MAX_READS
        || rel == ".."
        || rel.starts_with("../")
        || chain.open.iter().any(|open| open == rel)
    {
        return None;
    }
    chain.reads += 1;
    let data = util::read_within(root, &root.join(rel), util::MAX_NAMED_FILE_BYTES).ok()?;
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
    chain.open.push(rel.to_string());
    for parent in parents.iter().filter(|p| p.starts_with('.')) {
        let target = join(&[&dir(rel), parent]);
        let inherited = read_options(root, &target, chain).or_else(|| {
            (ext(&target) != ".json")
                .then(|| read_options(root, &format!("{target}.json"), chain))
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
    chain.open.pop();
    let here = dir(rel);
    let own = config.compiler_options.unwrap_or_default();
    if let Some(base) = own.base_url {
        let expanded = expand_config_dir(&base, &here);
        let value = crate::util::to_slash(Path::new(&expanded));
        options.base_url = Some(if base.contains("${configDir}") {
            clean(&value)
        } else {
            join(&[&here, &value])
        });
    }
    if own.paths.is_some() {
        options.paths = own.paths;
        options.paths_dir = here;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, String)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (name, content) in files {
            std::fs::write(root.path().join(name), content).unwrap();
        }
        root
    }

    fn extends(parents: &[&str], count: usize) -> String {
        let list: Vec<&str> = parents.iter().copied().cycle().take(count).collect();
        serde_json::json!({ "extends": list, "compilerOptions": { "baseUrl": "src" } }).to_string()
    }

    /// Without a limit these take 30^8 reads or more.
    #[test]
    fn files_that_extend_many_times_are_read_a_bounded_number_of_times() {
        let itself = project(&[("tsconfig.json", extends(&["./tsconfig.json"], 1000))]);
        assert_eq!(load(itself.path(), ".").unwrap().base_url, "src");

        let ring = project(&[
            ("tsconfig.json", extends(&["./a.json", "./missing"], 1000)),
            ("a.json", extends(&["./b.json", "./tsconfig.json"], 1000)),
            ("b.json", extends(&["./a.json", "./c.json"], 1000)),
            ("c.json", extends(&["./b.json", "./a.json"], 1000)),
        ]);
        assert_eq!(load(ring.path(), ".").unwrap().base_url, "src");
    }

    #[test]
    fn a_base_shared_by_two_parents_is_applied_for_both() {
        let root = project(&[
            (
                "base.json",
                r#"{"compilerOptions":{"baseUrl":"base"}}"#.to_string(),
            ),
            (
                "a.json",
                r#"{"extends":"./base","compilerOptions":{"baseUrl":"a"}}"#.to_string(),
            ),
            ("b.json", r#"{"extends":"./base"}"#.to_string()),
            (
                "tsconfig.json",
                r#"{"extends":["./a.json","./b.json"]}"#.to_string(),
            ),
        ]);
        assert_eq!(load(root.path(), ".").unwrap().base_url, "base");
    }

    #[cfg(unix)]
    #[test]
    fn links_to_devices_and_out_of_the_project_are_not_read() {
        let outside = project(&[("c.json", extends(&[], 0))]);
        for target in ["/dev/zero".into(), outside.path().join("c.json")] {
            let root = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(&target, root.path().join("tsconfig.json")).unwrap();
            assert!(load(root.path(), ".").is_none(), "{}", target.display());
        }
    }
}
