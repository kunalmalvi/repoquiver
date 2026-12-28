//! Ranked, glob, and regular-expression search over the indexed files.

mod re2;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use regex::Regex;

use super::symbols::enclosing_symbol;
use super::{in_scope, is_generated, normalize_language_filter, parallel_map, Indexer};
use rayon::prelude::*;

use crate::model::{FileSnapshot, Symbol};
use crate::parser::is_test_path;
use crate::util;

const DEFAULT_SEARCH_LIMIT: usize = 10;
const MAX_SEARCH_LIMIT: usize = 200;
const DEFAULT_LINE_MATCHES: usize = 3;
const DEFAULT_REGEX_LINE_MATCHES: usize = 5;
const MAX_SNIPPET_CHARS: usize = 200;
/// Results scoring below this fraction of the best one are dropped.
const MIN_RELATIVE_SCORE: f64 = 0.12;
const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;

/// An extra search term, such as a concept keyword, with its importance (query
/// words weigh 1).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeightedTerm {
    pub text: String,
    pub weight: f64,
}

/// What to search for and where.
#[derive(Clone, Debug, Default)]
pub struct SearchOptions {
    pub query: String,
    /// A project-relative directory or file that results are limited to.
    pub scope: String,
    /// Restricts results to one language, such as "go", "ts", or "python".
    pub language: String,
    /// Drops files whose path matches one of these comma-separated globs or
    /// substrings.
    pub exclude: String,
    /// Treats the query as a regular expression (Go's RE2 syntax) instead of
    /// ranked terms.
    pub regex: bool,
    /// 0 means 10; at most 200.
    pub limit: usize,
    /// Terms that broaden recall without dominating the ranking.
    pub extra_terms: Vec<WeightedTerm>,
    /// Matching lines per file; 0 means 3 (5 for [`Indexer::regex_search`]).
    pub max_lines: usize,
}

/// One matching line in a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineMatch {
    pub line: usize,
    pub text: String,
    /// The enclosing symbol, for regular-expression matches.
    pub symbol: String,
}

/// One ranked file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchResult {
    pub file_path: String,
    pub language: String,
    pub score: f64,
    /// The line of the single best hit; 0 for path-only matches.
    pub line: usize,
    /// What matched there: a symbol ("function Add"), the line's text, or why
    /// the file was listed.
    pub best_match: String,
    /// The best matching symbol definition, or empty.
    pub symbol: String,
    /// Matching lines, those quoting the query first.
    pub lines: Vec<LineMatch>,
    /// The query terms found in the file.
    pub terms: Vec<String>,
}

/// What ranking needs of every indexed file, rebuilt when the index changes.
pub(super) struct SearchCache {
    files: Vec<PreparedFile>,
}

struct PreparedFile {
    file: Arc<FileSnapshot>,
    lower_path: String,
    lowered: String,
    /// In the order of `file.symbols`.
    symbols: Vec<PreparedSymbol>,
    squashed_name: String,
    is_test: bool,
    is_generated: bool,
}

struct PreparedSymbol {
    lower: String,
    /// The identifier parts of the name, as written and stemmed.
    parts: HashSet<String>,
    squashed: String,
}

impl PreparedFile {
    fn new(file: &Arc<FileSnapshot>) -> PreparedFile {
        let symbols = file.symbols.iter().map(|symbol| {
            let mut parts = HashSet::new();
            for part in identifier_parts(&symbol.name) {
                parts.insert(stem(&part));
                parts.insert(part);
            }
            PreparedSymbol {
                lower: symbol.name.to_lowercase(),
                parts,
                squashed: squash(&symbol.name),
            }
        });
        PreparedFile {
            file: file.clone(),
            lower_path: file.path.to_lowercase(),
            lowered: file.content.to_lowercase(),
            symbols: symbols.collect(),
            squashed_name: squash(util::base(&file.path)),
            is_test: is_test_path(&file.path),
            is_generated: is_generated(&file.content),
        }
    }
}

struct Term {
    text: String,
    weight: f64,
    /// Part of the query itself; coverage is measured over these.
    primary: bool,
}

/// How one term matched one file.
#[derive(Default)]
struct TermHit {
    path_score: f64,
    symbol_score: f64,
    /// Whether the best matching symbol has a name.
    named_symbol: bool,
    content_count: usize,
}

impl TermHit {
    fn any(&self) -> bool {
        self.path_score > 0.0 || self.symbol_score > 0.0 || self.content_count > 0
    }
}

impl Indexer {
    /// Ranks indexed files against a query. Each term is scored in the file
    /// path, symbol names, and content, rare terms weigh more (BM25-style IDF),
    /// files containing more of the query are favored, and adjacent query words
    /// that appear together earn a bonus. A query that looks like a glob lists
    /// the matching files. An invalid regular expression finds nothing; use
    /// [`Indexer::regex_search`] to learn why.
    pub fn search(&self, options: &SearchOptions) -> Vec<SearchResult> {
        let limit = bounded_limit(options.limit);
        let max_lines = match options.max_lines {
            0 => DEFAULT_LINE_MATCHES,
            lines => lines,
        };
        let Some(scope) = self.resolve_scope(&options.scope) else {
            return Vec::new();
        };
        let cache = self.search_data();
        let files = candidates(&cache, &scope, options);
        let query = options.query.trim();
        if options.regex {
            return regex_matches(&files, query, limit, max_lines).unwrap_or_default();
        }
        if is_glob(query) {
            // Code such as map[string] or items[0] looks like a glob but matches
            // no file; it is then searched for as text.
            let found = glob_search(&files, query, limit);
            if !found.is_empty() {
                return found;
            }
        }
        ranked(&files, query, &options.extra_terms, limit, max_lines)
    }

    /// Runs a regular expression over the indexed files, ranked by the number
    /// of matching lines. Fails for a pattern Go's RE2 syntax rejects, with the
    /// same message, or a scope outside the project.
    pub fn regex_search(&self, options: &SearchOptions) -> Result<Vec<SearchResult>> {
        let limit = bounded_limit(options.limit);
        let max_lines = match options.max_lines {
            0 => DEFAULT_REGEX_LINE_MATCHES,
            lines => lines,
        };
        let mut scope = String::new();
        if !options.scope.trim().is_empty() {
            let rel = self.resolve_path(&options.scope)?;
            if rel != "." {
                scope = rel;
            }
        }
        let cache = self.search_data();
        let files = candidates(&cache, &scope, options);
        regex_matches(&files, options.query.trim(), limit, max_lines)
    }

    fn search_data(&self) -> Arc<SearchCache> {
        let snapshot = self.snapshot();
        self.search_cache
            .get_or_build(snapshot.generation, || SearchCache {
                files: parallel_map(&snapshot.files, PreparedFile::new),
            })
    }
}

fn bounded_limit(limit: usize) -> usize {
    match limit {
        0 => DEFAULT_SEARCH_LIMIT,
        limit => limit.min(MAX_SEARCH_LIMIT),
    }
}

/// The files the scope and filters leave.
fn candidates<'a>(
    cache: &'a SearchCache,
    scope: &str,
    options: &SearchOptions,
) -> Vec<&'a PreparedFile> {
    let language = normalize_language_filter(&options.language);
    let exclude = options.exclude.trim().to_lowercase();
    cache
        .files
        .iter()
        .filter(|f| in_scope(&f.file.path, scope))
        .filter(|f| language.is_empty() || f.file.language == language)
        .filter(|f| exclude.is_empty() || !path_excluded(&f.lower_path, &exclude))
        .collect()
}

fn ranked<'a>(
    files: &[&'a PreparedFile],
    query: &str,
    extra_terms: &[WeightedTerm],
    limit: usize,
    max_lines: usize,
) -> Vec<SearchResult> {
    let (terms, tokens) = build_terms(query, extra_terms);
    if terms.is_empty() {
        return Vec::new();
    }
    let hits: Vec<Vec<TermHit>> = parallel_map(files, |file| {
        terms.iter().map(|t| score_term(file, &t.text)).collect()
    });

    let count = files.len() as f64;
    let total_length: usize = files.iter().map(|f| f.lowered.len()).sum();
    let average_length = if files.is_empty() {
        1.0
    } else {
        (total_length as f64 / count).max(1.0)
    };
    let idf: Vec<f64> = (0..terms.len())
        .map(|term| {
            let containing = hits.iter().filter(|file| file[term].any()).count() as f64;
            (1.0 + (count - containing + 0.5) / (containing + 0.5)).ln()
        })
        .collect();
    let mut total_weight: f64 = terms.iter().filter(|t| t.primary).map(|t| t.weight).sum();
    if total_weight == 0.0 {
        total_weight = terms.iter().map(|t| t.weight).sum();
    }
    let pairs = adjacent_pairs(&tokens);
    let phrase = tokens.join(" ");
    let lower_query = query.to_lowercase();
    let wants_tests = lower_query.contains("test");
    let wants_generated = lower_query.contains("generated");

    let rank = |prepared: &'a PreparedFile,
                file_hits: &[TermHit]|
     -> Option<(SearchResult, &'a PreparedFile)> {
        let file = &prepared.file;
        let mut score = 0.0;
        let mut matched_weight = 0.0;
        let mut matched = Vec::new();
        let mut best_symbol_score = 0.0;
        let mut named_symbol = false;
        for ((term, hit), idf) in terms.iter().zip(file_hits).zip(&idf) {
            if !hit.any() {
                continue;
            }
            let mut content = 0.0;
            if hit.content_count > 0 {
                // BM25 term frequency: repeated mentions saturate, and long
                // files need more mentions to score the same as short ones.
                let frequency = hit.content_count as f64;
                let length_ratio = prepared.lowered.len() as f64 / average_length;
                content = frequency * (BM25_K1 + 1.0)
                    / (frequency + BM25_K1 * (1.0 - BM25_B + BM25_B * length_ratio));
            }
            score += idf * term.weight * (hit.path_score + hit.symbol_score + content);
            if term.primary || total_weight == 0.0 {
                matched_weight += term.weight;
            }
            matched.push(term.text.clone());
            if hit.symbol_score > best_symbol_score {
                best_symbol_score = hit.symbol_score;
                named_symbol = hit.named_symbol;
            }
        }
        if score == 0.0 {
            return None;
        }
        let coverage = if total_weight > 0.0 {
            (matched_weight / total_weight).min(1.0)
        } else {
            1.0
        };
        // Linear, so that a strong path or symbol hit on some terms is not
        // buried by a file that merely mentions every term once.
        score *= 0.4 + 0.6 * coverage;
        score += phrase_bonus(prepared, &phrase, &pairs);
        if !wants_tests && prepared.is_test {
            score *= 0.8;
        }
        if !wants_generated && prepared.is_generated {
            score *= 0.15;
        }
        let mut result = SearchResult {
            file_path: file.path.clone(),
            language: file.language.clone(),
            score,
            terms: matched,
            ..SearchResult::default()
        };
        if named_symbol {
            if let Some(symbol) = best_symbol(prepared, &terms) {
                result.symbol = symbol.name.clone();
                result.line = symbol.location.line;
                result.best_match = format!("{} {}", symbol.kind, symbol.name);
            }
        }
        Some((result, prepared))
    };
    let mut results: Vec<(SearchResult, &PreparedFile)> = files
        .par_iter()
        .zip(&hits)
        .filter_map(|(&prepared, file_hits)| rank(prepared, file_hits))
        .collect();

    results.sort_by(|(a, _), (b, _)| by_score_then_path(a, b));
    results.truncate(limit);
    // Drop the long tail of incidental matches; they bury the useful hits.
    if let Some(best) = results.first().map(|(best, _)| best.score) {
        let cutoff = best * MIN_RELATIVE_SCORE;
        let mut first = true;
        results.retain(|(result, _)| std::mem::take(&mut first) || result.score >= cutoff);
    }

    let exact = exact_query(query);
    results
        .into_iter()
        .map(|(mut result, prepared)| {
            let (lines, best) = best_lines(&prepared.file, &terms, &exact, max_lines);
            result.lines = lines;
            if result.best_match.is_empty() {
                match best {
                    Some(best) => {
                        result.line = best.line;
                        result.best_match = best.text;
                    }
                    None => result.best_match = "file path match".to_string(),
                }
            }
            result
        })
        .collect()
}

fn by_score_then_path(a: &SearchResult, b: &SearchResult) -> std::cmp::Ordering {
    b.score
        .total_cmp(&a.score)
        .then_with(|| a.file_path.cmp(&b.file_path))
}

fn regex_matches(
    files: &[&PreparedFile],
    pattern: &str,
    limit: usize,
    max_lines: usize,
) -> Result<Vec<SearchResult>> {
    if pattern.is_empty() {
        return Ok(Vec::new());
    }
    let regex = re2::compile(pattern)?;
    let found = parallel_map(files, |f| regex_file(&regex, &f.file, max_lines));
    let mut results: Vec<SearchResult> = found.into_iter().flatten().collect();
    results.sort_by(by_score_then_path);
    results.truncate(limit);
    Ok(results)
}

/// The matches in one file. As always, a file is only looked at line by line
/// if the pattern also matches its content as a whole, so `^` and `$` without
/// the `m` flag anchor to the file.
fn regex_file(regex: &Regex, file: &FileSnapshot, max_lines: usize) -> Option<SearchResult> {
    if !regex.is_match(&file.content) {
        return None;
    }
    let mut lines = Vec::new();
    let mut hits = 0;
    for (index, line) in file.content.split('\n').enumerate() {
        if !regex.is_match(line) {
            continue;
        }
        hits += 1;
        if lines.len() < max_lines {
            lines.push(LineMatch {
                line: index + 1,
                text: snippet(line),
                symbol: enclosing_symbol(file, index + 1)
                    .map(Symbol::qualified_name)
                    .unwrap_or_default(),
            });
        }
    }
    let first = lines.first()?.clone();
    let mut score = f64::from(hits);
    if is_test_path(&file.path) {
        score *= 0.85;
    }
    Some(SearchResult {
        file_path: file.path.clone(),
        language: file.language.clone(),
        score,
        line: first.line,
        best_match: first.text,
        symbol: first.symbol,
        lines,
        terms: Vec::new(),
    })
}

/// Whether a lower-cased path matches one of the comma-separated globs or
/// substrings of `exclude`.
fn path_excluded(lower_path: &str, exclude: &str) -> bool {
    exclude
        .split(',')
        .map(str::trim)
        .filter(|pattern| !pattern.is_empty())
        .any(|pattern| {
            if pattern.contains(['*', '?', '[']) {
                glob_matches(pattern, lower_path)
            } else {
                lower_path.contains(pattern)
            }
        })
}

fn glob_search(files: &[&PreparedFile], pattern: &str, limit: usize) -> Vec<SearchResult> {
    let pattern = pattern.to_lowercase();
    files
        .iter()
        .filter(|f| glob_matches(&pattern, &f.lower_path))
        .take(limit)
        .map(|f| SearchResult {
            file_path: f.file.path.clone(),
            language: f.file.language.clone(),
            score: 1.0,
            best_match: "file pattern match".to_string(),
            ..SearchResult::default()
        })
        .collect()
}

/// Whether a glob matches the file name or the whole path.
fn glob_matches(pattern: &str, path: &str) -> bool {
    path_match(pattern, util::base(path))
        || path_match(pattern, path)
        || (pattern.contains("**") && match_double_star(pattern, path))
}

/// Supports "dir/**/name" patterns by matching the prefix, then the rest of the
/// pattern against every suffix of the remaining path.
fn match_double_star(pattern: &str, path: &str) -> bool {
    let Some((prefix, rest)) = pattern.split_once("**") else {
        return false;
    };
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    let Some(mut remainder) = path.strip_prefix(prefix) else {
        return false;
    };
    loop {
        if path_match(rest, remainder) {
            return true;
        }
        match remainder.split_once('/') {
            Some((_, below)) => remainder = below,
            None => return false,
        }
    }
}

/// Go's `path.Match`: `*` and `?` do not cross a slash, `[...]` is a character
/// class, and a malformed pattern matches nothing.
fn path_match(pattern: &str, name: &str) -> bool {
    let mut pattern = pattern.as_bytes();
    let mut name = name.as_bytes();
    'pattern: while !pattern.is_empty() {
        let stars = pattern.iter().take_while(|&&c| c == b'*').count();
        pattern = &pattern[stars..];
        let mut in_class = false;
        let mut end = 0;
        while end < pattern.len() {
            match pattern[end] {
                b'\\' if end + 1 < pattern.len() => end += 1,
                b'[' => in_class = true,
                b']' => in_class = false,
                b'*' if !in_class => break,
                _ => {}
            }
            end += 1;
        }
        let (chunk, rest) = pattern.split_at(end);
        pattern = rest;
        if stars > 0 && chunk.is_empty() {
            return !name.contains(&b'/');
        }
        match match_chunk(chunk, name) {
            Err(()) => return false,
            Ok(Some(rest)) if rest.is_empty() || !pattern.is_empty() => {
                name = rest;
                continue;
            }
            Ok(_) => {}
        }
        if stars > 0 {
            // Skip any number of characters, but no slash.
            for skip in 0..name.len() {
                if name[skip] == b'/' {
                    break;
                }
                match match_chunk(chunk, &name[skip + 1..]) {
                    Err(()) => return false,
                    Ok(Some(rest)) if !pattern.is_empty() || rest.is_empty() => {
                        name = rest;
                        continue 'pattern;
                    }
                    Ok(_) => {}
                }
            }
        }
        return false;
    }
    name.is_empty()
}

/// Matches a star-free piece of a pattern at the start of `text`, returning
/// what follows, or an error for a malformed piece.
fn match_chunk<'a>(mut chunk: &[u8], mut text: &'a [u8]) -> Result<Option<&'a [u8]>, ()> {
    // After a failure the rest of the chunk is still checked for errors.
    let mut failed = false;
    while let Some(&first) = chunk.first() {
        failed |= text.is_empty();
        match first {
            b'[' => {
                let mut found = None;
                if !failed {
                    let (c, rest) = next_char(text);
                    found = Some(c);
                    text = rest;
                }
                chunk = &chunk[1..];
                let negated = chunk.first() == Some(&b'^');
                if negated {
                    chunk = &chunk[1..];
                }
                let mut matched = false;
                let mut ranges = 0;
                loop {
                    if chunk.first() == Some(&b']') && ranges > 0 {
                        chunk = &chunk[1..];
                        break;
                    }
                    let low = class_char(&mut chunk)?;
                    let mut high = low;
                    if chunk.first() == Some(&b'-') {
                        chunk = &chunk[1..];
                        high = class_char(&mut chunk)?;
                    }
                    matched |= found.is_some_and(|c| low <= c && c <= high);
                    ranges += 1;
                }
                failed |= matched == negated;
            }
            b'?' => {
                if !failed {
                    failed = text[0] == b'/';
                    text = next_char(text).1;
                }
                chunk = &chunk[1..];
            }
            _ => {
                if first == b'\\' {
                    chunk = &chunk[1..];
                }
                let Some(&literal) = chunk.first() else {
                    return Err(());
                };
                if !failed {
                    failed = literal != text[0];
                    text = &text[1..];
                }
                chunk = &chunk[1..];
            }
        }
    }
    Ok((!failed).then_some(text))
}

/// One possibly escaped character of a class; more of the class must follow.
fn class_char(chunk: &mut &[u8]) -> Result<char, ()> {
    if matches!(chunk.first(), None | Some(b'-' | b']')) {
        return Err(());
    }
    if chunk[0] == b'\\' {
        *chunk = &chunk[1..];
        if chunk.is_empty() {
            return Err(());
        }
    }
    let (c, rest) = next_char(chunk);
    *chunk = rest;
    if rest.is_empty() {
        return Err(());
    }
    Ok(c)
}

/// The first character of a non-empty string's bytes. Both arguments of
/// [`path_match`] are strings, but an escape may split a character.
fn next_char(bytes: &[u8]) -> (char, &[u8]) {
    let length = match bytes[0] {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    };
    let decoded = bytes
        .get(..length)
        .and_then(|head| std::str::from_utf8(head).ok())
        .and_then(|head| head.chars().next());
    match decoded {
        Some(c) => (c, &bytes[length..]),
        None => (char::REPLACEMENT_CHARACTER, &bytes[1..]),
    }
}

fn is_glob(query: &str) -> bool {
    !query.is_empty() && query.contains(['*', '?', '[']) && !query.contains([' ', '\t'])
}

/// Turns a query into weighted terms and its meaningful words. Identifiers such
/// as handleSearch or index_project also contribute their parts at lower
/// weight, and plain English words are lightly stemmed.
fn build_terms(query: &str, extra_terms: &[WeightedTerm]) -> (Vec<Term>, Vec<String>) {
    let mut terms: Vec<Term> = Vec::new();
    let mut add = |text: &str, weight: f64, primary: bool| {
        let text = text.trim().to_lowercase();
        if text.len() < 2 {
            return;
        }
        match terms.iter_mut().find(|t| t.text == text) {
            Some(term) => {
                term.weight = term.weight.max(weight);
                term.primary |= primary;
            }
            None => terms.push(Term {
                text,
                weight: weight.max(0.0),
                primary,
            }),
        }
    };

    let words = split_query(query);
    let mut meaningful: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| !is_stop_word(&w.to_lowercase()))
        .collect();
    if meaningful.is_empty() {
        meaningful = words;
    }
    let mut tokens = Vec::with_capacity(meaningful.len());
    for word in meaningful {
        let mut lower = word.to_lowercase();
        if word.bytes().all(|b| b.is_ascii_lowercase()) {
            lower = stem(&lower);
        }
        add(&lower, 1.0, true);
        tokens.push(lower);
        let parts = identifier_parts(word);
        if parts.len() > 1 {
            for part in &parts {
                if part.len() >= 3 && !is_stop_word(part) {
                    add(part, 0.5, false);
                }
            }
        }
    }
    for term in extra_terms {
        let weight = if term.weight <= 0.0 { 0.3 } else { term.weight };
        add(&term.text, weight, false);
    }
    (terms, tokens)
}

/// Keeps ".", "-", and "/" inside words (file.go, kebab-case, a/b) but drops
/// them at the ends, so "limiter." still finds "limiter".
fn split_query(query: &str) -> Vec<&str> {
    query
        .split(|c| !is_letter_or_digit(c) && !matches!(c, '_' | '.' | '-' | '/'))
        .map(|word| word.trim_matches(['.', '-', '/']))
        .filter(|word| !word.is_empty())
        .collect()
}

/// Splits camelCase, PascalCase, snake_case, and kebab-case into lower-case
/// parts.
pub(super) fn identifier_parts(token: &str) -> Vec<String> {
    let chars: Vec<char> = token.chars().collect();
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut flush = |current: &mut String| {
        if !current.is_empty() {
            parts.push(current.to_lowercase());
            current.clear();
        }
    };
    for (index, &c) in chars.iter().enumerate() {
        if !is_letter_or_digit(c) {
            flush(&mut current);
            continue;
        }
        if index > 0
            && is_upper(c)
            && (is_lower(chars[index - 1])
                || (chars.get(index + 1).copied().is_some_and(is_lower)
                    && is_upper(chars[index - 1])))
        {
            flush(&mut current);
        }
        current.push(c);
    }
    flush(&mut current);
    parts
}

// Go's unicode.IsLetter, IsDigit, IsUpper and IsLower are general categories,
// which differ from the properties behind the `char` methods.

static LETTER_OR_DIGIT: LazyLock<Regex> = LazyLock::new(|| category(r"[\p{L}\p{Nd}]"));
static UPPER: LazyLock<Regex> = LazyLock::new(|| category(r"\p{Lu}"));
static LOWER: LazyLock<Regex> = LazyLock::new(|| category(r"\p{Ll}"));

fn category(class: &str) -> Regex {
    // The patterns are constants, covered by the tests.
    Regex::new(class).expect("valid pattern")
}

pub(super) fn is_letter_or_digit(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphanumeric()
    } else {
        LETTER_OR_DIGIT.is_match(c.encode_utf8(&mut [0; 4]))
    }
}

fn is_upper(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_uppercase()
    } else {
        UPPER.is_match(c.encode_utf8(&mut [0; 4]))
    }
}

fn is_lower(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_lowercase()
    } else {
        LOWER.is_match(c.encode_utf8(&mut [0; 4]))
    }
}

/// Removes common English suffixes so that "sessions", "persisted", and
/// "indexing" also match "session", "persist", and "index". Matching is by
/// substring, so a stem still matches the original word.
pub(super) fn stem(word: &str) -> String {
    let cut = |length: usize| word[..word.len() - length].to_string();
    let ends = |suffixes: &[&str]| suffixes.iter().any(|s| word.ends_with(s));
    if word.len() > 4 && word.ends_with("ies") {
        cut(3) + "y"
    } else if word.len() > 4 && ends(&["shes", "ches", "xes", "sses", "zes"]) {
        cut(2)
    } else if word.len() > 6 && word.ends_with("ing") {
        cut(3)
    } else if word.len() > 5 && word.ends_with("ed") {
        cut(2)
    } else if word.len() > 3 && word.ends_with('s') && !ends(&["ss", "us", "is"]) {
        cut(1)
    } else {
        word.to_string()
    }
}

fn adjacent_pairs(tokens: &[String]) -> Vec<String> {
    tokens
        .windows(2)
        .map(|pair| squash(&pair[0]) + &squash(&pair[1]))
        .filter(|pair| pair.len() >= 6)
        .collect()
}

/// Lower-cases and removes separators so "index_project" and "IndexProject"
/// compare equal.
pub(super) fn squash(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|&c| is_letter_or_digit(c))
        .collect()
}

fn score_term(prepared: &PreparedFile, term: &str) -> TermHit {
    let mut hit = TermHit::default();
    let name = util::base(&prepared.lower_path);
    let stem = name.strip_suffix(util::ext(name)).unwrap_or(name);
    hit.path_score = if stem == term {
        4.0
    } else if stem.contains(term) {
        2.5
    } else if prepared.lower_path.contains(term) {
        1.0
    } else {
        0.0
    };
    for (symbol, known) in prepared.file.symbols.iter().zip(&prepared.symbols) {
        let score = if known.lower == term {
            3.0
        } else if known.parts.contains(term) {
            if known.lower.starts_with(term) {
                2.0
            } else {
                1.5
            }
        } else if known.lower.contains(term) {
            // Inside a word, like "log" in "Catalog": weak evidence.
            0.4
        } else {
            0.0
        };
        if score > hit.symbol_score {
            hit.symbol_score = score;
            hit.named_symbol = !symbol.name.is_empty();
        }
    }
    hit.symbol_score *= symbol_density(prepared.symbols.len());
    if term.len() >= 2 {
        hit.content_count = prepared.lowered.matches(term).take(50).count();
    }
    hit
}

/// Discounts symbol matches in files with thousands of definitions (generated
/// constant tables, OS bindings), where nearly every word appears inside some
/// identifier.
fn symbol_density(count: usize) -> f64 {
    1.0 / (1.0 + (1.0 + count as f64 / 500.0).ln())
}

/// The definition whose name covers the most query weight, preferring exact
/// names, so that "index project handler" points at handleIndexProject rather
/// than indexedFile.
fn best_symbol<'a>(prepared: &'a PreparedFile, terms: &[Term]) -> Option<&'a Symbol> {
    let texts: Vec<String> = terms.iter().map(|t| squash(&t.text)).collect();
    let mut best = None;
    let mut best_score = 0.0;
    for (symbol, known) in prepared.file.symbols.iter().zip(&prepared.symbols) {
        let name = &known.squashed;
        let mut score = 0.0;
        for (term, text) in terms.iter().zip(&texts) {
            if text.is_empty() || !name.contains(text) {
                continue;
            }
            score += term.weight;
            if name == text {
                score += 1.0;
            }
        }
        if score > 0.0 {
            // Shorter names are more specific matches for the same terms.
            score -= name.len() as f64 * 0.001;
        }
        if score > best_score {
            (best, best_score) = (Some(symbol), score);
        }
    }
    best
}

fn phrase_bonus(prepared: &PreparedFile, phrase: &str, pairs: &[String]) -> f64 {
    if pairs.is_empty() {
        return 0.0;
    }
    let mut bonus = 0.0;
    if prepared.lowered.contains(phrase) {
        bonus += 3.0;
    }
    for pair in pairs {
        if prepared.symbols.iter().any(|s| s.squashed.contains(pair)) {
            bonus += 4.0;
        }
        if prepared.squashed_name.contains(pair) {
            bonus += 2.0;
        }
    }
    bonus
}

/// The text a matching line is expected to quote verbatim.
fn exact_query(query: &str) -> String {
    query
        .trim_end_matches([' ', '\t', '.', '?', '!', ',', ';', ':'])
        .trim()
        .to_lowercase()
}

/// The lines containing the most query weight (definition lines get a small
/// boost), and the single best one. Lines quoting the exact query come first;
/// each group is in file order.
fn best_lines(
    file: &FileSnapshot,
    terms: &[Term],
    exact: &str,
    max_lines: usize,
) -> (Vec<LineMatch>, Option<LineMatch>) {
    struct Candidate<'a> {
        line: usize,
        score: f64,
        text: &'a str,
        exact: bool,
    }
    let definitions: HashSet<usize> = file.symbols.iter().map(|s| s.location.line).collect();
    let mut found = Vec::new();
    for (index, text) in file.content.split('\n').enumerate() {
        let lower = text.to_lowercase();
        let mut score = 0.0;
        for term in terms {
            if lower.contains(&term.text) {
                score += term.weight;
            }
        }
        if score == 0.0 {
            continue;
        }
        if definitions.contains(&(index + 1)) {
            score += 0.5;
        }
        found.push(Candidate {
            line: index + 1,
            score,
            text,
            exact: !exact.is_empty() && lower.contains(exact),
        });
    }
    found.sort_by(|a, b| {
        b.exact
            .cmp(&a.exact)
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.line.cmp(&b.line))
    });
    found.truncate(max_lines);
    let line_match = |c: &Candidate| LineMatch {
        line: c.line,
        text: snippet(c.text),
        symbol: String::new(),
    };
    let best = found.first().map(line_match);
    // Show exact matches first, then the rest, each in file order.
    found.sort_by_key(|c| (!c.exact, c.line));
    (found.iter().map(line_match).collect(), best)
}

/// A trimmed line, cut to a readable length.
pub(super) fn snippet(line: &str) -> String {
    let line = line.trim();
    let head = util::take_chars(line, MAX_SNIPPET_CHARS);
    if head.len() < line.len() {
        format!("{head}…")
    } else {
        line.to_string()
    }
}

fn is_stop_word(word: &str) -> bool {
    const STOP_WORDS: &str = "a about all an and any are as at be by can code do does file files \
        find for from how i in into is it its me my of on or show that the their there this to was \
        we what when where which who why will with work works you should would could please need \
        want make fix add change update implement using use used";
    STOP_WORDS.split_ascii_whitespace().any(|w| w == word)
}
