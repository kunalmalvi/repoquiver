//! Literal credentials assigned to names that say they hold one, including
//! those too short for the token and long-value rules, and the further forms
//! that are masked wherever a line or comment is shown. All of this is pattern
//! matching: it lowers the chance of echoing a secret and does not rule it out.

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
        r"|(?:secret|api|private|access|account|signing|encryption|auth)[_-]?key)[0-9]*",
        // The closing quote of a key, or of a subscript.
        r#"['"]?\]?"#,
        // The assignment or comparison, perhaps after a type.
        r"(?:\s*:\s*[A-Za-z_&][\w.<>\[\]]*\s*=|\s+\*?string\s*=|\s*(?::=|=>|[=!]==?|=|:))",
        r"\s*[rbu@]?",
        r#"(?:'([^'\s]{6,})'|"([^"\s]{6,})"|`([^`\s]{6,})`)"#,
    ))
});

/// The password in a URL such as `postgres://user:password@host`, or in a
/// `Server=…;Password=…;` connection string.
static CONNECTION_PASSWORD: LazyLock<Regex> = LazyLock::new(|| {
    re2(concat!(
        r#"(?i)(?:\b[a-z][a-z0-9+.-]*://[^\s:/@'"`]*:([^\s@'"`/]+)@"#,
        r#"|[;'"`]\s*(?:password|pwd|accountkey|sharedaccesskey)\s*=\s*([^;'"`\s]+))"#,
    ))
});

/// A value without quotes given to such a name, as in `.env` lines, YAML and
/// comments.
static UNQUOTED_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    re2(concat!(
        r"(?i)(?:password|passwd|passphrase|pwd|secret|token",
        r"|(?:secret|api|private|access|account|signing|encryption|auth)[_-]?key)",
        r"[a-z0-9_]*\s*[=:]\s*([a-z0-9][a-z0-9!@#$%^&*_+=/~?-]{7,})(?:[\s,;]|$)",
    ))
});

/// A long quoted value given to any name ending in "key".
static KEYED_VALUE: LazyLock<Regex> =
    LazyLock::new(|| re2(r#"(?i)[a-z0-9_]*key['"]?\s*(?::=|=>|=|:)\s*['"`]([^'"`\s]{20,})['"`]"#));

/// A name that says it holds a credential, being given something.
static CREDENTIAL_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    re2(concat!(
        r"(?i)(?:password|passwd|pwd|secret|token|(?:api|access|private|signing)[_-]?key)",
        r#"\w*['"]?\s*(?::=|=>|=|:)"#,
    ))
});

/// One string literal joined to the next.
static CONCATENATION: LazyLock<Regex> =
    LazyLock::new(|| re2(r#"['"`]\s*(?:\+|\.\.|\.)\s*[rbuf]?['"`]"#));

static LITERAL: LazyLock<Regex> = LazyLock::new(|| re2(r#"['"`]([^'"`]*)['"`]"#));

/// Words in snake or camel case with digits only at their ends, such as
/// `client_secret_v2` or `Oauth2Token`: a name in code, not a secret.
static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| {
    re2(concat!(
        r"^(?:_*(?:[a-z]+[0-9]*|[A-Z]+[0-9]*)(?:_+(?:[a-z]+[0-9]*|[A-Z]+[0-9]*)?)*",
        r"|(?:[A-Z]?[a-z]+[0-9]*|[A-Z]+[0-9]*)(?:[A-Z][a-z]*[0-9]*)*)$",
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

/// A hardcoded `Bearer <token>` literal (e.g. in an Authorization header).
static BEARER_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| re2(r"\bBearer\s+([A-Za-z0-9._~+/=-]{20,})\b"));

/// Whether the token after `Bearer ` looks like a real credential rather than
/// a placeholder, template, or single repeated character.
fn is_bearer_secret(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    value.len() >= 20
        && value.chars().any(|c| c.is_ascii_alphabetic())
        && value
            .chars()
            .any(|c| c.is_ascii_digit() || "._~+/=-".contains(c))
        && !is_reference(value, &lower)
        && !ALGORITHMS.contains(&lower.as_str())
        && !PLACEHOLDERS.iter().any(|word| lower.contains(word))
}

/// The byte ranges of the literal credentials on a line, those that are
/// reported.
pub(super) fn named_secrets(line: &str) -> Vec<Range<usize>> {
    let named = NAMED_CREDENTIAL.captures_iter(line).filter_map(|found| {
        let value = found.get(2).or(found.get(3)).or(found.get(4))?;
        is_secret_value(&found[1], value.as_str()).then(|| value.range())
    });
    let connections = CONNECTION_PASSWORD.captures_iter(line).filter_map(|found| {
        let value = found.get(1).or(found.get(2))?;
        is_secret_value("password", value.as_str()).then(|| value.range())
    });
    let bearers = BEARER_TOKEN.captures_iter(line).filter_map(|found| {
        let value = found.get(1)?;
        is_bearer_secret(value.as_str()).then(|| value.range())
    });
    named.chain(connections).chain(bearers).collect()
}

/// The byte ranges to mask when a line or comment is shown: the reported
/// credentials and the forms too uncertain to report. In order, without
/// overlaps.
pub(super) fn maskable(text: &str) -> Vec<Range<usize>> {
    let mut spans: Vec<Range<usize>> = NAMED_CREDENTIAL
        .captures_iter(text)
        .filter_map(|found| {
            let value = found.get(2).or(found.get(3)).or(found.get(4))?;
            is_secret_value(&found[1], value.as_str()).then(|| value.range())
        })
        .collect();
    for found in CONNECTION_PASSWORD.captures_iter(text) {
        if let Some(value) = found.get(1).or(found.get(2)) {
            if is_secret_value("password", value.as_str())
                || !value.as_str().starts_with(['$', '{', '<', '%'])
            {
                spans.push(value.range());
            }
        }
    }
    for found in BEARER_TOKEN.captures_iter(text) {
        if let Some(value) = found.get(1).filter(|v| is_bearer_secret(v.as_str())) {
            spans.push(value.range());
        }
    }
    for pattern in [&*UNQUOTED_CREDENTIAL, &*KEYED_VALUE] {
        for found in pattern.captures_iter(text) {
            if let Some(value) = found.get(1).filter(|value| looks_random(value.as_str())) {
                spans.push(value.range());
            }
        }
    }
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        if CREDENTIAL_ASSIGNMENT.is_match(line) && CONCATENATION.is_match(line) {
            for found in LITERAL.captures_iter(line) {
                if let Some(part) = found.get(1).filter(|part| !part.is_empty()) {
                    spans.push(start + part.start()..start + part.end());
                }
            }
        }
        start += line.len();
    }
    spans.sort_by_key(|span| (span.start, span.end));
    let mut merged: Vec<Range<usize>> = Vec::new();
    for span in spans {
        match merged.last_mut() {
            Some(last) if span.start < last.end => last.end = last.end.max(span.end),
            _ => merged.push(span),
        }
    }
    merged
}

/// Whether a value that no quotes or name vouch for still reads as a secret:
/// letters mixed with digits or symbols, and not a name, path or reference.
fn looks_random(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    value.chars().any(|c| c.is_ascii_alphabetic())
        && value
            .chars()
            .any(|c| c.is_ascii_digit() || "!@#$%^&*".contains(c))
        && !IDENTIFIER.is_match(value)
        && !is_reference(value, &lower)
        && !ALGORITHMS.contains(&lower.as_str())
        && !PLACEHOLDERS.iter().any(|word| lower.contains(word))
}

/// Whether a literal looks like a real credential rather than a placeholder,
/// a reference to one kept elsewhere, or a label such as "current-password".
pub(super) fn is_secret_value(credential: &str, value: &str) -> bool {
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
