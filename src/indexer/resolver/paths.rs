//! Resolution of imports that name files or directories.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use super::cargo::Cargo;
use super::manifest::GoModule;
use super::npm::{self, Workspaces};
use super::tsconfig::{self, TsConfig};
use crate::model::FileSnapshot;
use crate::util::{base, clean, dir, ext, join};

pub(super) struct PathResolver<'a> {
    root: &'a Path,
    go_modules: Vec<GoModule>,
    /// By directory; `None` when it has no config.
    ts_configs: HashMap<String, Option<Arc<TsConfig>>>,
    /// Read on first use.
    workspaces: Option<Workspaces>,
    cargo: Cargo,
    /// Base name to paths, built on first use.
    by_name: Option<HashMap<&'a str, Vec<&'a str>>>,
    /// Directories holding top-level Python packages.
    py_roots: Vec<String>,
    /// Every dotted name, written with slashes, that some Python file answers
    /// to from some directory.
    py_names: HashSet<&'a str>,
    pub files: HashSet<&'a str>,
    /// The files of each directory, sorted.
    dirs: HashMap<String, Vec<&'a str>>,
}

impl<'a> PathResolver<'a> {
    /// `files` must be in path order.
    pub(super) fn new(
        root: &'a Path,
        files: &'a [Arc<FileSnapshot>],
        go_modules: Vec<GoModule>,
    ) -> Self {
        let mut resolver = PathResolver {
            root,
            go_modules,
            ts_configs: HashMap::new(),
            workspaces: None,
            cargo: Cargo::new(root),
            by_name: None,
            py_roots: Vec::new(),
            py_names: HashSet::new(),
            files: HashSet::with_capacity(files.len()),
            dirs: HashMap::new(),
        };
        for file in files {
            resolver.files.insert(&file.path);
            let dir = dir(&file.path);
            resolver.dirs.entry(dir).or_default().push(&file.path);
            resolver.add_py_names(&file.path);
        }
        resolver.find_py_roots();
        resolver
    }

    pub(super) fn resolve_one(
        &mut self,
        from: &str,
        language: &str,
        imported: &str,
    ) -> Vec<String> {
        let imported = imported.trim();
        if imported.is_empty() {
            return Vec::new();
        }
        match language {
            "go" => self.go_import(imported),
            "js" | "ts" => self.js_import(from, imported),
            "py" => self.py_import(from, imported),
            "rs" => self.rust_import(from, imported),
            // #include names a file. Guessing extensions or expanding
            // directories would link <string> to a local string/ directory.
            "c" | "cpp" => {
                let direct = [
                    join(&[&dir(from), imported]),
                    imported.to_string(),
                    join(&["include", imported]),
                ]
                .iter()
                .map(|candidate| self.exact(candidate))
                .find(|found| !found.is_empty());
                direct.unwrap_or_else(|| self.c_header_by_suffix(from, imported))
            }
            "java" | "kt" => self.jvm_import(from, imported),
            "proto" => {
                let found = self.candidates(imported);
                if found.is_empty() {
                    self.candidates(&join(&[&dir(from), imported]))
                } else {
                    found
                }
            }
            _ => Vec::new(),
        }
    }

    /// Suffix fallback for C/C++ `#include "sub/foo.h"` or `"foo.h"` when the
    /// header lives under an include directory (e.g. `src/include/`, `third_party/`).
    fn c_header_by_suffix(&mut self, from: &str, imported: &str) -> Vec<String> {
        let has_header_ext = matches!(
            ext(imported).to_lowercase().as_str(),
            ".h" | ".hpp" | ".hh" | ".hxx" | ".inc" | ".inl"
        );
        if !has_header_ext && !imported.contains('/') {
            return Vec::new();
        }
        let rel = clean(imported.strip_prefix('/').unwrap_or(imported));
        if rel.is_empty() || rel == "." || rel.starts_with("../") {
            return Vec::new();
        }
        let files = &self.files;
        let by_name = self.by_name.get_or_insert_with(|| {
            let mut by_name: HashMap<&str, Vec<&str>> = HashMap::new();
            for &file in files {
                by_name.entry(base(file)).or_default().push(file);
            }
            by_name
        });
        let name = base(&rel);
        let suffix = format!("/{rel}");
        let matching = by_name
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|file| *file == rel || file.ends_with(&suffix));
        super::closest(from, matching)
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    fn go_import(&self, imported: &str) -> Vec<String> {
        for module in &self.go_modules {
            let Some(sub) = imported
                .strip_prefix(&module.path)
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
            else {
                continue;
            };
            let sub = sub.strip_prefix('/').unwrap_or(sub);
            let mut target = join(&[&module.dir, sub]);
            if target.is_empty() {
                target = ".".to_string();
            }
            // Importers never see another package's _test.go files.
            let mut files = self.files_in_dir(&target, ".go");
            files.retain(|f| !f.ends_with("_test.go"));
            return files;
        }
        Vec::new()
    }

    fn js_import(&mut self, from: &str, imported: &str) -> Vec<String> {
        if imported.starts_with('.') {
            let target = join(&[&dir(from), imported]);
            let found = self.js_candidates(&target);
            if !found.is_empty() {
                return found;
            }
            let workspaces = self
                .workspaces
                .get_or_insert_with(|| npm::load(self.root, self.dirs.keys().map(String::as_str)));
            if let Some(file) = workspaces.resolve_dir(&target, &self.files) {
                return vec![file];
            }
            return Vec::new();
        }
        // tsconfig.json / jsconfig.json path aliases come first.
        let found = self.ts_alias(from, imported);
        if !found.is_empty() {
            return found;
        }
        let workspaces = self
            .workspaces
            .get_or_insert_with(|| npm::load(self.root, self.dirs.keys().map(String::as_str)));
        if let Some(file) = workspaces.resolve(from, imported, &self.files) {
            return vec![file];
        }
        // Common aliases for src/.
        if let Some(rest) = imported.strip_prefix("@/") {
            let found = self.js_candidates(&join(&["src", rest]));
            if found.is_empty() {
                return self.js_candidates(rest);
            }
            return found;
        }
        if let Some(rest) = imported.strip_prefix("~/") {
            return self.js_candidates(&join(&["src", rest]));
        }
        Vec::new()
    }

    /// The config declared in `at`, or `None`.
    fn ts_config(&mut self, at: &str) -> Option<Arc<TsConfig>> {
        let root = self.root;
        self.ts_configs
            .entry(at.to_string())
            .or_insert_with(|| tsconfig::load(root, at).map(Arc::new))
            .clone()
    }

    /// Resolves a bare import with the nearest config that can, walking up from
    /// the importing file.
    fn ts_alias(&mut self, from: &str, imported: &str) -> Vec<String> {
        let mut at = dir(from);
        loop {
            if let Some(config) = self.ts_config(&at) {
                for alias in &config.aliases {
                    let Some(rest) = alias.match_import(imported) else {
                        continue;
                    };
                    for target in &alias.targets {
                        let found = self.js_candidates(&target.apply(rest));
                        if !found.is_empty() {
                            return found;
                        }
                    }
                }
                if !config.base_url.is_empty() {
                    let found = self.js_candidates(&join(&[&config.base_url, imported]));
                    if !found.is_empty() {
                        return found;
                    }
                }
            }
            let parent = dir(&at);
            if parent == at {
                return Vec::new();
            }
            at = parent;
        }
    }

    /// Records the parents of top-level packages, such as "backend" for
    /// backend/pkg/__init__.py, which absolute imports may be relative to.
    fn find_py_roots(&mut self) {
        let roots: BTreeSet<String> = self
            .files
            .iter()
            .filter(|file| base(file) == "__init__.py" && dir(file) != ".")
            .map(|file| dir(&dir(file)))
            .filter(|parent| !self.is_package(parent))
            .collect();
        self.py_roots = roots.into_iter().collect();
    }

    fn add_py_names(&mut self, file: &'a str) {
        let Some(module) = file.strip_suffix(".py") else {
            return;
        };
        for mut name in [Some(module), module.strip_suffix("/__init__")]
            .into_iter()
            .flatten()
        {
            self.py_names.insert(name);
            while let Some((_, below)) = name.split_once('/') {
                self.py_names.insert(below);
                name = below;
            }
        }
    }

    fn is_package(&self, at: &str) -> bool {
        self.files.contains(join(&[at, "__init__.py"]).as_str())
    }

    fn py_import(&self, from: &str, imported: &str) -> Vec<String> {
        let rest = imported.trim_start_matches('.');
        let rel = rest.replace('.', "/");
        if imported.starts_with('.') {
            let mut at = dir(from);
            for _ in 1..imported.len() - rest.len() {
                at = dir(&at);
            }
            if rel.is_empty() {
                if clean(&at) == "." {
                    return self.exact("__init__.py");
                }
                return self.py_candidates(&at);
            }
            return self.py_candidates(&join(&[&at, &rel]));
        }
        let found = self.py_absolute(from, &rel);
        if !found.is_empty() {
            return found;
        }
        let found = self.py_candidates(&rel);
        if !found.is_empty() {
            return found;
        }
        self.py_candidates(&join(&["src", &rel]))
    }

    /// Finds a dotted module from the importer's subproject root, the project
    /// root, src/, or any package root.
    fn py_absolute(&self, from: &str, rel: &str) -> Vec<String> {
        // Most imports name no file of the project. Trying every base for them
        // took most of the time of an update.
        let plain = rel.split('/').all(|part| !part.is_empty());
        if plain && !self.py_names.contains(rel) {
            return Vec::new();
        }
        let mut bases = Vec::new();
        let mut at = dir(from);
        while at != "." && at != "/" {
            if !self.is_package(&at) {
                bases.push(at.clone());
                // A src/ layout inside a subproject.
                bases.push(join(&[&at, "src"]));
            }
            at = dir(&at);
        }
        bases.push(".".to_string());
        bases.push("src".to_string());
        // Single names (os, logging) are too ambiguous to search for elsewhere.
        if rel.contains('/') {
            bases.extend(self.py_roots.iter().cloned());
        }
        bases
            .iter()
            .map(|b| self.py_module(&join(&[b, rel])))
            .find(|found| !found.is_empty())
            .unwrap_or_default()
    }

    /// Matches only a module file or package, never a plain directory.
    fn py_module(&self, at: &str) -> Vec<String> {
        let found = self.exact(&format!("{at}.py"));
        if found.is_empty() {
            self.exact(&join(&[at, "__init__.py"]))
        } else {
            found
        }
    }

    /// Links "package.name" when name turns out to be a module.
    pub(super) fn py_sub_import(&self, from: &str, imported: &str) -> Vec<String> {
        let rest = imported.trim_start_matches('.');
        let rel = rest.replace('.', "/");
        let level = imported.len() - rest.len();
        if level == 0 {
            return self.py_absolute(from, &rel);
        }
        let mut at = dir(from);
        for _ in 1..level {
            at = dir(&at);
        }
        self.py_module(&join(&[&at, &rel]))
    }

    /// The packages a file imports from only to reach their submodules, as in
    /// `from . import x`, by the string that names them in its imports.
    pub(super) fn py_submodule_packages<'f>(&self, file: &'f FileSnapshot) -> HashSet<&'f str> {
        let from = file.path.as_str();
        // Whether everything imported from each package is a module.
        let mut packages: HashMap<&str, bool> = HashMap::new();
        let mut note = |package: &'f str, module: bool| {
            *packages.entry(package).or_insert(true) &= module;
        };
        // "from . import x" lists both "." and ".x".
        for imported in &file.imports {
            let name = imported.trim_start_matches('.');
            let dots = imported.len() - name.len();
            if dots > 0 && !name.is_empty() && !name.contains('.') {
                let module = !self.py_sub_import(from, imported).is_empty();
                note(&imported[..dots], module);
            }
        }
        for imported in &file.sub_imports {
            if let Some(package) = imported.strip_suffix(":*") {
                note(package, false);
            } else if let Some((package, _)) = imported.rsplit_once('.') {
                let module = !self.py_sub_import(from, imported).is_empty();
                note(package, module);
            }
        }
        packages
            .into_iter()
            .filter_map(|(package, modules)| modules.then_some(package))
            .collect()
    }

    fn py_candidates(&self, at: &str) -> Vec<String> {
        let at = clean(at.strip_prefix('/').unwrap_or(at));
        if at == "." || at.starts_with("../") {
            return Vec::new();
        }
        for file in [format!("{at}.py"), join(&[&at, "__init__.py"])] {
            if self.files.contains(file.as_str()) {
                return vec![file];
            }
        }
        self.files_in_dir(&at, ".py")
    }

    fn exact(&self, file: &str) -> Vec<String> {
        let file = clean(file.strip_prefix('/').unwrap_or(file));
        if self.files.contains(file.as_str()) {
            vec![file]
        } else {
            Vec::new()
        }
    }

    /// Finds a class under any source root (core/src/main/java/...), preferring
    /// the files closest to the importer.
    fn jvm_by_suffix(&mut self, from: &str, rel: &str) -> Vec<String> {
        if !rel.contains('/') {
            return Vec::new();
        }
        let files = &self.files;
        let by_name = self.by_name.get_or_insert_with(|| {
            let mut by_name: HashMap<&str, Vec<&str>> = HashMap::new();
            for &file in files {
                by_name.entry(base(file)).or_default().push(file);
            }
            by_name
        });
        let name = base(rel);
        let matching = [".java", ".kt"].iter().flat_map(|extension| {
            let full = format!("{rel}{extension}");
            let suffix = format!("/{full}");
            by_name
                .get(format!("{name}{extension}").as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(move |file| *file == full || file.ends_with(&suffix))
        });
        super::closest(from, matching)
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    pub(super) fn jvm_import(&mut self, from: &str, imported: &str) -> Vec<String> {
        if imported.ends_with(".*") {
            return Vec::new();
        }
        let rel = imported.replace('.', "/");
        for prefix in ["", "src/main/java", "src/main/kotlin", "src"] {
            let found = self.candidates(&join(&[prefix, &rel]));
            if !found.is_empty() {
                return found;
            }
        }
        let found = self.jvm_by_suffix(from, &rel);
        if !found.is_empty() {
            return found;
        }
        // A static or nested-class import names a member of a class.
        self.jvm_by_suffix(from, &dir(&rel))
    }

    /// The file defining the module at `at`, if any.
    fn rust_module(&self, at: &str) -> Vec<String> {
        let found = self.exact(&format!("{at}.rs"));
        if found.is_empty() {
            self.exact(&join(&[at, "mod.rs"]))
        } else {
            found
        }
    }

    /// Links every module along at/a/b, since the trailing segments of a `use`
    /// path may name items rather than modules.
    fn rust_path(&self, at: &str, imported: &str) -> Vec<String> {
        let parts: Vec<&str> = imported.split("::").collect();
        (1..=parts.len())
            .rev()
            .flat_map(|length| self.rust_module(&join(&[at, &parts[..length].join("/")])))
            .collect()
    }

    /// A `use` of a library by its crate name: the file's own, as its tests and
    /// binaries write it, or a local dependency.
    fn rust_crate_import(&mut self, from: &str, imported: &str) -> Vec<String> {
        let path = imported.strip_prefix("::").unwrap_or(imported);
        let (name, rest) = path.split_once("::").unwrap_or((path, ""));
        let name = name.strip_prefix("r#").unwrap_or(name);
        let Some(library) = self.cargo.library(from, name) else {
            return Vec::new();
        };
        let found = if rest.is_empty() {
            Vec::new()
        } else {
            self.rust_path(&dir(&library), rest)
        };
        // Otherwise the name is declared or re-exported by the crate root.
        if found.is_empty() {
            return self.exact(&library);
        }
        found
    }

    fn rust_import(&mut self, from: &str, imported: &str) -> Vec<String> {
        if let Some(name) = imported.strip_prefix("mod:") {
            let found = self.rust_module(&join(&[&rust_module_dir(from), name]));
            if found.is_empty() {
                return self.rust_module(&join(&[&dir(from), name])); // custom crate root
            }
            return found;
        }
        if let Some(rest) = imported.strip_prefix("crate::") {
            let root = self.rust_crate_dir(from);
            let found = self.rust_path(&root, rest);
            // Otherwise the name is declared or re-exported by the crate root.
            if found.is_empty() {
                return self.rust_root_file(&root);
            }
            return found;
        }
        if let Some(rest) = imported.strip_prefix("self::") {
            return self.rust_path(&rust_module_dir(from), rest);
        }
        if !imported.starts_with("super::") {
            return self.rust_crate_import(from, imported);
        }
        let mut at = rust_module_dir(from);
        let mut rest = imported;
        while let Some(next) = rest.strip_prefix("super::") {
            (at, rest) = (dir(&at), next);
        }
        let found = self.rust_path(&at, rest);
        if !found.is_empty() {
            return found;
        }
        // The name is an item of the parent module itself.
        if at == self.rust_crate_dir(from) {
            return self.rust_root_file(&at);
        }
        self.rust_module(&at)
    }

    /// The directory that `crate::` paths of a file start from: its `src`, or
    /// for a crate laid out otherwise the nearest one holding a crate root.
    fn rust_crate_dir(&self, from: &str) -> String {
        if let Some(at) = from.find("/src/") {
            return from[..at + 4].to_string();
        }
        if from.starts_with("src/") {
            return "src".to_string();
        }
        let mut at = dir(from);
        loop {
            // Each file of these directories is a crate of its own.
            let own = matches!(base(&at), "tests" | "examples" | "benches");
            if own || !self.rust_root_file(&at).is_empty() {
                return at;
            }
            if at == "." {
                return "src".to_string();
            }
            at = dir(&at);
        }
    }

    fn rust_root_file(&self, at: &str) -> Vec<String> {
        let found = self.exact(&join(&[at, "lib.rs"]));
        if found.is_empty() {
            return self.exact(&join(&[at, "main.rs"]));
        }
        found
    }

    /// Exact files, extensionless imports, index.* files, and TypeScript's ESM
    /// remapping of `./foo.js` to `./foo.ts`.
    fn js_candidates(&self, at: &str) -> Vec<String> {
        // `require("../..")` from two levels down names the root's index.
        if clean(at) == "." {
            return ["js", "ts", "jsx", "tsx", "mjs", "cjs", "mts"]
                .iter()
                .map(|extension| format!("index.{extension}"))
                .find(|file| self.files.contains(file.as_str()))
                .into_iter()
                .collect();
        }
        let found = self.candidates(at);
        if !found.is_empty() {
            return found;
        }
        let extension = ext(at);
        let remap: &[&str] = match extension.to_lowercase().as_str() {
            ".js" => &[".ts", ".tsx", ".mts", ".jsx"],
            ".mjs" => &[".mts", ".ts"],
            ".cjs" => &[".cts", ".ts"],
            ".jsx" => &[".tsx"],
            _ => return Vec::new(),
        };
        let stem = &at[..at.len() - extension.len()];
        remap
            .iter()
            .map(|to| {
                let file = format!("{stem}{to}");
                clean(file.strip_prefix('/').unwrap_or(&file))
            })
            .find(|file| self.files.contains(file.as_str()))
            .into_iter()
            .collect()
    }

    fn candidates(&self, at: &str) -> Vec<String> {
        const EXTENSIONS: [&str; 25] = [
            ".ts", ".tsx", ".js", ".jsx", ".mts", ".cts", ".mjs", ".cjs", ".vue", ".svelte", ".go",
            ".py", ".rs", ".java", ".kt", ".swift", ".c", ".h", ".cpp", ".hpp", ".cc", ".cs",
            ".rb", ".php", ".proto",
        ];
        const INDEXES: [&str; 7] = [".ts", ".tsx", ".js", ".jsx", ".mts", ".mjs", ".cjs"];
        let at = clean(at.strip_prefix('/').unwrap_or(at));
        if at == "." || at.starts_with("../") {
            return Vec::new();
        }
        if self.files.contains(at.as_str()) {
            return vec![at];
        }
        let found = EXTENSIONS
            .iter()
            .map(|extension| format!("{at}{extension}"))
            .chain(INDEXES.iter().map(|e| join(&[&at, &format!("index{e}")])))
            .find(|file| self.files.contains(file.as_str()));
        match found {
            Some(file) => vec![file],
            None => self.files_in_dir(&at, ""),
        }
    }

    fn files_in_dir(&self, at: &str, extension: &str) -> Vec<String> {
        self.dirs
            .get(&clean(at))
            .into_iter()
            .flatten()
            .filter(|file| file.ends_with(extension))
            .map(|file| (*file).to_string())
            .collect()
    }
}

/// Where the child modules of a Rust file live: beside it for mod.rs and crate
/// roots, otherwise in the directory named after it.
fn rust_module_dir(file: &str) -> String {
    let (at, name) = (dir(file), base(file));
    if matches!(name, "mod.rs" | "lib.rs" | "main.rs" | "build.rs")
        || matches!(base(&at), "bin" | "tests" | "examples" | "benches")
    {
        return at;
    }
    join(&[&at, name.strip_suffix(".rs").unwrap_or(name)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names collected up front must cover every base `py_absolute` tries.
    #[test]
    fn python_modules_are_found_below_any_base() {
        let files: Vec<Arc<FileSnapshot>> = [
            "__init__.py",
            "app/db/__init__.py",
            "app/db/models.py",
            "src/tools/run.py",
            "x.py/y.py",
        ]
        .into_iter()
        .map(|path| {
            Arc::new(FileSnapshot {
                path: path.to_string(),
                ..FileSnapshot::default()
            })
        })
        .collect();
        let resolver = PathResolver::new(Path::new("."), &files, Vec::new());
        for (from, rel, found) in [
            ("main.py", "app/db", "app/db/__init__.py"),
            ("main.py", "app/db/__init__", "app/db/__init__.py"),
            ("main.py", "app/db/models", "app/db/models.py"),
            ("main.py", "__init__", "__init__.py"),
            ("main.py", "tools/run", "src/tools/run.py"),
            ("app/main.py", "db/models", "app/db/models.py"),
            ("main.py", "x.py/y", "x.py/y.py"),
            // Not a plain dotted name, so every base is tried.
            ("main.py", "db//models", "app/db/models.py"),
            ("main.py", "models", ""),
        ] {
            assert_eq!(resolver.py_absolute(from, rel).join(" "), found, "{rel}");
        }
    }
}
