//! Which paths hold tests.

use std::sync::LazyLock;

use regex::Regex;

use crate::util::{base, ext};

/// JUnit, NUnit, XCTest, and PHPUnit naming. Case-sensitive, so `Latest.java`
/// is not a test.
static JVM_TEST_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(^Test[A-Z0-9](?-u:\w)*|(?-u:[\w$])*(Test|Tests|TestCase))\.(java|kt|kts|cs|swift|php)$",
    )
    .expect("valid pattern")
});

/// Whether a project-relative path holds test code.
pub fn is_test_path(path: &str) -> bool {
    let name = base(path);
    if JVM_TEST_NAME.is_match(name) {
        return true;
    }
    let lower_path = path.to_lowercase();
    let mut directories = lower_path.split('/').rev().skip(1);
    if directories.any(|dir| matches!(dir, "test" | "tests" | "__tests__")) {
        return true;
    }
    let lower = name.to_lowercase();
    let stem = lower.strip_suffix(ext(&lower)).unwrap_or(&lower);
    lower == "conftest.py"
        // `mod tests;` in Rust, and Django's `tests.py`.
        || stem == "tests"
        || stem.ends_with("_test")
        || lower.ends_with("_spec.rb")
        || lower.starts_with("test_")
        || lower.contains(".test.")
        || lower.contains(".spec.")
}

#[cfg(test)]
mod tests {
    use super::is_test_path;

    #[test]
    fn a_file_named_tests_holds_tests() {
        for path in ["src/git/tests.rs", "shop/tests.py"] {
            assert!(is_test_path(path), "{path}");
        }
        for path in ["src/contests.rs", "src/testsupport.rs"] {
            assert!(!is_test_path(path), "{path}");
        }
    }
}
