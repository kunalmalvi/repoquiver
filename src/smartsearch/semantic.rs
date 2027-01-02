//! A curated lexicon of concepts, used to say what a file is about and to
//! expand a natural-language query into search terms.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lines::strip_strings_and_comment;
use super::{lower, re2};
use crate::parser::is_test_path;

/// One entry of the lexicon.
#[derive(Clone, Copy, Debug)]
pub struct CodeConcept {
    pub name: &'static str,
    pub keywords: &'static [&'static str],
    /// Regular expressions over the file path.
    pub patterns: &'static [&'static str],
    pub category: &'static str,
}

const fn concept(
    name: &'static str,
    category: &'static str,
    keywords: &'static [&'static str],
    patterns: &'static [&'static str],
) -> CodeConcept {
    CodeConcept {
        name,
        keywords,
        patterns,
        category,
    }
}

pub const CONCEPTS: &[CodeConcept] = &[
    concept(
        "database",
        "data",
        &[
            "db",
            "database",
            "sql",
            "query",
            "repository",
            "model",
            "schema",
            "migration",
            "table",
        ],
        &[
            r".*Query$",
            r".*Repository$",
            r".*Model$",
            r".*Dao$",
            r".*Migration$",
        ],
    ),
    concept(
        "api",
        "web",
        &[
            "api",
            "rest",
            "http",
            "endpoint",
            "route",
            "handler",
            "controller",
            "request",
            "response",
        ],
        &[
            r".*Handler$",
            r".*Controller$",
            r".*Route$",
            r".*Endpoint$",
            r"(^|/)api/",
        ],
    ),
    concept(
        "authentication",
        "security",
        &[
            "auth",
            "login",
            "jwt",
            "oauth",
            "session",
            "token",
            "password",
            "credential",
            "permission",
        ],
        &[
            r"Auth($|[A-Z0-9_./-]|entication|orization|enticator|orizer)",
            r".*Middleware$",
            r".*Guard$",
        ],
    ),
    // Test files are recognized by `is_test_path`.
    concept(
        "testing",
        "quality",
        &[
            "test", "tests", "testing", "mock", "spec", "expect", "describe", "should", "unittest",
        ],
        &[],
    ),
    concept(
        "config",
        "infrastructure",
        &[
            "config",
            "configuration",
            "setting",
            "settings",
            "env",
            "environment",
            "option",
            "flag",
        ],
        &[
            r"config\.[^/]*$",
            r"(^|/)\.env[^/]*$",
            r"(^|/)settings[^/]*",
        ],
    ),
    concept(
        "error_handling",
        "quality",
        &[
            "error",
            "exception",
            "catch",
            "throw",
            "raise",
            "fail",
            "failure",
        ],
        &[r".*Error$", r".*Exception$"],
    ),
    concept(
        "async",
        "performance",
        &[
            "async",
            "await",
            "promise",
            "future",
            "goroutine",
            "channel",
            "concurrent",
            "concurrency",
        ],
        &[],
    ),
    concept(
        "crud",
        "data",
        &[
            "create", "read", "update", "delete", "save", "fetch", "list", "put", "post", "patch",
        ],
        &[r".*CRUD$", r".*Resource$"],
    ),
    concept(
        "validation",
        "quality",
        &[
            "validate",
            "validator",
            "validation",
            "schema",
            "check",
            "verify",
            "assert",
        ],
        &[r".*Validator$", r".*Validation$"],
    ),
    concept(
        "logging",
        "infrastructure",
        &[
            "log", "logger", "logging", "debug", "info", "warn", "warning", "trace",
        ],
        &[],
    ),
    concept(
        "cache",
        "performance",
        &["cache", "caching", "redis", "memcached", "store"],
        &[r".*Cache$", r".*Store$"],
    ),
    concept(
        "message_queue",
        "integration",
        &[
            "queue", "message", "kafka", "rabbitmq", "pubsub", "event", "listener", "consumer",
            "producer",
        ],
        &[r".*Queue$", r".*Consumer$", r".*Producer$"],
    ),
    concept(
        "networking",
        "infrastructure",
        &[
            "socket",
            "tcp",
            "udp",
            "grpc",
            "websocket",
            "tls",
            "proxy",
            "dns",
            "dial",
            "client",
        ],
        &[r".*Client$", r".*Socket.*", r".*Grpc.*"],
    ),
    concept(
        "filesystem",
        "infrastructure",
        &[
            "filepath",
            "directory",
            "folder",
            "readfile",
            "writefile",
            "mkdir",
            "stat",
            "walk",
            "watch",
        ],
        &[r".*File.*", r".*Watcher.*"],
    ),
    concept(
        "serialization",
        "data",
        &[
            "json",
            "yaml",
            "xml",
            "protobuf",
            "marshal",
            "unmarshal",
            "encode",
            "decode",
            "serialize",
            "deserialize",
        ],
        &[r".*Codec$", r".*Serializer$", r".*Parser$"],
    ),
    concept(
        "cli",
        "interface",
        &[
            "command",
            "subcommand",
            "flag",
            "argv",
            "stdin",
            "stdout",
            "terminal",
            "cobra",
            "clap",
        ],
        &[r"^cmd/", r"(^|[/_.-])cli([/_.-]|$)"],
    ),
    concept(
        "metrics",
        "observability",
        &[
            "metric",
            "prometheus",
            "telemetry",
            "tracing",
            "span",
            "counter",
            "histogram",
            "gauge",
            "opentelemetry",
        ],
        &[r".*Metrics.*", r".*Telemetry.*"],
    ),
    concept(
        "middleware",
        "web",
        &[
            "middleware",
            "interceptor",
            "ratelimit",
            "cors",
            "throttle",
            "circuit",
            "retry",
            "backoff",
        ],
        &[r".*Middleware.*", r".*Interceptor.*"],
    ),
    concept(
        "scheduling",
        "performance",
        &[
            "cron",
            "schedule",
            "scheduler",
            "timer",
            "ticker",
            "job",
            "worker",
            "background",
        ],
        &[r".*Scheduler.*", r".*Worker.*", r".*Job.*"],
    ),
    concept(
        "crypto",
        "security",
        &[
            "encrypt",
            "decrypt",
            "cipher",
            "aes",
            "rsa",
            "hmac",
            "sha256",
            "hash",
            "signature",
            "certificate",
        ],
        &[r".*Crypto.*", r".*Cipher.*"],
    ),
    concept(
        "ui",
        "interface",
        &[
            "component",
            "render",
            "props",
            "state",
            "hook",
            "dom",
            "button",
            "modal",
            "form",
            "layout",
        ],
        &[r"\.tsx$", r"\.jsx$", r".*Component.*"],
    ),
];

/// The path patterns of [`CONCEPTS`], in the same order.
static PATH_PATTERNS: LazyLock<Vec<Vec<Regex>>> = LazyLock::new(|| {
    CONCEPTS
        .iter()
        .map(|c| c.patterns.iter().map(|pattern| re2(pattern)).collect())
        .collect()
});

/// Words that appear in paths too casually to say what a file does:
/// src/client/ is usually front-end code, not networking.
const AMBIGUOUS_PATH_WORDS: &[&str] = &[
    "check", "client", "flag", "form", "info", "list", "post", "put", "read", "state", "store",
    "table",
];

/// How many distinct keywords the code itself must use before a concept is
/// reported without support from the path. Two common words such as "hash" and
/// "signature" prove nothing.
pub(super) const MIN_CONTENT_KEYWORDS: usize = 3;

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "code", "does", "file", "files", "find",
    "for", "from", "how", "in", "is", "it", "me", "of", "on", "or", "show", "that", "the", "this",
    "to", "was", "what", "when", "where", "which", "with", "work", "works", "working",
];

static IMPORT_LINE: LazyLock<Regex> = LazyLock::new(|| {
    re2(
        r#"^\s*(import\b|from\b|use\b|using\b|#\s*include\b|require\b|([\w.]+\s+)?"[\w.-]+/[\w./-]+"\s*$|"[\w./-]+"\s*$)|\brequire\("#,
    )
});
static BLOCK_COMMENT: LazyLock<Regex> =
    LazyLock::new(|| re2(r#"(?s)/\*.*?\*/|""".*?"""|'''.*?'''"#));

/// Why a concept was detected.
pub(super) struct Evidence {
    pub(super) name: &'static str,
    pub(super) from_path: bool,
    /// Keywords found in identifiers and imports.
    pub(super) keywords: Vec<&'static str>,
    score: usize,
}

/// Concept detection and query expansion over [`CONCEPTS`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SemanticSearch;

impl SemanticSearch {
    pub fn new() -> Self {
        Self
    }

    /// The concepts a file is about, strongest first. A concept needs a match
    /// in the file path, or several distinct keywords in the code; comments and
    /// string literals are not counted.
    pub fn detect_concepts(&self, file_path: &str, content: &str) -> Vec<&'static str> {
        self.detect(file_path, content)
            .iter()
            .map(|e| e.name)
            .collect()
    }

    pub(super) fn detect(&self, file_path: &str, content: &str) -> Vec<Evidence> {
        let stem_path = file_path
            .strip_suffix(crate::util::ext(file_path))
            .unwrap_or(file_path);
        let path_words = token_set(file_path);
        let mut counts: HashMap<String, usize> = HashMap::new();
        for word in split_words(&code_only(content)) {
            *counts.entry(word).or_default() += 1;
        }

        let mut found = Vec::new();
        for (concept, patterns) in CONCEPTS.iter().zip(PATH_PATTERNS.iter()) {
            let mut item = Evidence {
                name: concept.name,
                from_path: false,
                keywords: Vec::new(),
                score: 0,
            };
            if concept.name == "testing" {
                if is_test_path(file_path) {
                    item.from_path = true;
                    item.score = 10;
                }
            } else {
                for &keyword in concept.keywords {
                    if !AMBIGUOUS_PATH_WORDS.contains(&keyword)
                        && keyword_matches(keyword, &path_words, file_path)
                    {
                        item.from_path = true;
                        item.score += 10;
                    }
                }
            }
            for &keyword in concept.keywords {
                if let Some(&count) = counts.get(&normalize_token(lower(keyword))) {
                    item.keywords.push(keyword);
                    item.score += count.min(10);
                }
            }
            if patterns
                .iter()
                .any(|pattern| pattern.is_match(file_path) || pattern.is_match(stem_path))
            {
                item.from_path = true;
                item.score += 10;
            }
            if item.from_path || item.keywords.len() >= MIN_CONTENT_KEYWORDS {
                found.push(item);
            }
        }
        found.sort_by(|a, b| b.score.cmp(&a.score).then(a.name.cmp(b.name)));
        found
    }

    /// The concepts a query asks about, best match first.
    pub fn search_by_concept(&self, query: &str) -> Vec<&'static str> {
        let query = lower(query.trim());
        if query.is_empty() {
            return Vec::new();
        }
        let query_words = meaningful_words(&query);
        let mut scores = Vec::new();
        for concept in CONCEPTS {
            let name = concept.name.replace('_', " ");
            let mut score = if query == concept.name || query == name {
                100
            } else {
                0
            };
            let mut concept_words = token_set(&name);
            for &keyword in concept.keywords {
                // A keyword scores below the name even when they are equal.
                if query == keyword {
                    score = 95;
                }
                concept_words.extend(token_set(keyword));
            }
            let matched = query_words.intersection(&concept_words).count();
            if matched > 0 {
                let mut word_score = 40 + matched * 10;
                if matched == query_words.len() {
                    word_score += 15;
                }
                score = score.max(word_score);
            }
            if score > 0 {
                scores.push((concept.name, score));
            }
        }
        scores.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        scores.into_iter().map(|(name, _)| name).collect()
    }

    /// The keywords of a concept, empty when it is unknown.
    pub fn get_keywords(&self, concept_name: &str) -> &'static [&'static str] {
        find(concept_name).map_or(&[], |c| c.keywords)
    }

    /// Expands matched concepts into concrete search terms. When no concept
    /// matches, it falls back to the meaningful words of the query.
    pub fn query_terms<S: AsRef<str>>(&self, query: &str, concepts: &[S]) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut terms = Vec::new();
        let mut add = |term: &str| {
            let term = lower(term.trim());
            if term.len() >= 2 && seen.insert(term.clone()) {
                terms.push(term);
            }
        };
        if concepts.is_empty() {
            let words: BTreeSet<String> = meaningful_words(query).into_iter().collect();
            for word in &words {
                add(word);
            }
        }
        for concept in concepts {
            for keyword in self.get_keywords(concept.as_ref()) {
                add(keyword);
            }
        }
        terms
    }

    /// The other concepts of the same category, by name.
    pub fn get_related_concepts(&self, concept_name: &str) -> Vec<&'static str> {
        let Some(concept) = find(concept_name) else {
            return Vec::new();
        };
        let mut related: Vec<&'static str> = CONCEPTS
            .iter()
            .filter(|c| c.category == concept.category && c.name != concept.name)
            .map(|c| c.name)
            .collect();
        related.sort_unstable();
        related
    }

    /// The category of a concept, "" when it is unknown.
    pub fn get_category(&self, concept_name: &str) -> &'static str {
        find(concept_name).map_or("", |c| c.category)
    }
}

fn find(name: &str) -> Option<&'static CodeConcept> {
    CONCEPTS.iter().find(|c| c.name == name)
}

/// Drops comments and string literals, keeping import lines whole.
fn code_only(content: &str) -> String {
    BLOCK_COMMENT
        .replace_all(content, " ")
        .split('\n')
        .map(|line| {
            if IMPORT_LINE.is_match(line) {
                line.to_string()
            } else {
                strip_strings_and_comment(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn keyword_matches(keyword: &str, words: &HashSet<String>, original: &str) -> bool {
    let keyword = lower(keyword.trim());
    if keyword.is_empty() {
        return false;
    }
    if !keyword.contains([' ', '-', '_']) {
        return words.contains(&normalize_token(keyword));
    }
    let padded = format!(" {} ", lower(original)).replace(['-', '_', '/', '.'], " ");
    padded.contains(&format!(" {} ", keyword.replace('-', " ")))
}

fn token_set(text: &str) -> HashSet<String> {
    split_words(text).into_iter().collect()
}

fn meaningful_words(text: &str) -> HashSet<String> {
    let all = token_set(text);
    let meaningful: HashSet<String> = all
        .iter()
        .filter(|word| word.len() > 1 && !STOP_WORDS.contains(&word.as_str()))
        .cloned()
        .collect();
    if meaningful.is_empty() {
        all
    } else {
        meaningful
    }
}

/// Folds simple plurals.
fn normalize_token(mut word: String) -> String {
    if word.len() > 4 {
        if let Some(stem) = word.strip_suffix("ies") {
            return format!("{stem}y");
        }
    }
    if word.len() > 3
        && word.ends_with('s')
        && !["ss", "us", "is"].iter().any(|e| word.ends_with(e))
    {
        word.pop();
    }
    word
}

/// Lower-cased words, splitting identifiers at case changes.
fn split_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut push = |word: &str| words.push(normalize_token(lower(word)));
    let mut start = None;
    let mut previous = ' ';
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if !is_letter_or_digit(c) {
            if let Some(from) = start.take() {
                push(&text[from..at]);
            }
        } else if let Some(from) = start {
            // "fooBar" splits before "B", "HTTPServer" before "S".
            if is_lower(previous) && is_upper(c)
                || is_upper(previous)
                    && is_upper(c)
                    && chars.peek().is_some_and(|&(_, next)| is_lower(next))
            {
                push(&text[from..at]);
                start = Some(at);
            }
        } else {
            start = Some(at);
        }
        previous = c;
    }
    if let Some(from) = start {
        push(&text[from..]);
    }
    words
}

/// Unicode general categories; the `char` predicates use wider properties.
fn in_class(class: &LazyLock<Regex>, c: char) -> bool {
    class.is_match(c.encode_utf8(&mut [0; 4]))
}

fn is_letter_or_digit(c: char) -> bool {
    static CLASS: LazyLock<Regex> = LazyLock::new(|| re2(r"[\p{L}\p{Nd}]"));
    if c.is_ascii() {
        c.is_ascii_alphanumeric()
    } else {
        in_class(&CLASS, c)
    }
}

fn is_lower(c: char) -> bool {
    static CLASS: LazyLock<Regex> = LazyLock::new(|| re2(r"\p{Ll}"));
    if c.is_ascii() {
        c.is_ascii_lowercase()
    } else {
        in_class(&CLASS, c)
    }
}

fn is_upper(c: char) -> bool {
    static CLASS: LazyLock<Regex> = LazyLock::new(|| re2(r"\p{Lu}"));
    if c.is_ascii() {
        c.is_ascii_uppercase()
    } else {
        in_class(&CLASS, c)
    }
}
