//! The names one file's imports bind, read from its code: comments and literals
//! are blanked there, so module paths are taken from the source itself.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::visibility::family;
use super::CodeText;
use crate::model::FileSnapshot;
use crate::util::{base, dir};

/// `import … from`, and `export … from`.
static JS_FROM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:import|export)\b([\w$\s{},*]*?)\bfrom\b[ \t]*").expect("valid pattern")
});
/// `x = require(…)`, `{ a, b } = await import(…)`, `import x = require(…)`.
static JS_REQUIRE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([\w$]+|\{[^{}]*\}|\[[^\[\]]*\])\s*=\s*(?:await\s+)?\b(require|import)\s*\(\s*")
        .expect("valid pattern")
});
static JS_DYNAMIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bimport\s*\(").expect("valid pattern"));
/// `const core = z.core` and `const { string } = z`.
static JS_ALIAS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:const|let|var)\s+([\w$]+|\{[^{}]*\})\s*=\s*([\w$]+(?:\.[\w$]+)*)\s*(?:;|\n|$)",
    )
    .expect("valid pattern")
});
static PY_FROM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*from[ \t]+([.\w]+)[ \t]+import\b[ \t]*(\([^()]*\)|[^\n]*)")
        .expect("valid pattern")
});
static PY_IMPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*import[ \t]+([^\n;#]+)").expect("valid pattern"));
static RUST_USE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*(?:pub(?:\([^)\n]*\))?[ \t]+)?use\s+([^;]*)").expect("valid pattern")
});
static JAVA_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*import\s+(?:static\s+)?([\w.]+(?:\.\*)?)\s*;").expect("valid pattern")
});

/// Modules Node provides itself, which no file of a project is meant by.
const NODE_MODULES: [&str; 32] = [
    "assert",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "crypto",
    "dgram",
    "dns",
    "events",
    "fs",
    "http",
    "http2",
    "https",
    "inspector",
    "module",
    "net",
    "os",
    "path",
    "perf_hooks",
    "process",
    "querystring",
    "readline",
    "stream",
    "string_decoder",
    "timers",
    "tls",
    "tty",
    "url",
    "util",
    "vm",
    "worker_threads",
    "zlib",
];

#[derive(Default)]
pub(super) struct Imports {
    /// Names bound by imports, and whether each is from outside the project.
    pub names: HashMap<String, bool>,
    /// Those bound by a path relative to this file, which is always resolved.
    pub relative: HashSet<String>,
    /// Everything is imported from somewhere, as by `use super::*`.
    pub star: bool,
    /// Modules are imported in ways that bind no name here.
    pub dynamic: bool,
    /// The Go package clause.
    pub package: String,
    /// Go imports: the name given, if any, and the path.
    go: Vec<(String, String)>,
}

impl Imports {
    /// Whether an import of something in the project binds `name`.
    pub(super) fn binds(&self, name: &str) -> bool {
        self.names.get(name) == Some(&false)
    }

    /// Whether `name` is only bound to something outside the project.
    pub(super) fn external(&self, name: &str) -> bool {
        self.names.get(name) == Some(&true)
    }

    fn bind(&mut self, name: &str, external: bool) {
        // Keywords of an import or export clause are not names.
        let keyword = matches!(
            name,
            "as" | "default" | "self" | "static" | "type" | "typeof"
        );
        if name.is_empty() || keyword {
            return;
        }
        match self.names.get_mut(name) {
            Some(known) => *known &= external,
            None => {
                self.names.insert(name.to_string(), external);
            }
        }
    }

    fn bind_all(&mut self, list: &str, external: bool) {
        for name in words(list) {
            self.bind(name, external);
        }
    }

    fn bind_from(&mut self, list: &str, external: bool, relative: bool) {
        self.bind_all(list, external);
        if relative {
            self.relative.extend(words(list).map(str::to_string));
        }
    }

    /// `modules` are the file and directory names of the project, and `types`
    /// whether it declares a type of a name.
    pub(super) fn parse(
        file: &FileSnapshot,
        text: &CodeText,
        modules: Option<&HashSet<Box<str>>>,
        types: &dyn Fn(&str) -> bool,
    ) -> Imports {
        let mut found = Imports::default();
        let (code, raw) = (text.code(), text.raw());
        match family(&file.language) {
            "js" => found.javascript(code, raw),
            "py" => found.python(code, modules),
            "go" => found.golang(code, raw),
            "rs" => found.rust(code),
            "java" => found.java(code, types),
            _ => {}
        }
        found
    }

    fn javascript(&mut self, code: &str, raw: &str) {
        for found in JS_FROM.captures_iter(code) {
            let end = found.get(0).map_or(0, |m| m.end());
            let clause = found.get(1).map_or("", |m| m.as_str());
            let path = quoted(raw, end);
            self.star |= clause.trim() == "*";
            self.bind_from(clause, node_module(path), path.starts_with('.'));
        }
        let mut imports = 0;
        for found in JS_REQUIRE.captures_iter(code) {
            let end = found.get(0).map_or(0, |m| m.end());
            imports += usize::from(found.get(2).is_some_and(|m| m.as_str() == "import"));
            let path = quoted(raw, end);
            let names = found.get(1).map_or("", |m| m.as_str());
            self.bind_from(names, node_module(path), path.starts_with('.'));
        }
        self.dynamic = JS_DYNAMIC.find_iter(code).count() > imports;
        // Names taken from an imported module are imports too.
        for found in JS_ALIAS.captures_iter(code) {
            // Not the start of a chain that goes on in the next line.
            let end = found.get(0).map_or(0, |m| m.end());
            if code[end..].trim_start().starts_with(['.', '(', '[', '?']) {
                continue;
            }
            let source = found.get(2).map_or("", |m| m.as_str());
            let root = source.split('.').next().unwrap_or_default();
            if let Some(&external) = self.names.get(root) {
                self.bind_all(found.get(1).map_or("", |m| m.as_str()), external);
            }
        }
    }

    fn python(&mut self, code: &str, modules: Option<&HashSet<Box<str>>>) {
        // Lines continued by a backslash are one; offsets stay as they were.
        let joined;
        let code = if code.contains("\\\n") {
            joined = code.replace("\\\n", "  ");
            &joined
        } else {
            code
        };
        let external = |module: &str| {
            !module.starts_with('.')
                && !modules.is_some_and(|modules| {
                    modules.contains(module.split('.').next().unwrap_or_default())
                })
        };
        for found in PY_FROM.captures_iter(code) {
            let module = found.get(1).map_or("", |m| m.as_str());
            let list = found.get(2).map_or("", |m| m.as_str());
            let list = list.split('#').next().unwrap_or_default();
            self.star |= list.trim() == "*";
            // Comments are blanked, so only names are left.
            let names = found.get(2).map_or(list, |m| m.as_str());
            self.bind_from(names, external(module), module.starts_with('.'));
        }
        for found in PY_IMPORT.captures_iter(code) {
            for item in found.get(1).map_or("", |m| m.as_str()).split(',') {
                let mut words = item.split_whitespace();
                let module = words.next().unwrap_or_default();
                let name = match (words.next(), words.next()) {
                    (Some("as"), Some(alias)) => alias,
                    _ => module.split('.').next().unwrap_or_default(),
                };
                self.bind(name, external(module));
            }
        }
    }

    fn golang(&mut self, code: &str, raw: &str) {
        let mut block = false;
        for (line, text) in code.split('\n').zip(raw.split('\n')) {
            let mut line = line.trim();
            if let Some(name) = line.strip_prefix("package ") {
                self.package = name.trim().to_string();
                continue;
            }
            if let Some(rest) = line.strip_prefix("import") {
                let rest = rest.trim_start();
                if rest.starts_with('(') {
                    block = true;
                    continue;
                }
                line = rest;
            } else if !block {
                // Declarations follow the imports.
                if ["func ", "type ", "var ", "const "]
                    .iter()
                    .any(|word| line.starts_with(word))
                {
                    break;
                }
                continue;
            }
            if line.starts_with(')') {
                block = false;
                continue;
            }
            // The path is blanked in the code; before it stands the alias.
            let Some(path) = text.split(['"', '`']).nth(1) else {
                continue;
            };
            let before = line.split(['"', '`']).next().unwrap_or_default();
            let alias = before.split_whitespace().next().unwrap_or_default();
            self.go.push((alias.to_string(), path.to_string()));
            let local = if alias.is_empty() {
                package_of_path(path)
            } else {
                alias
            };
            let standard = !path.split('/').next().unwrap_or_default().contains('.');
            self.bind(local, standard);
        }
    }

    /// The name a file calls the package in `at`, declared as `package`, when
    /// it imports it: "." for a dot import.
    pub(super) fn go_qualifier<'a>(
        &'a self,
        file: &FileSnapshot,
        at: &str,
        package: &'a str,
    ) -> Option<&'a str> {
        let resolved = file.resolved_imports.iter().any(|d| dir(d) == at);
        let (alias, _) = self.go.iter().find(|(_, path)| {
            let below = at != "."
                && path
                    .strip_suffix(at)
                    .is_some_and(|above| above.is_empty() || above.ends_with('/'));
            let named = package_of_path(path);
            // A module in a subdirectory, or the root's, is not spelled by its
            // directory.
            let module = path.split('/').next().unwrap_or_default().contains('.');
            below
                || (resolved || at == ".")
                    && module
                    && (named == package || at != "." && named == base(at))
        })?;
        match alias.as_str() {
            "" => Some(package),
            "_" => None,
            alias => Some(alias),
        }
    }

    fn rust(&mut self, code: &str) {
        for found in RUST_USE.captures_iter(code) {
            let path = found.get(1).map_or("", |m| m.as_str()).trim_start();
            let external = ["std::", "core::", "alloc::", "::std::", "::core::"]
                .iter()
                .any(|root| path.starts_with(root));
            self.star |= !external && path.contains('*');
            self.bind_all(path, external);
        }
    }

    fn java(&mut self, code: &str, types: &dyn Fn(&str) -> bool) {
        for found in JAVA_IMPORT.captures_iter(code) {
            let path = found.get(1).map_or("", |m| m.as_str());
            let platform = ["java.", "javax.", "jdk.", "sun."]
                .iter()
                .any(|root| path.starts_with(root));
            let class = path
                .split('.')
                .find(|part| part.starts_with(char::is_uppercase))
                .unwrap_or_default();
            let name = path.rsplit('.').next().unwrap_or_default();
            if name == "*" {
                self.star = true;
            } else {
                self.bind(name, platform || !types(class));
            }
        }
    }
}

/// The names in a list of imported ones.
fn words(list: &str) -> impl Iterator<Item = &str> {
    list.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|word| !word.is_empty())
}

/// The package a Go import path is named for: its last element, but the one
/// before a major version.
fn package_of_path(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or_default();
    let version = last
        .strip_prefix('v')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    match parts.next() {
        Some(before) if version => before,
        _ => last.split_once(".v").map_or(last, |(name, _)| name),
    }
}

/// The `package` clause of a Go file.
pub(super) fn go_package(file: &FileSnapshot) -> String {
    let text = CodeText::new(file);
    text.code()
        .split('\n')
        .find_map(|line| line.trim().strip_prefix("package "))
        .map(|name| name.trim().to_string())
        .unwrap_or_default()
}

/// The string literal starting at byte `at` of `raw`.
fn quoted(raw: &str, at: usize) -> &str {
    let rest = raw.get(at..).unwrap_or_default();
    let mut parts = rest.splitn(3, ['"', '\'', '`']);
    match (parts.next(), parts.next()) {
        (Some(""), Some(value)) => value,
        _ => "",
    }
}

/// Whether a module path names one of Node's own.
fn node_module(path: &str) -> bool {
    path.starts_with("node:") || NODE_MODULES.contains(&path.split('/').next().unwrap_or_default())
}
