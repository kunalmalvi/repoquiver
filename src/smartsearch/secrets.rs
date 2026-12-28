//! Literal credentials assigned to names that say they hold one, including
//! those too short for the token and long-value rules.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use super::re2;

/// A quoted value of six or more characters given to a name ending in a
/// credential word: `password = "…"`, `"api_key": "…"`, `pwd string = "…"`,
/// `secret: str = "…"`.
static NAMED_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    re2(concat!(
        r"(?i)(password|passwd|passphrase|pwd|secret|token",
        r"|(?:secret|api|private|access)[_-]?key)[0-9]*",
        // The closing quote of a key, or of a subscript.
        r#"['"]?\]?"#,
        // The assignment or comparison, perhaps after a type.
        r"(?:\s*:\s*[A-Za-z_&][\w.<>\[\]]*\s*=|\s+\*?string\s*=|\s*(?::=|=>|[=!]==?|=|:))",
        r"\s*[rbu@]?",
        r#"(?:'([^'\s]{6,})'|"([^"\s]{6,})"|`([^`\s]{6,})`)"#,
    ))
});

/// Words that mark a value as a stand-in.
const PLACEHOLDERS: [&str; 17] = [
    "changeme",
    "change_me",
    "change-me",
    "example",
    "placeholder",
    "dummy",
    "sample",
    "redacted",
    "replace",
    "your",
    "fake",
    "mock",
    "todo",
    "fixme",
    "xxx",
    "***",
    "...",
];

/// Names of algorithms and formats, which also carry digits and dashes.
const ALGORITHMS: [&str; 16] = [
    "base64", "sha1", "sha256", "sha384", "sha512", "md5", "hs256", "hs384", "hs512", "rs256",
    "es256", "utf-8", "oauth2", "pbkdf2", "argon2", "aes-256",
];

/// The byte ranges of the literal credentials on a line.
pub(super) fn named_secrets(line: &str) -> Vec<Range<usize>> {
    NAMED_CREDENTIAL
        .captures_iter(line)
        .filter_map(|found| {
            let value = found.get(2).or(found.get(3)).or(found.get(4))?;
            is_secret_value(&found[1], value.as_str()).then(|| value.range())
        })
        .collect()
}

/// Whether a literal looks like a real credential rather than a placeholder,
/// a reference to one kept elsewhere, or a label such as "current-password".
fn is_secret_value(credential: &str, value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if PLACEHOLDERS.iter().any(|word| lower.contains(word))
        || ALGORITHMS.contains(&lower.as_str())
        || lower.starts_with("test")
        || is_reference(value, &lower)
    {
        return false;
    }
    let credential = credential.to_ascii_lowercase();
    // "string_token1" or "client_secret_2" names a thing rather than being it.
    if credential != "password"
        && lower.contains(&credential)
        && lower
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return false;
    }
    let digit = value.chars().any(|c| c.is_ascii_digit());
    // "token" also names lexer tokens and page cursors, so ask for more.
    if credential == "token" {
        return digit && value.len() >= 8 && value.chars().any(char::is_alphabetic);
    }
    // Words alone are labels, field names, and translations.
    digit
        || value
            .trim_end_matches(['?', '.', ':', ','])
            .chars()
            .any(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | ':' | ','))
}

/// Whether a value points somewhere instead of being the secret: a variable, a
/// template, a path or address, a key, a pattern, or validation rules.
fn is_reference(value: &str, lower: &str) -> bool {
    let is_name = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    };
    let mut chars = value.chars();
    let first = chars.next().unwrap_or_default();
    let rest = chars.as_str();
    // "<password>", "{0}", "[PAD]", "%(password)s", "%PASSWORD%".
    let wrapped = matches!(first, '<' | '{' | '[') || first == '%' && value.len() > 2;
    // "$PASSWORD", "#password", ".password", "@password", ":password".
    let named = matches!(first, '$' | '#' | '.' | '@' | ':')
        && is_name(rest)
        && rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
    let template = ["${", "{{", "$(", "%s", "%v", "{}"]
        .iter()
        .any(|mark| value.contains(mark));
    let address = value.contains("://")
        || ["/", "./", "../", "~/", "env:", "vault:", "arn:"]
            .iter()
            .any(|prefix| lower.starts_with(prefix));
    let pattern = first == '^'
        || ["[a-z", "[0-9", r"\d", r"\w", ".*", ".+"]
            .iter()
            .any(|mark| lower.contains(mark));
    let rules = value.contains('|')
        && lower
            .split('|')
            .any(|rule| matches!(rule, "required" | "nullable" | "string" | "confirmed"));
    // An environment variable's name, such as "DB_PASSWORD_2".
    let variable = value.contains('_')
        && value
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    // A configuration or translation key, such as "auth.password.v2".
    let key = value.contains(['.', ':'])
        && value.split(['.', ':']).all(|part| {
            part.starts_with(|c: char| c.is_ascii_lowercase())
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        });
    wrapped || named || template || address || pattern || rules || variable || key
}

/// The line with the credentials in `spans` masked.
pub(super) fn mask(line: &str, spans: &[Range<usize>]) -> String {
    let mut out = line.to_string();
    for span in spans.iter().rev() {
        out.replace_range(span.clone(), "[REDACTED]");
    }
    out
}
