//! Project files outside the index that affect how imports resolve.

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::indexer::discover::is_skipped_dir;
use crate::util;

#[derive(Clone)]
pub(super) struct GoModule {
    pub path: String,
    /// "" for the root, or a directory such as "services/api".
    pub dir: String,
}

#[derive(Default)]
pub(super) struct Manifests {
    /// Longest module path first, so nested modules win over root modules.
    pub go_modules: Vec<GoModule>,
    /// Namespaces that MSBuild files make visible to all C# sources.
    pub csharp_usings: Vec<String>,
}

static MSBUILD_USING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<Using\s+Include\s*=\s*"([^"]+)""#).expect("valid pattern"));

/// Reads go.mod and MSBuild files up to three levels deep, without entering
/// dependency directories.
pub(super) fn scan(root: &Path) -> Manifests {
    let mut found = Manifests::default();
    let mut seen = HashSet::new();
    let read = |file: &Path| util::read_within(root, file, util::MAX_NAMED_FILE_BYTES);
    let mut add_module = |file: &Path, found: &mut Manifests| {
        let Some(dir) = file.parent().and_then(|d| d.strip_prefix(root).ok()) else {
            return;
        };
        let dir = util::to_slash(dir);
        if seen.contains(&dir) {
            return;
        }
        let Ok(data) = read(file) else {
            return;
        };
        let module = String::from_utf8_lossy(&data).split('\n').find_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next() == Some("module"))
                .then(|| fields.next())
                .flatten()
                .map(|name| name.trim_matches(['"', '`']).to_string())
        });
        if let Some(path) = module {
            seen.insert(dir.clone());
            found.go_modules.push(GoModule { path, dir });
        }
    };
    add_module(&root.join("go.mod"), &mut found);

    let walker = walkdir::WalkDir::new(root)
        .max_depth(4)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || !is_skipped_dir(&e.file_name().to_string_lossy())
        });
    for entry in walker.flatten() {
        if entry.file_type().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if name == "go.mod" {
            add_module(entry.path(), &mut found);
        } else if (name.ends_with(".csproj") || name.ends_with(".props"))
            && entry.file_type().is_file()
        {
            if let Ok(data) = read(entry.path()) {
                let text = String::from_utf8_lossy(&data);
                let usings = MSBUILD_USING.captures_iter(&text);
                found.csharp_usings.extend(usings.map(|c| c[1].to_string()));
            }
        }
    }
    found
        .go_modules
        .sort_by_key(|m| std::cmp::Reverse(m.path.len()));
    found
}
