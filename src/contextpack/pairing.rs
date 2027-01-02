//! Which tests belong to which source files, judged by their names, and which
//! setup those tests share.

use std::collections::HashMap;
use std::sync::Arc;

use crate::model::FileSnapshot;
use crate::parser::is_test_path;
use crate::util;

/// Names too common to pair files that are not side by side.
const GENERIC: [&str; 12] = [
    "app", "common", "core", "helpers", "index", "init", "lib", "main", "mod", "types", "util",
    "utils",
];

/// Files that set up the tests around them.
const SETUP: [&str; 17] = [
    "conftest.py",
    "test_setup.py",
    "spec_helper.rb",
    "test_helper.rb",
    "test_helpers.go",
    "helpers_test.go",
    "setupTests.js",
    "setupTests.ts",
    "vitest.setup.js",
    "vitest.setup.ts",
    "jest.setup.js",
    "jest.setup.ts",
    "setup.js",
    "setup.ts",
    "test_helpers.rs",
    "TestHelper.java",
    "TestBase.java",
];

pub(super) struct Tests<'a> {
    /// The test files by what they are about.
    by_subject: HashMap<String, Vec<&'a str>>,
    setup: Vec<&'a str>,
}

impl<'a> Tests<'a> {
    pub(super) fn of(files: &'a [Arc<FileSnapshot>]) -> Self {
        let mut by_subject: HashMap<String, Vec<&str>> = HashMap::new();
        let mut setup = Vec::new();
        for file in files {
            let path = file.path.as_str();
            if SETUP.contains(&util::base(path)) {
                setup.push(path);
            } else if is_test_path(path) {
                by_subject.entry(subject(path)).or_default().push(path);
            }
        }
        Tests { by_subject, setup }
    }

    /// The tests named after `source`, the nearest ones first.
    pub(super) fn paired_with(&self, source: &str, limit: usize) -> Vec<&'a str> {
        let subject = subject(source);
        let Some(named) = self.by_subject.get(&subject) else {
            return Vec::new();
        };
        let home = directories(source);
        let generic = GENERIC.contains(&subject.as_str());
        let mut found: Vec<(usize, &str)> = named
            .iter()
            .filter(|test| family(test) == family(source))
            .filter_map(|&test| {
                let near = directories(test);
                let shared = home.iter().zip(&near).take_while(|(a, b)| a == b).count();
                (!generic || shared == home.len()).then_some((shared, test))
            })
            .collect();
        found.sort_by_key(|&(shared, test)| (std::cmp::Reverse(shared), test.len(), test));
        // Farther ones only when no other is as near.
        let nearest = found.first().map_or(0, |f| f.0);
        found
            .into_iter()
            .take_while(|f| f.0 == nearest)
            .take(limit)
            .map(|f| f.1)
            .collect()
    }

    /// The nearest setup file that applies to `test`.
    pub(super) fn shared_setup(&self, test: &str) -> Option<&'a str> {
        let parent = |path: &str| path.rsplit_once('/').map_or("", |p| p.0).to_string();
        let home = parent(test);
        self.setup
            .iter()
            .copied()
            .filter(|setup| *setup != test && family(setup) == family(test))
            .filter(|setup| {
                let dir = parent(setup);
                dir.is_empty() || home == dir || home.starts_with(&format!("{dir}/"))
            })
            .max_by_key(|setup| setup.len())
    }
}

/// The directories of a path, without those that only say what kind of file it
/// is, so that `src/a/x.py` and `tests/a/test_x.py` (or `src/main/java/...`
/// and `src/test/java/...`) are side by side.
fn directories(path: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    parts.retain(|part| {
        !matches!(
            *part,
            "src" | "main" | "test" | "tests" | "__tests__" | "spec"
        )
    });
    parts
}

/// What a file is about: its name without extension, test affixes, separators
/// and case.
fn subject(path: &str) -> String {
    let name = util::base(path);
    let ext = util::ext(name);
    let mut stem = name.strip_suffix(ext).unwrap_or(name);
    // Java and its kin mark tests by a capitalised affix.
    if matches!(ext, ".java" | ".kt" | ".cs" | ".swift" | ".php") {
        for affix in ["TestCase", "Tests", "Test", "Spec", "IT"] {
            stem = stem.strip_suffix(affix).unwrap_or(stem);
        }
        stem = stem.strip_prefix("Test").unwrap_or(stem);
    }
    let lower = stem.to_lowercase();
    let mut rest = lower.as_str();
    for suffix in [
        ".test", ".spec", ".test-d", "_test", "_tests", "_spec", "-test", "-spec",
    ] {
        rest = rest.strip_suffix(suffix).unwrap_or(rest);
    }
    rest = rest.strip_prefix("test_").unwrap_or(rest);
    rest.chars().filter(|c| !matches!(c, '_' | '-')).collect()
}

/// Files whose tests are written in the same language.
fn family(path: &str) -> &'static str {
    match util::ext(path) {
        ".js" | ".jsx" | ".mjs" | ".cjs" | ".ts" | ".tsx" | ".mts" | ".cts" | ".vue"
        | ".svelte" => "js",
        ".py" => "py",
        ".go" => "go",
        ".rs" => "rs",
        ".java" | ".kt" => "jvm",
        ".rb" => "rb",
        ".cs" => "cs",
        ".php" => "php",
        ".swift" => "swift",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> Vec<Arc<FileSnapshot>> {
        let file = |path: &&str| {
            Arc::new(FileSnapshot {
                path: path.to_string(),
                ..FileSnapshot::default()
            })
        };
        paths.iter().map(file).collect()
    }

    #[test]
    fn tests_are_paired_by_name_across_languages() {
        let files = files(&[
            "a/store_test.go",
            "src/test/java/com/shop/LedgerTest.java",
            "web/__tests__/typed-path.spec.ts",
            "tests/test_typed_path.py",
        ]);
        let tests = Tests::of(&files);
        let paired = |source| tests.paired_with(source, 2);
        assert_eq!(paired("a/store.go"), ["a/store_test.go"]);
        assert_eq!(
            paired("src/main/java/com/shop/Ledger.java"),
            ["src/test/java/com/shop/LedgerTest.java"]
        );
        // Separators and case aside, and only in the same language.
        assert_eq!(
            paired("web/typed_path.ts"),
            ["web/__tests__/typed-path.spec.ts"]
        );
        assert_eq!(paired("lib/typedPath.py"), ["tests/test_typed_path.py"]);
        assert!(paired("a/ledger.go").is_empty());
    }

    #[test]
    fn common_names_pair_only_side_by_side() {
        let files = files(&[
            "packages/a/tests/index.test.ts",
            "packages/b/src/tests/index.test.ts",
        ]);
        let tests = Tests::of(&files);
        assert_eq!(
            tests.paired_with("packages/b/src/index.ts", 2),
            ["packages/b/src/tests/index.test.ts"]
        );
        assert!(tests.paired_with("packages/c/src/index.ts", 2).is_empty());
    }

    #[test]
    fn the_nearest_setup_applies() {
        let files = files(&["conftest.py", "tests/unit/conftest.py"]);
        let tests = Tests::of(&files);
        assert_eq!(
            tests.shared_setup("tests/unit/test_a.py"),
            Some("tests/unit/conftest.py")
        );
        assert_eq!(tests.shared_setup("tests/test_a.py"), Some("conftest.py"));
        assert_eq!(tests.shared_setup("a_test.go"), None);
    }
}
