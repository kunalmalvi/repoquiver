//! Which library a Rust crate name refers to, read from the Cargo manifests
//! above each file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::util::{self, clean, dir, join};

/// Bounds nested tables and arrays, and the segments of one key.
const MAX_DEPTH: usize = 16;

pub(super) struct Cargo {
    root: PathBuf,
    /// Parsed manifests by directory; `None` where there is none.
    manifests: HashMap<String, Option<Arc<Value>>>,
    /// The nearest package at or above a directory.
    packages: HashMap<String, Option<String>>,
    /// Per package directory, the local dependencies by the name code uses.
    dependencies: HashMap<String, Arc<HashMap<String, String>>>,
}

impl Cargo {
    pub(super) fn new(root: &Path) -> Self {
        Cargo {
            root: root.to_path_buf(),
            manifests: HashMap::new(),
            packages: HashMap::new(),
            dependencies: HashMap::new(),
        }
    }

    /// The crate root of the library that the file `from` calls `name`: its own
    /// package's, or that of a dependency given by path.
    pub(super) fn library(&mut self, from: &str, name: &str) -> Option<String> {
        let package = self.package_of(&dir(from))?;
        if let Some((own, path)) = self.lib_of(&package) {
            if own == name {
                return Some(path);
            }
        }
        let target = self.dependencies_of(&package).get(name)?.clone();
        self.lib_of(&target).map(|(_, path)| path)
    }

    fn manifest(&mut self, at: &str) -> Option<Arc<Value>> {
        let root = &self.root;
        self.manifests
            .entry(at.to_string())
            .or_insert_with(|| {
                let path = root.join(at).join("Cargo.toml");
                let data = util::read_within(root, &path, util::MAX_NAMED_FILE_BYTES).ok()?;
                Some(Arc::new(parse_toml(&String::from_utf8_lossy(&data))))
            })
            .clone()
    }

    /// The nearest directory at or above `at` whose manifest has `table`.
    fn above(&mut self, at: &str, table: &str) -> Option<String> {
        let mut at = at.to_string();
        loop {
            if self.manifest(&at).is_some_and(|m| m[table].is_object()) {
                return Some(at);
            }
            if at == "." {
                return None;
            }
            at = dir(&at);
        }
    }

    fn package_of(&mut self, at: &str) -> Option<String> {
        if let Some(known) = self.packages.get(at) {
            return known.clone();
        }
        let found = self.above(at, "package");
        self.packages.insert(at.to_string(), found.clone());
        found
    }

    /// The name and crate root of the library of the package at `at`.
    fn lib_of(&mut self, at: &str) -> Option<(String, String)> {
        let manifest = self.manifest(at)?;
        let name = manifest["lib"]["name"]
            .as_str()
            .or_else(|| manifest["package"]["name"].as_str())?
            .replace('-', "_");
        let path = manifest["lib"]["path"].as_str().unwrap_or("src/lib.rs");
        Some((name, join(&[at, &path.replace('\\', "/")])))
    }

    fn dependencies_of(&mut self, package: &str) -> Arc<HashMap<String, String>> {
        if let Some(known) = self.dependencies.get(package) {
            return known.clone();
        }
        let mut found = HashMap::new();
        if let Some(manifest) = self.manifest(package) {
            let targets = manifest["target"].as_object().into_iter().flatten();
            let scopes = std::iter::once(&*manifest).chain(targets.map(|(_, scope)| scope));
            let kinds = ["dependencies", "dev-dependencies", "build-dependencies"];
            let tables: Vec<&Map<String, Value>> = scopes
                .flat_map(|scope| kinds.iter().filter_map(|k| scope[*k].as_object()))
                .collect();
            for (key, spec) in tables.into_iter().flatten() {
                if let Some((name, target)) = self.dependency(package, key, spec) {
                    found.insert(name, target);
                }
            }
        }
        let found = Arc::new(found);
        self.dependencies.insert(package.to_string(), found.clone());
        found
    }

    /// The name code uses for one dependency and its directory, when it is
    /// given by path.
    fn dependency(&mut self, package: &str, key: &str, spec: &Value) -> Option<(String, String)> {
        let mut renamed = spec["package"].is_string();
        let target = if spec["workspace"] == Value::Bool(true) {
            let workspace = self.above(package, "workspace")?;
            let manifest = self.manifest(&workspace)?;
            let lookup = spec["package"].as_str().unwrap_or(key);
            let shared = &manifest["workspace"]["dependencies"][lookup];
            renamed |= shared["package"].is_string();
            join(&[&workspace, &shared["path"].as_str()?.replace('\\', "/")])
        } else {
            join(&[package, &spec["path"].as_str()?.replace('\\', "/")])
        };
        let target = clean(&target);
        let name = match self.lib_of(&target) {
            // Without a rename, code uses the library's own name.
            Some((name, _)) if !renamed => name,
            _ => key.replace('-', "_"),
        };
        Some((name, target))
    }
}

/// The parts of TOML that manifests use, as JSON values. What cannot be read is
/// skipped.
fn parse_toml(text: &str) -> Value {
    let mut reader = Reader { text, at: 0 };
    let mut root = Map::new();
    let mut table: Vec<String> = Vec::new();
    loop {
        reader.skip_blank(true);
        let Some(first) = reader.peek() else {
            break;
        };
        if first == '[' {
            reader.bump();
            // Arrays of tables, such as [[bin]], are not needed.
            let array = reader.eat('[');
            table = reader.key();
            if array {
                table = vec![String::new()];
            } else {
                // A table counts even when it has no keys.
                let full: Vec<&String> = table.iter().collect();
                declare(&mut root, &full);
            }
        } else {
            let key = reader.key();
            if !key.is_empty() && reader.eat('=') {
                let value = reader.value(0);
                let full: Vec<&String> = table.iter().chain(&key).collect();
                insert(&mut root, &full, value);
            }
        }
        reader.skip_line();
    }
    Value::Object(root)
}

/// Creates the table at `key` unless it exists.
fn declare(map: &mut Map<String, Value>, key: &[&String]) {
    let Some((first, rest)) = key.split_first() else {
        return;
    };
    let inner = map
        .entry((*first).clone())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(inner) = inner {
        declare(inner, rest);
    }
}

fn insert(map: &mut Map<String, Value>, key: &[&String], value: Value) {
    let Some((first, rest)) = key.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.insert((*first).clone(), value);
        return;
    }
    let inner = map
        .entry((*first).clone())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(inner) = inner {
        insert(inner, rest, value);
    }
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, wanted: char) -> bool {
        self.skip_blank(false);
        let found = self.peek() == Some(wanted);
        if found {
            self.at += wanted.len_utf8();
        }
        found
    }

    /// Skips spaces and comments, and line breaks too when `lines` is set.
    fn skip_blank(&mut self, lines: bool) {
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\r' | '\u{feff}' => {
                    self.bump();
                }
                '\n' if lines => {
                    self.bump();
                }
                '#' => {
                    let rest = &self.text[self.at..];
                    self.at += rest.find('\n').unwrap_or(rest.len());
                }
                _ => break,
            }
        }
    }

    fn skip_line(&mut self) {
        let rest = &self.text[self.at..];
        self.at += rest.find('\n').map_or(rest.len(), |at| at + 1);
    }

    /// A possibly dotted and quoted key.
    fn key(&mut self) -> Vec<String> {
        let mut parts = Vec::new();
        loop {
            self.skip_blank(false);
            let part = match self.peek() {
                Some(quote @ ('"' | '\'')) => self.string(quote),
                _ => self.word(|c| c.is_alphanumeric() || c == '_' || c == '-'),
            };
            if part.is_empty() || parts.len() >= MAX_DEPTH {
                return parts;
            }
            parts.push(part);
            if !self.eat('.') {
                return parts;
            }
        }
    }

    fn word(&mut self, part: impl Fn(char) -> bool) -> String {
        let rest = &self.text[self.at..];
        let end = rest.find(|c| !part(c)).unwrap_or(rest.len());
        self.at += end;
        rest[..end].to_string()
    }

    /// A string starting at its quote; `"""` and `'''` span lines.
    fn string(&mut self, quote: char) -> String {
        let triple: String = [quote; 3].iter().collect();
        if self.text[self.at..].starts_with(&triple) {
            self.at += 3;
            let rest = &self.text[self.at..];
            let end = rest.find(&triple).unwrap_or(rest.len());
            self.at += (end + 3).min(rest.len());
            return rest[..end].to_string();
        }
        self.bump();
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c == '\n' {
                break;
            }
            self.bump();
            if c == quote {
                break;
            }
            if c == '\\' && quote == '"' {
                out.extend(self.bump());
                continue;
            }
            out.push(c);
        }
        out
    }

    fn value(&mut self, depth: usize) -> Value {
        self.skip_blank(false);
        match self.peek() {
            Some(quote @ ('"' | '\'')) => Value::String(self.string(quote)),
            Some(open @ ('[' | '{')) if depth < MAX_DEPTH => {
                self.bump();
                let close = if open == '[' { ']' } else { '}' };
                let mut list = Vec::new();
                let mut map = Map::new();
                loop {
                    self.skip_blank(true);
                    if self.eat(close) || self.peek().is_none() {
                        break;
                    }
                    let start = self.at;
                    if open == '[' {
                        list.push(self.value(depth + 1));
                    } else {
                        let key = self.key();
                        if self.eat('=') {
                            let value = self.value(depth + 1);
                            insert(&mut map, &key.iter().collect::<Vec<_>>(), value);
                        }
                    }
                    self.skip_blank(true);
                    if !self.eat(',') && self.at == start {
                        // Nothing readable; step over it.
                        self.bump();
                    }
                }
                if open == '[' {
                    Value::Array(list)
                } else {
                    Value::Object(map)
                }
            }
            _ => {
                let word = self.word(|c| !c.is_whitespace() && !",]}#".contains(c));
                match word.as_str() {
                    "true" => Value::Bool(true),
                    "false" => Value::Bool(false),
                    _ => Value::String(word),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_are_read() {
        let manifest = parse_toml(
            "# c\n[package]\nname = \"a-b\" # c\nversion.workspace = true\n\n\
             [lib]\nname='ab'\npath = \"src/x.rs\"\n\n[dependencies]\n\
             one = { path = \"../one\", features = [\"a\", \"b\"], package = \"real\" }\n\
             two = \"1.0\"\n[dependencies.three]\nworkspace = true\n\
             [target.'cfg(unix)'.dev-dependencies]\nfour.path = \"four\"\n\
             [workspace]\nmembers = [\n  \"a\", # c\n  \"b\",\n]\n[[bin]]\nname = \"z\"\n\
             [profile.release]\n",
        );
        assert_eq!(manifest["package"]["name"], "a-b");
        assert_eq!(manifest["lib"]["name"], "ab");
        assert_eq!(manifest["lib"]["path"], "src/x.rs");
        assert_eq!(manifest["dependencies"]["one"]["path"], "../one");
        assert_eq!(manifest["dependencies"]["one"]["package"], "real");
        assert_eq!(manifest["dependencies"]["three"]["workspace"], true);
        let unix = &manifest["target"]["cfg(unix)"]["dev-dependencies"];
        assert_eq!(unix["four"]["path"], "four");
        assert_eq!(manifest["workspace"]["members"][1], "b");
        assert!(manifest["profile"]["release"].is_object());
        assert!(manifest["name"].is_null());
    }

    #[test]
    fn broken_manifests_are_read_without_hanging() {
        for text in [
            "[",
            "[[",
            "a = ",
            "a = [",
            "a = {",
            "a = {{{{",
            "a = [}",
            "a = {]",
            "= 1",
            "a = \"",
            "a = '''x",
            "[a.b.",
            "a = { b }",
            "a = { = }",
        ] {
            parse_toml(text);
        }
        parse_toml(&"a = [".repeat(100_000));
        parse_toml(&format!("a = [{}", "]".repeat(100_000)));
        parse_toml(&"[x]\n".repeat(100_000));
    }
}
