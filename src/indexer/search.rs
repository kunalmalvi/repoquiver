//! Ranked, glob, and regular-expression search over the indexed files.

pub(super) mod history;
mod re2;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use regex::Regex;

use super::symbols::enclosing_symbol;
use super::{in_scope, is_generated, normalize_language_filter, parallel_map, Indexer};
use rayon::prelude::*;

use self::history::History;
use crate::cancel::Cancel;
use crate::git;
use crate::model::{FileSnapshot, Symbol};
use crate::parser::is_test_path;
use crate::util;

const DEFAULT_SEARCH_LIMIT: usize = 10;
const DEFAULT_LINE_MATCHES: usize = 3;
const DEFAULT_REGEX_LINE_MATCHES: usize = 5;
const MAX_SNIPPET_CHARS: usize = 200;
/// Results scoring below this fraction of the best one are dropped.
const MIN_RELATIVE_SCORE: f64 = 0.12;
/// The words of a query that are searched for, common ones included.
pub const MAX_QUERY_WORDS: usize = 400;
/// The different words, common ones aside, that are searched for. Each costs a
/// pass over every file.
pub const MAX_DISTINCT_QUERY_WORDS: usize = 128;
/// Longer words are cut: each is compared with every name and line.
const MAX_WORD_BYTES: usize = 256;
/// Parts of identifiers are no longer added as terms past this many.
const MAX_QUERY_TERMS: usize = 256;
/// The pieces of a query searched for as written, each a pass over every file.
const MAX_LITERALS: usize = 8;
/// A longer piece is not one of these.
const MAX_LITERAL_BYTES: usize = 64;
/// A longer query is not read as a glob, which is matched against every path.
const MAX_GLOB_BYTES: usize = 1024;
const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;
/// What an occurrence in the middle of a word is worth, like "log" in
/// "catalog", next to one that starts a word.
const MID_WORD_WEIGHT: f64 = 0.3;
/// A script longer than [`MINIFIED_MIN_BYTES`] whose lines average more than
/// this is taken for minified.
const MINIFIED_LINE_BYTES: usize = 200;
const MINIFIED_MIN_BYTES: usize = 2000;
/// What a site's served scripts are worth next to source.
const ASSET_WEIGHT: f64 = 0.5;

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
    /// Ranks only, leaving out the matching lines, for a caller that reads the
    /// files itself.
    pub(crate) rank_only: bool,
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
    /// How much each of `terms` tells files apart: rare words more than common
    /// ones.
    pub(crate) weights: Vec<f64>,
    /// Alternative spellings of matched terms (camelCase/snake_case/kebab-case
    /// compound variants and irregular plurals) for excerpt window selection.
    pub(crate) extra_spellings: Vec<(String, f64)>,
}

/// What ranking needs of every indexed file. Entries of unchanged files are
/// kept when the index changes. It holds no lower-cased copy of the content,
/// which would be as large as the sources.
pub(super) struct SearchCache {
    /// In path order.
    files: Vec<Arc<PreparedFile>>,
}

impl SearchCache {
    /// Prepares `files`, which are in path order, taking over what `previous`
    /// holds for the same snapshots.
    fn build(previous: Option<&SearchCache>, files: &[Arc<FileSnapshot>]) -> SearchCache {
        SearchCache {
            files: parallel_map(files, |file| {
                previous
                    .and_then(|previous| previous.find(file))
                    .unwrap_or_else(|| Arc::new(PreparedFile::new(file)))
            }),
        }
    }

    /// The entry made for exactly this snapshot.
    fn find(&self, file: &Arc<FileSnapshot>) -> Option<Arc<PreparedFile>> {
        let at = self
            .files
            .binary_search_by(|known| known.file.path.cmp(&file.path))
            .ok()?;
        // Holding the snapshot keeps its address from being used again.
        Arc::ptr_eq(&self.files[at].file, file).then(|| self.files[at].clone())
    }
    /// The prepared entries in path order.
    pub(super) fn files(&self) -> &[Arc<PreparedFile>] {
        &self.files
    }
}

/// Compact 288-byte Bloom filter over lower-cased content bytes (bigrams +
/// trigrams). Built from the exact lower-cased bytes so substring checks of
/// length >= 2 have zero false negatives.
struct ContentBloom {
    bi: [u64; 4],
    tri: [u64; 32],
}

impl ContentBloom {
    fn from_content(content: &str, ascii_case: bool) -> (Self, usize) {
        if ascii_case {
            let bytes = content.as_bytes();
            let mut bloom = ContentBloom {
                bi: [0; 4],
                tri: [0; 32],
            };
            if bytes.len() >= 2 {
                let mut prev = bytes[0].to_ascii_lowercase();
                let mut cur = bytes[1].to_ascii_lowercase();
                let h = bi_hash(prev, cur);
                bloom.bi[h >> 6] |= 1u64 << (h & 63);
                for &raw in &bytes[2..] {
                    let next = raw.to_ascii_lowercase();
                    let bh = bi_hash(cur, next);
                    bloom.bi[bh >> 6] |= 1u64 << (bh & 63);
                    let th = tri_hash(prev, cur, next);
                    bloom.tri[th >> 6] |= 1u64 << (th & 63);
                    prev = cur;
                    cur = next;
                }
            }
            (bloom, bytes.len())
        } else {
            let lowered = content.to_lowercase();
            let bytes = lowered.as_bytes();
            let mut bloom = ContentBloom {
                bi: [0; 4],
                tri: [0; 32],
            };
            if bytes.len() >= 2 {
                let mut prev = bytes[0];
                let mut cur = bytes[1];
                let h = bi_hash(prev, cur);
                bloom.bi[h >> 6] |= 1u64 << (h & 63);
                for &next in &bytes[2..] {
                    let bh = bi_hash(cur, next);
                    bloom.bi[bh >> 6] |= 1u64 << (bh & 63);
                    let th = tri_hash(prev, cur, next);
                    bloom.tri[th >> 6] |= 1u64 << (th & 63);
                    prev = cur;
                    cur = next;
                }
            }
            (bloom, bytes.len())
        }
    }
}

#[inline]
fn bi_hash(a: u8, b: u8) -> usize {
    let x = ((a as u32) << 8) | (b as u32);
    (x.wrapping_mul(0x9e37_79b1) >> 24) as usize
}

#[inline]
fn tri_hash(a: u8, b: u8, c: u8) -> usize {
    let x = ((a as u32) << 16) | ((b as u32) << 8) | (c as u32);
    (x.wrapping_mul(0x9e37_79b1) >> 21) as usize
}

/// Precomputed bit masks for probing [`ContentBloom`].
#[derive(Clone, Debug, Default)]
pub(super) struct BloomQuery {
    bi: Option<(u8, u64)>,
    tri: Vec<(u8, u64)>,
}

impl BloomQuery {
    /// For a needle already lower-cased via [`str::to_lowercase`].
    pub(super) fn for_lower(needle: &str) -> Self {
        let bytes = needle.as_bytes();
        if bytes.len() < 2 {
            return Self::default();
        }
        if bytes.len() == 2 {
            let h = bi_hash(bytes[0], bytes[1]);
            return Self {
                bi: Some(((h >> 6) as u8, 1u64 << (h & 63))),
                tri: Vec::new(),
            };
        }
        let mut words = [0u64; 32];
        for w in bytes.windows(3) {
            let h = tri_hash(w[0], w[1], w[2]);
            words[h >> 6] |= 1u64 << (h & 63);
        }
        let tri = words
            .into_iter()
            .enumerate()
            .filter(|&(_, mask)| mask != 0)
            .map(|(idx, mask)| (idx as u8, mask))
            .collect();
        Self { bi: None, tri }
    }

    /// For an exact case-sensitive identifier: safe (zero false negatives) for
    /// all ASCII identifiers; non-ASCII identifiers bypass the filter.
    pub(super) fn for_exact(name: &str) -> Self {
        if !name.is_ascii() {
            return Self::default();
        }
        Self::for_lower(&name.to_ascii_lowercase())
    }

    #[inline]
    fn matches(&self, bloom: &ContentBloom) -> bool {
        if let Some((idx, mask)) = self.bi {
            if (bloom.bi[idx as usize] & mask) != mask {
                return false;
            }
        }
        for &(idx, mask) in &self.tri {
            if (bloom.tri[idx as usize] & mask) != mask {
                return false;
            }
        }
        true
    }
}

pub(super) struct PreparedFile {
    pub(super) file: Arc<FileSnapshot>,
    lower_path: String,
    /// The length of the lower-cased content.
    lowered_len: usize,
    /// Whether lower-casing the content changes ASCII letters only, as it does
    /// for nearly every source file, including most with other characters.
    ascii_case: bool,
    /// Whether every symbol name in this file is pure ASCII.
    ascii_symbols: bool,
    bloom: ContentBloom,
    /// The lower-cased symbol names, each followed by its squashed form where
    /// that differs.
    names: String,
    /// Where those are, in the order of `file.symbols`.
    symbols: Vec<PreparedSymbol>,
    squashed_name: String,
    /// The path without extension, squashed, and where its file name starts.
    squashed_stem: (String, usize),
    is_test: bool,
    /// Generated or minified: not where a change is made.
    is_generated: bool,
    /// A script that a site serves, rather than source.
    is_asset: bool,
}

struct PreparedSymbol {
    lower: Range<u32>,
    squashed: Range<u32>,
}

impl PreparedFile {
    fn new(file: &Arc<FileSnapshot>) -> PreparedFile {
        let mut names = String::new();
        let mut push = |text: &str| {
            let start = names.len() as u32;
            names.push_str(text);
            start..names.len() as u32
        };
        let mut ascii_symbols = true;
        let symbols = file
            .symbols
            .iter()
            .map(|symbol| {
                ascii_symbols &= symbol.name.is_ascii();
                let lower = symbol.name.to_lowercase();
                let squashed = squash(&symbol.name);
                let same = squashed == lower;
                let lower = push(&lower);
                PreparedSymbol {
                    squashed: if same { lower.clone() } else { push(&squashed) },
                    lower,
                }
            })
            .collect();
        names.shrink_to_fit();
        let ascii_case = file
            .content
            .chars()
            .all(|c| c.is_ascii() || c.to_lowercase().eq([c]));
        let (bloom, lowered_len) = ContentBloom::from_content(&file.content, ascii_case);
        PreparedFile {
            file: file.clone(),
            lower_path: file.path.to_lowercase(),
            lowered_len,
            ascii_case,
            ascii_symbols,
            bloom,
            names,
            symbols,
            squashed_name: squash(util::base(&file.path)),
            squashed_stem: squashed_stem(&file.path),
            is_test: is_test_path(&file.path),
            is_generated: is_generated(&file.content) || is_minified(&file.path, &file.content),
            is_asset: is_asset(&file.path),
        }
    }

    /// Whether the file's content may contain the query needle.
    #[inline]
    pub(super) fn matches_bloom(&self, query: &BloomQuery) -> bool {
        query.matches(&self.bloom)
    }

    /// Each symbol with its lower-cased and squashed names.
    pub(super) fn symbols(&self) -> impl Iterator<Item = (&Symbol, &str, &str)> {
        let text = |range: &Range<u32>| &self.names[range.start as usize..range.end as usize];
        self.file
            .symbols
            .iter()
            .zip(&self.symbols)
            .map(move |(symbol, known)| (symbol, text(&known.lower), text(&known.squashed)))
    }
}

impl PreparedFile {
    /// Puts the lower-cased content into `text`, whose buffer is reused from
    /// file to file.
    fn lower_into(&self, text: &mut String) {
        if self.ascii_case {
            text.clear();
            text.push_str(&self.file.content);
            text.make_ascii_lowercase();
        } else {
            *text = self.file.content.to_lowercase();
        }
    }
}

struct Term {
    text: String,
    weight: f64,
    /// Part of the query itself; coverage is measured over these.
    primary: bool,
    /// Code with symbols in it, matched as written rather than as a word.
    literal: bool,
    /// Morphological variants of `text` (e.g. `query` <-> `queries`/`queried`,
    /// `cache` <-> `caching`, `implementation` -> `implement`) with Bloom probes.
    variants: Vec<(String, BloomQuery)>,
    /// Bloom filter probe for `text`.
    bloom: BloomQuery,
    /// For a name of several words, however they are joined: its words.
    compound: Option<Compound>,
}

impl Term {
    #[inline]
    fn may_match_content(&self, bloom: &ContentBloom) -> bool {
        if self.literal {
            return self.bloom.matches(bloom);
        }
        if let Some(compound) = &self.compound {
            if compound.first_bloom.matches(bloom)
                && compound.spelling_blooms.iter().any(|b| b.matches(bloom))
            {
                return true;
            }
        }
        (self.text.len() >= 2 && self.bloom.matches(bloom))
            || self.variants.iter().any(|(_, b)| b.matches(bloom))
    }
}

/// A name such as "typed-path", "typed_path" or "TypedPath".
struct Compound {
    /// "typedpath"
    squashed: String,
    /// "typed", which every spelling starts with.
    first: String,
    first_bloom: BloomQuery,
    /// The joined forms, lower-cased, to count in the content.
    spellings: [String; 3],
    spelling_blooms: [BloomQuery; 3],
}

/// How one term matched one file.
#[derive(Default)]
struct TermHit {
    path_score: f64,
    symbol_score: f64,
    /// Whether the best matching symbol has a name.
    named_symbol: bool,
    /// Occurrences in the content, those inside a word counting for less.
    content_count: f64,
}

impl TermHit {
    fn any(&self) -> bool {
        self.path_score > 0.0 || self.symbol_score > 0.0 || self.content_count > 0.0
    }
}

/// How the query matched one file.
struct FileMatch {
    /// The terms found, by position and in order. Those not found are left out,
    /// so that a long query does not cost memory for every file.
    terms: Vec<(usize, TermHit)>,
    /// Whether the content has all the query words in a row.
    quotes_phrase: bool,
    /// Number of explicitly double-quoted phrases matched in content.
    quoted_hits: usize,
}

impl Indexer {
    /// Ranks indexed files against a query. Each term is scored in the file
    /// path, symbol names, and content, rare terms weigh more (BM25-style IDF),
    /// files containing more of the query are favored, and adjacent query words
    /// that appear together earn a bonus. For a query that describes a task
    /// rather than naming something, matching files that the git history ties
    /// to it rank higher. A query that looks like a glob lists
    /// the matching files. An invalid regular expression finds nothing; use
    /// [`Indexer::regex_search`] to learn why. Only as much of a long query is
    /// read as [`limit_query`] keeps.
    pub fn search(&self, options: &SearchOptions) -> Vec<SearchResult> {
        let limit = bounded_limit(options.limit);
        let max_lines = match options.max_lines {
            _ if options.rank_only => 0,
            0 => DEFAULT_LINE_MATCHES,
            lines => lines,
        };
        let Some(scope) = self.resolve_scope(&options.scope) else {
            return Vec::new();
        };
        let cache = self.search_data();
        let files = candidates(&cache, &scope, options);
        let query = options.query.trim();
        let cancel = Cancel::current();
        if options.regex {
            return self
                .in_pool(|| regex_matches(&files, query, limit, max_lines, &cancel))
                .unwrap_or_default();
        }
        if query.len() <= MAX_GLOB_BYTES && is_glob(query) {
            // Code such as map[string] or items[0] looks like a glob but matches
            // no file; it is then searched for as text.
            let found = glob_search(&files, query, limit);
            if !found.is_empty() {
                return found;
            }
        }
        let query = limit_query(query);
        self.in_pool(|| {
            ranked(
                &files,
                &query,
                &options.extra_terms,
                limit,
                max_lines,
                &cancel,
                || self.history(),
            )
        })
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
        let query = options.query.trim();
        let cancel = Cancel::current();
        self.in_pool(|| regex_matches(&files, query, limit, max_lines, &cancel))
    }

    /// The project's recent commits, read again when HEAD moves.
    fn history(&self) -> Option<Arc<History>> {
        // No log: not a repository, or nothing has been committed. Looked at
        // each time, so that `git init` needs no restart.
        let stamp = history::head_stamp(&self.root);
        if stamp == 0 {
            return None;
        }
        Some(self.history_cache.get_or_build(stamp, || {
            let log = git::message_history(&self.root, history::HISTORY_COMMITS);
            History::new(log.unwrap_or_default())
        }))
    }

    /// Files that frequently change alongside `seeds` in recent git commits,
    /// using the already-cached commit history with no extra git spawn.
    pub(crate) fn co_changed_with(&self, seeds: &[&str], limit: usize) -> Vec<(String, f64)> {
        self.history()
            .map(|h| h.co_changed(seeds, limit))
            .unwrap_or_default()
    }

    /// Pseudo-Relevance Feedback (PRF): extracts discriminative domain terms
    /// from the symbols and paths of the top initial hits so a second search
    /// pass can surface closely coupled files using the codebase's vocabulary.
    pub(crate) fn prf_terms(
        &self,
        query: &str,
        hits: &[SearchResult],
        max_terms: usize,
    ) -> Vec<WeightedTerm> {
        if hits.is_empty() || max_terms == 0 {
            return Vec::new();
        }
        const BOILERPLATE: &[&str] = &[
            "test", "tests", "main", "init", "index", "default", "error", "errors", "result",
            "results", "value", "values", "config", "option", "options", "helper", "helpers",
            "util", "utils", "common", "type", "types", "model", "models", "data", "item", "items",
            "list", "node", "file", "files", "path", "paths", "name", "names", "text", "line",
            "lines", "string", "count", "size", "self", "this", "impl", "from", "into", "new",
            "get", "set", "build", "create", "update", "delete", "handle", "handler", "run",
        ];
        let mut skip: HashSet<String> = HashSet::new();
        for word in split_query(query) {
            let lower = word.to_lowercase();
            skip.insert(stem(&lower));
            skip.insert(lower);
            for part in identifier_parts(word) {
                skip.insert(stem(&part));
                skip.insert(part);
            }
        }
        let mut candidates: std::collections::HashMap<String, (usize, f64)> =
            std::collections::HashMap::new();
        let top_hits = hits.iter().take(4);
        let mut inspected = 0usize;
        for (rank, hit) in top_hits.enumerate() {
            let Some(file) = self.get_file_info(&hit.file_path) else {
                continue;
            };
            inspected += 1;
            let rank_weight = 1.0 / (1.0 + rank as f64 * 0.4);
            let mut per_file: std::collections::HashMap<String, f64> =
                std::collections::HashMap::new();
            let mut consider = |raw: &str, boost: f64| {
                for part in identifier_parts(raw) {
                    if part.len() < 4
                        || is_stop_word(&part)
                        || BOILERPLATE.contains(&part.as_str())
                        || skip.contains(&part)
                        || skip.contains(&stem(&part))
                        || part.bytes().all(|b| b.is_ascii_digit())
                    {
                        continue;
                    }
                    let entry = per_file.entry(part).or_insert(0.0);
                    *entry = entry.max(boost);
                }
            };
            let stem_name = util::base(&file.path)
                .strip_suffix(util::ext(&file.path))
                .unwrap_or(util::base(&file.path));
            consider(stem_name, 1.8 * rank_weight);
            for symbol in file.symbols.iter().take(40) {
                let boost = if symbol.exported { 1.4 } else { 0.8 };
                consider(&symbol.name, boost * rank_weight);
            }
            for (term, score) in per_file {
                let entry = candidates.entry(term).or_insert((0, 0.0));
                entry.0 += 1;
                entry.1 += score;
            }
        }
        if inspected < 2 || candidates.is_empty() {
            return Vec::new();
        }
        let cache = self.search_data();
        let total_files = cache.files().len();
        if total_files < 3 {
            return Vec::new();
        }
        // Only keep rare-to-medium domain terms that appear in at least 2 files
        // and at most 20% of the repository.
        let max_df = (total_files / 5).max(3);
        let has_shared = candidates.values().any(|&(docs, _)| docs >= 2);
        let mut ranked: Vec<(String, f64)> = candidates
            .into_iter()
            .filter(|&(_, (docs, _))| !has_shared || docs >= 2)
            .filter_map(|(term, (docs, base))| {
                let bloom = BloomQuery::for_lower(&term);
                let df = cache
                    .files()
                    .iter()
                    .filter(|f| bloom.matches(&f.bloom))
                    .count();
                if df < 2 || df > max_df {
                    return None;
                }
                let idf = ((total_files as f64 + 1.0) / (df as f64 + 1.0)).ln();
                let score = base * (docs as f64) * idf;
                Some((term, score))
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(max_terms);
        ranked
            .into_iter()
            .map(|(text, _)| WeightedTerm { text, weight: 0.22 })
            .collect()
    }

    pub(super) fn search_data(&self) -> Arc<SearchCache> {
        let snapshot = self.snapshot();
        self.search_data_for(&snapshot)
    }

    pub(super) fn search_data_for(&self, snapshot: &super::Snapshot) -> Arc<SearchCache> {
        self.search_cache
            .get_or_update(snapshot.generation, |previous| {
                self.in_pool(|| SearchCache::build(previous, &snapshot.files))
            })
    }
}

fn bounded_limit(limit: usize) -> usize {
    match limit {
        0 => DEFAULT_SEARCH_LIMIT,
        limit => limit,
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
        .map(Arc::as_ref)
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
    cancel: &Cancel,
    history: impl FnOnce() -> Option<Arc<History>>,
) -> Vec<SearchResult> {
    let (terms, tokens) = build_terms(query, extra_terms);
    if terms.is_empty() {
        return Vec::new();
    }
    let pairs = adjacent_pairs(&tokens);
    let phrase = tokens.join(" ");
    let phrase_bloom = (!pairs.is_empty()).then(|| BloomQuery::for_lower(&phrase));
    let quoted = quoted_phrases(query);
    let qualified = qualified_mentions(query);
    let matches: Vec<FileMatch> = files
        .par_iter()
        .map_init(String::new, |text, file| {
            if cancel.requested() {
                return FileMatch {
                    terms: Vec::new(),
                    quotes_phrase: false,
                    quoted_hits: 0,
                };
            }
            let phrase_may_match = phrase_bloom
                .as_ref()
                .is_some_and(|bloom| bloom.matches(&file.bloom));
            let quoted_may_match = quoted.iter().any(|(_, bloom)| bloom.matches(&file.bloom));
            let needs_content = phrase_may_match
                || quoted_may_match
                || terms.iter().any(|t| t.may_match_content(&file.bloom));
            let content = if needs_content {
                file.lower_into(text);
                text.as_str()
            } else {
                ""
            };
            let quoted_hits = if quoted_may_match {
                quoted
                    .iter()
                    .filter(|(q, bloom)| bloom.matches(&file.bloom) && content.contains(q.as_str()))
                    .count()
            } else {
                0
            };
            FileMatch {
                terms: terms
                    .iter()
                    .enumerate()
                    .map(|(at, t)| (at, score_term(file, content, t)))
                    .filter(|(_, hit)| hit.any())
                    .collect(),
                quotes_phrase: phrase_may_match && content.contains(&phrase),
                quoted_hits,
            }
        })
        .collect();

    let count = files.len() as f64;
    let total_length: usize = files.iter().map(|f| f.lowered_len).sum();
    let average_length = if files.is_empty() {
        1.0
    } else {
        (total_length as f64 / count).max(1.0)
    };
    let mut containing = vec![0_usize; terms.len()];
    for (at, _) in matches.iter().flat_map(|m| &m.terms) {
        containing[*at] += 1;
    }
    let idf: Vec<f64> = containing
        .into_iter()
        .map(|containing| {
            let containing = containing as f64;
            (1.0 + (count - containing + 0.5) / (containing + 0.5)).ln()
        })
        .collect();
    let mut total_weight: f64 = terms.iter().filter(|t| t.primary).map(|t| t.weight).sum();
    if total_weight == 0.0 {
        total_weight = terms.iter().map(|t| t.weight).sum();
    }
    let lower_query = query.to_lowercase();
    let wants_tests = lower_query.contains("test");
    let wants_generated = lower_query.contains("generated") || lower_query.contains("minified");
    let wants_assets = lower_query.contains("asset") || lower_query.contains("website");

    let rank = |prepared: &'a PreparedFile,
                found: &FileMatch|
     -> Option<(SearchResult, &'a PreparedFile)> {
        let file = &prepared.file;
        let mut score = 0.0;
        let mut matched_weight = 0.0;
        let mut matched = Vec::new();
        let mut weights = Vec::new();
        let mut extra_spellings = Vec::new();
        let mut best_symbol_score = 0.0;
        let mut named_symbol = false;
        for (at, hit) in &found.terms {
            let (term, idf) = (&terms[*at], idf[*at]);
            let mut content = 0.0;
            if hit.content_count > 0.0 {
                // BM25 term frequency: repeated mentions saturate, and long
                // files need more mentions to score the same as short ones.
                let frequency = hit.content_count;
                let length_ratio = prepared.lowered_len as f64 / average_length;
                content = frequency * (BM25_K1 + 1.0)
                    / (frequency + BM25_K1 * (1.0 - BM25_B + BM25_B * length_ratio));
            }
            score += idf * term.weight * (hit.path_score + hit.symbol_score + content);
            if term.primary || total_weight == 0.0 {
                matched_weight += term.weight;
            }
            let term_weight = idf * term.weight;
            matched.push(term.text.clone());
            weights.push(term_weight);
            if let Some(compound) = &term.compound {
                for spelling in &compound.spellings {
                    if spelling != &term.text {
                        extra_spellings.push((spelling.clone(), term_weight));
                    }
                }
            }
            for (variant, _) in &term.variants {
                if !variant.contains(&term.text) {
                    extra_spellings.push((variant.clone(), term_weight * 0.9));
                }
            }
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
        score += phrase_bonus(prepared, found.quotes_phrase, &pairs);
        if found.quoted_hits > 0 {
            score += 3.5 * found.quoted_hits.min(3) as f64;
        }
        for (parent, member) in &qualified {
            if prepared.file.symbols.iter().any(|s| {
                s.parent.eq_ignore_ascii_case(parent) && s.name.eq_ignore_ascii_case(member)
            }) {
                score += 4.0;
                named_symbol = true;
            }
        }
        if !wants_tests && prepared.is_test {
            score *= 0.8;
        }
        if !wants_generated && prepared.is_generated {
            score *= 0.15;
        }
        if !wants_assets && prepared.is_asset {
            score *= ASSET_WEIGHT;
        }
        let mut result = SearchResult {
            file_path: file.path.clone(),
            language: file.language.clone(),
            score,
            terms: matched,
            weights,
            extra_spellings,
            ..SearchResult::default()
        };
        if named_symbol {
            if let Some(symbol) = best_symbol(prepared, &terms, &qualified) {
                result.symbol = symbol.name.clone();
                result.line = symbol.location.line;
                result.best_match = format!("{} {}", symbol.kind, symbol.name);
            }
        }
        Some((result, prepared))
    };
    let mut results: Vec<(SearchResult, &PreparedFile)> = files
        .par_iter()
        .zip(&matches)
        .filter_map(|(&prepared, found)| rank(prepared, found))
        .collect();

    if tokens.len() >= history::TASK_WORDS {
        if let Some(history) = history() {
            let mut scores: Vec<(&str, &mut f64)> = results
                .iter_mut()
                .map(|(result, prepared)| (prepared.file.path.as_str(), &mut result.score))
                .collect();
            history.rerank(query, &mut scores);
        }
    }
    results.sort_by(|(a, _), (b, _)| by_score_then_path(a, b));
    results.truncate(limit);
    // Drop the long tail of incidental matches; they bury the useful hits.
    if let Some(best) = results.first().map(|(best, _)| best.score) {
        let cutoff = best * MIN_RELATIVE_SCORE;
        let mut first = true;
        results.retain(|(result, _)| std::mem::take(&mut first) || result.score >= cutoff);
    }

    let exact = exact_query(query);
    let quoted_strs: Vec<&str> = quoted.iter().map(|(q, _)| q.as_str()).collect();
    results
        .into_iter()
        .map(|(mut result, prepared)| {
            if max_lines == 0 {
                return result;
            }
            let (lines, best) = best_lines(&prepared.file, &terms, &exact, &quoted_strs, max_lines);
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
    cancel: &Cancel,
) -> Result<Vec<SearchResult>> {
    if pattern.is_empty() {
        return Ok(Vec::new());
    }
    let regex = re2::compile_for_lines(pattern)?;
    let found = parallel_map(files, |f| {
        if cancel.requested() {
            return None;
        }
        regex_file(&regex, &f.file, max_lines)
    });
    let mut results: Vec<SearchResult> = found.into_iter().flatten().collect();
    results.sort_by(by_score_then_path);
    results.truncate(limit);
    Ok(results)
}

/// The matches in one file. A file is only looked at line by line if the
/// pattern also matches its content as a whole.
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
        weights: Vec::new(),
        extra_spellings: Vec::new(),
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

/// Adds a term, or raises the weight of the one already there.
fn add_term(terms: &mut Vec<Term>, text: &str, raw_lower: &str, weight: f64, primary: bool) {
    let text = text.trim().to_lowercase();
    if text.len() < 2 {
        return;
    }
    let extra = if primary {
        morphological_variants(&text, raw_lower)
    } else {
        plural_of(&text).into_iter().collect()
    };
    match terms.iter_mut().find(|t| t.text == text) {
        Some(term) => {
            term.weight = term.weight.max(weight);
            term.primary |= primary;
            for variant in extra {
                if term.variants.len() < 4 && !term.variants.iter().any(|(v, _)| v == &variant) {
                    let bloom = BloomQuery::for_lower(&variant);
                    term.variants.push((variant, bloom));
                }
            }
        }
        None => {
            let bloom = BloomQuery::for_lower(&text);
            let variants = extra
                .into_iter()
                .map(|v| {
                    let b = BloomQuery::for_lower(&v);
                    (v, b)
                })
                .collect();
            terms.push(Term {
                text,
                weight: weight.max(0.0),
                primary,
                literal: false,
                variants,
                bloom,
                compound: None,
            });
        }
    }
}

fn is_ascii_vowel(b: u8) -> bool {
    matches!(b, b'a' | b'e' | b'i' | b'o' | b'u')
}

/// The plural spelling when `-y` turns into `-ies` (so `entry` also matches `entries`).
fn plural_of(word: &str) -> Option<String> {
    let bytes = word.as_bytes();
    if bytes.len() >= 4
        && bytes.last() == Some(&b'y')
        && !is_ascii_vowel(bytes[bytes.len() - 2])
        && bytes.iter().all(u8::is_ascii_alphabetic)
    {
        Some(format!("{}ies", &word[..word.len() - 1]))
    } else {
        None
    }
}

/// Generates conservative, high-precision morphological variants for an ASCII
/// alphabetic term so that `query` <-> `queries`/`queried`, `renamed` (`renam`)
/// <-> `rename`, `implementation` -> `implement`, and `suggestion` -> `suggest`
/// match across symbols, paths, and content without adding noisy collisions.
pub(super) fn morphological_variants(stemmed: &str, raw_lower: &str) -> Vec<String> {
    if stemmed.len() < 4 || !stemmed.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut push = |candidate: String| {
        if candidate.len() >= 4
            && candidate != stemmed
            && !out.contains(&candidate)
            && out.len() < 3
        {
            out.push(candidate);
        }
    };
    let bytes = stemmed.as_bytes();
    let last = *bytes.last().unwrap();
    let prev = bytes[bytes.len() - 2];

    // -y <-> -ies / -ied (entry/entries, query/queries, qualify/qualified).
    if last == b'y' && !is_ascii_vowel(prev) {
        let root = &stemmed[..stemmed.len() - 1];
        push(format!("{root}ies"));
        push(format!("{root}ied"));
    }
    // `renamed` -> stem `renam` -> variant `rename` so `has_part("may_rename")` hits
    // (skipped in content scans because `"rename".contains("renam")`).
    if raw_lower != stemmed
        && (raw_lower.ends_with("ing") || raw_lower.ends_with("ed"))
        && !is_ascii_vowel(last)
        && last != prev
    {
        push(format!("{stemmed}e"));
    }
    // -ation -> verb stem (`implementation` -> `implement`, `configuration` -> `configur`).
    if stemmed.len() >= 9 && stemmed.ends_with("ation") {
        let mut base = &stemmed[..stemmed.len() - 5];
        if base.ends_with("ll") && base.len() >= 6 {
            base = &base[..base.len() - 1];
        }
        if base.len() >= 5 {
            push(base.to_string());
        }
    } else if stemmed.len() >= 8
        && (stemmed.ends_with("ction")
            || stemmed.ends_with("stion")
            || stemmed.ends_with("ption")
            || stemmed.ends_with("rtion"))
    {
        // `suggestion` -> `suggest`, `detection` -> `detect`, `restriction` -> `restrict`.
        let base = &stemmed[..stemmed.len() - 3];
        if base.len() >= 5 {
            push(base.to_string());
        }
    }
    out
}

/// Extracts double-quoted multi-word phrases (`"rate limit"`) for strong phrase boosting.
fn quoted_phrases(query: &str) -> Vec<(String, BloomQuery)> {
    let mut phrases = Vec::new();
    let mut rest = query;
    while let Some((_, after)) = rest.split_once('"') {
        let Some((inside, tail)) = after.split_once('"') else {
            break;
        };
        rest = tail;
        let phrase = inside.trim().to_lowercase();
        if phrase.len() >= 4
            && phrase.len() <= 80
            && phrase.contains(char::is_whitespace)
            && !phrases.iter().any(|(p, _)| p == &phrase)
        {
            let bloom = BloomQuery::for_lower(&phrase);
            phrases.push((phrase, bloom));
            if phrases.len() >= 4 {
                break;
            }
        }
    }
    phrases
}

/// Extracts `Parent::member` and `Parent.member` identifier pairs from the query.
fn qualified_mentions(query: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let is_ident = |s: &str| {
        s.len() >= 2
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && s.bytes().any(|b| b.is_ascii_alphabetic())
    };
    for raw in query.split(|c: char| c.is_whitespace() || "(),;\"'`[]{}<>".contains(c)) {
        let token = raw.trim_matches(['.', ':', '!', '?']);
        if token.contains('/') {
            continue;
        }
        let pair = token.rsplit_once("::").or_else(|| token.rsplit_once('.'));
        if let Some((left, member)) = pair {
            let parent = left
                .rsplit_once("::")
                .or_else(|| left.rsplit_once('.'))
                .map_or(left, |(_, p)| p);
            if is_ident(parent) && is_ident(member) {
                let entry = (parent.to_lowercase(), member.to_lowercase());
                if !out.contains(&entry) {
                    out.push(entry);
                    if out.len() >= 6 {
                        break;
                    }
                }
            }
        }
    }
    out
}

/// The pieces of a query that splitting it into words would lose, lower-cased:
/// the names "C++", "C#" and ".NET", and the whole of each piece of a query with
/// no words to search for, such as "->" or "p->y".
fn literals(query: &str, wordless: bool) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let pieces = query.split(|c: char| c.is_whitespace() || "(),;\"'`".contains(c));
    for piece in pieces {
        if piece.len() < 2 || piece.len() > MAX_LITERAL_BYTES {
            continue;
        }
        let mut piece = piece.to_lowercase();
        if piece.contains(char::is_alphanumeric) {
            // The punctuation of the sentence around it.
            piece.truncate(piece.trim_end_matches(['.', '!', '?']).len());
            if piece.ends_with(':') && !piece.ends_with("::") {
                piece.pop();
            }
        }
        // "C/C++" and "C#-style" name a language beside other words.
        let names = piece
            .split(['/', '-'])
            .filter(|part| is_language_name(part));
        for literal in wordless.then_some(piece.as_str()).into_iter().chain(names) {
            let new = !found.iter().any(|f| f == literal);
            if literal.len() >= 2 && found.len() < MAX_LITERALS && new {
                found.push(literal.to_string());
            }
        }
        if found.len() == MAX_LITERALS {
            break;
        }
    }
    found
}

/// Whether a lower-cased piece is a name like "c++", "g++", "c#" or ".net".
fn is_language_name(piece: &str) -> bool {
    let name = piece.trim_end_matches(|c: char| c.is_ascii_digit());
    let letters = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphabetic());
    name == ".net"
        || name.strip_suffix("++").is_some_and(letters)
        || name
            .strip_suffix('#')
            .is_some_and(|text| text.len() == 1 && letters(text))
}

/// Where `literal` is written in `text` other than inside a longer name: "c++"
/// is not found in "rc++", nor ".net" in ".netloc".
fn literal_positions<'a>(text: &'a str, literal: &'a str) -> impl Iterator<Item = usize> + 'a {
    let in_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = text.as_bytes();
    let starts_word = literal.bytes().next().is_some_and(in_word);
    let dot_name = literal == ".net";
    text.match_indices(literal)
        .map(|(at, _)| at)
        .filter(move |&at| {
            let before = starts_word && at > 0 && in_word(bytes[at - 1]);
            let after = bytes.get(at + literal.len());
            let longer = dot_name && after.is_some_and(u8::is_ascii_alphabetic);
            !(before || longer)
        })
}

/// The part of a query that [`Indexer::search`] reads: all of it, unless it
/// holds more than [`MAX_QUERY_WORDS`] words, more than
/// [`MAX_DISTINCT_QUERY_WORDS`] different uncommon ones, or a word too long to
/// be a name.
pub fn limit_query(query: &str) -> Cow<'_, str> {
    let offset = |word: &str| word.as_ptr() as usize - query.as_ptr() as usize;
    let mut distinct = HashSet::new();
    let mut end = query.len();
    // The ends of words that are too long.
    let mut cuts = Vec::new();
    for (count, word) in query_words(query).enumerate() {
        let head = util::take_bytes(word, MAX_WORD_BYTES);
        let lower = head.to_lowercase();
        let counted = !is_stop_word(&lower) && !distinct.contains(&lower);
        if count == MAX_QUERY_WORDS || (counted && distinct.len() == MAX_DISTINCT_QUERY_WORDS) {
            end = offset(word);
            break;
        }
        if counted {
            distinct.insert(lower);
        }
        if head.len() < word.len() {
            cuts.push(offset(word) + head.len()..offset(word) + word.len());
        }
    }
    if end == query.len() && cuts.is_empty() {
        return Cow::Borrowed(query);
    }
    let mut kept = String::new();
    let mut from = 0;
    for cut in cuts {
        kept.push_str(&query[from..cut.start]);
        from = cut.end;
    }
    kept.push_str(&query[from..end]);
    kept.truncate(kept.trim_end().len());
    Cow::Owned(kept)
}

/// Turns a query into weighted terms and its meaningful words. Identifiers such
/// as handleSearch or index_project also contribute their parts at lower
/// weight, and plain English words are lightly stemmed.
fn build_terms(query: &str, extra_terms: &[WeightedTerm]) -> (Vec<Term>, Vec<String>) {
    let mut terms: Vec<Term> = Vec::new();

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
        let raw_lower = word.to_lowercase();
        let lower = if word.bytes().all(|b| b.is_ascii_lowercase()) {
            stem(&raw_lower)
        } else {
            raw_lower.clone()
        };
        add_term(&mut terms, &lower, &raw_lower, 1.0, true);
        let parts = identifier_parts(word);
        if let Some(compound) = compound(word, &parts) {
            if let Some(term) = terms.iter_mut().find(|t| t.text == lower) {
                term.compound = Some(compound);
            }
        }
        tokens.push(lower);
        if parts.len() > 1 {
            for part in &parts {
                if terms.len() >= MAX_QUERY_TERMS {
                    break;
                }
                if part.len() >= 3 && !is_stop_word(part) {
                    add_term(&mut terms, part, part, 0.5, false);
                }
            }
        }
    }
    // Beside words they only add to the score of the files that have them, so
    // that coverage is still measured over the words.
    let wordless = terms.is_empty();
    for text in literals(query, wordless) {
        let bloom = BloomQuery::for_lower(&text);
        terms.push(Term {
            text,
            weight: 1.0,
            primary: wordless,
            literal: true,
            variants: Vec::new(),
            bloom,
            compound: None,
        });
    }
    for term in extra_terms {
        let weight = if term.weight <= 0.0 { 0.3 } else { term.weight };
        let lower = term.text.trim().to_lowercase();
        add_term(&mut terms, &lower, &lower, weight, false);
    }
    (terms, tokens)
}

/// The spellings of a word made of several, unless it is a path or a member
/// access, whose pieces are names of their own.
fn compound(word: &str, parts: &[String]) -> Option<Compound> {
    if parts.len() < 2 || word.contains(['.', '/']) {
        return None;
    }
    let first = parts[0].clone();
    let first_bloom = BloomQuery::for_lower(&first);
    let spellings = [parts.join("_"), parts.join("-"), parts.concat()];
    let spelling_blooms = [
        BloomQuery::for_lower(&spellings[0]),
        BloomQuery::for_lower(&spellings[1]),
        BloomQuery::for_lower(&spellings[2]),
    ];
    Some(Compound {
        squashed: parts.concat(),
        first,
        first_bloom,
        spellings,
        spelling_blooms,
    })
}

/// A path without its extension, squashed, and where the file's name starts.
fn squashed_stem(path: &str) -> (String, usize) {
    let stem = path.strip_suffix(util::ext(path)).unwrap_or(path);
    let (directories, name) = stem.rsplit_once('/').unwrap_or(("", stem));
    let mut squashed = squash(directories);
    let at = squashed.len();
    squashed.push_str(&squash(name));
    (squashed, at)
}

/// Whether a script has been packed onto a few long lines, as a build does.
fn is_minified(path: &str, content: &str) -> bool {
    if !matches!(util::ext(path), ".js" | ".mjs" | ".cjs") {
        return false;
    }
    let long_lines = || content.len() / (content.matches('\n').count() + 1) > MINIFIED_LINE_BYTES;
    util::base(path).contains(".min.") || (content.len() > MINIFIED_MIN_BYTES && long_lines())
}

/// Whether a script is in a directory of files that a site serves as they are.
fn is_asset(path: &str) -> bool {
    matches!(util::ext(path), ".js" | ".mjs" | ".cjs")
        && path
            .rsplit('/')
            .skip(1)
            .any(|directory| matches!(directory, "public" | "static" | "_static" | "assets"))
}

/// Keeps ".", "-", and "/" inside words (file.go, kebab-case, a/b) but drops
/// them at the ends, so "limiter." still finds "limiter".
fn split_query(query: &str) -> Vec<&str> {
    query_words(query).collect()
}

/// The words of [`split_query`], one at a time.
fn query_words(query: &str) -> impl Iterator<Item = &str> {
    query
        .split(|c| !is_letter_or_digit(c) && !matches!(c, '_' | '.' | '-' | '/'))
        .map(|word| word.trim_matches(['.', '-', '/']))
        .filter(|word| !word.is_empty())
}

/// Splits camelCase, PascalCase, snake_case, and kebab-case into lower-case
/// parts.
pub(super) fn identifier_parts(token: &str) -> Vec<String> {
    part_slices(token).map(str::to_lowercase).collect()
}

/// The parts of [`identifier_parts`], as written.
fn part_slices(token: &str) -> impl Iterator<Item = &str> {
    token
        .split(|c| !is_letter_or_digit(c))
        .flat_map(camel_words)
}

/// Splits a run of letters and digits before each capital that starts a word.
fn camel_words(mut word: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let mut chars = word.char_indices().peekable();
        let (_, mut previous) = chars.next()?;
        let mut end = word.len();
        while let Some((at, c)) = chars.next() {
            if is_upper(c)
                && (is_lower(previous)
                    || (is_upper(previous)
                        && chars.peek().is_some_and(|&(_, next)| is_lower(next))))
            {
                end = at;
                break;
            }
            previous = c;
        }
        let (part, rest) = word.split_at(end);
        word = rest;
        Some(part)
    })
}

/// Whether an identifier part of `name`, or its stem, is the lower-case `term`.
fn has_part(name: &str, term: &str) -> bool {
    part_slices(name).any(|part| {
        if part.is_ascii() {
            // A stem is at most four letters shorter than its word (e.g. "running" -> "run").
            if !(term.len()..=term.len() + 4).contains(&part.len()) {
                return false;
            }
            if part.eq_ignore_ascii_case(term) {
                return true;
            }
        }
        let part = part.to_lowercase();
        part == term || stem(&part) == term
    })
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

/// Removes a doubled final consonant left by stripping `-ed` or `-ing`
/// (e.g. `dropp` -> `drop`, `runn` -> `run`, `committ` -> `commit`), while
/// leaving natural double-letter roots (`call`, `pass`, `add`, `miss`) alone.
fn undouble(base: &str) -> &str {
    let bytes = base.as_bytes();
    if bytes.len() >= 4 {
        let last = bytes[bytes.len() - 1];
        let prev = bytes[bytes.len() - 2];
        let before = bytes[bytes.len() - 3];
        if last == prev
            && matches!(last, b'b' | b'g' | b'm' | b'n' | b'p' | b'r' | b't')
            && is_ascii_vowel(before)
        {
            return &base[..base.len() - 1];
        }
    }
    base
}

/// Removes common English suffixes so that "sessions", "persisted", "dropped",
/// and "indexing" also match "session", "persist", "drop", and "index".
/// Matching is by substring, so a stem still matches the original word.
pub(super) fn stem(word: &str) -> String {
    let cut = |length: usize| word[..word.len() - length].to_string();
    let ends = |suffixes: &[&str]| suffixes.iter().any(|s| word.ends_with(s));
    if word.len() > 4 && (word.ends_with("ies") || word.ends_with("ied")) {
        cut(3) + "y"
    } else if word.len() > 4 && ends(&["shes", "ches", "xes", "sses", "zes"]) {
        cut(2)
    } else if word.len() > 6 && word.ends_with("ing") {
        undouble(&word[..word.len() - 3]).to_string()
    } else if word.len() > 5 && word.ends_with("ed") {
        undouble(&word[..word.len() - 2]).to_string()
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

/// `text` is the file's lower-cased content, or empty when no content check is
/// needed.
fn score_term(prepared: &PreparedFile, text: &str, term: &Term) -> TermHit {
    if term.literal {
        return score_literal(prepared, text, term);
    }
    let compound = term.compound.as_ref();
    let term_text = term.text.as_str();
    let variants = &term.variants;
    let mut hit = TermHit::default();
    let name = util::base(&prepared.lower_path);
    let stem = name.strip_suffix(util::ext(name)).unwrap_or(name);
    hit.path_score = if stem == term_text {
        4.0
    } else if stem.contains(term_text) {
        2.5
    } else if prepared.lower_path.contains(term_text) {
        1.0
    } else {
        0.0
    };
    if hit.path_score == 0.0 && !variants.is_empty() {
        for (variant, _) in variants {
            let v_score = if stem == variant.as_str() {
                3.6
            } else if stem.contains(variant.as_str()) {
                2.2
            } else if prepared.lower_path.contains(variant.as_str()) {
                0.9
            } else {
                0.0
            };
            hit.path_score = hit.path_score.max(v_score);
        }
    }
    if let Some(compound) = compound {
        hit.path_score = hit.path_score.max(compound_path_score(prepared, compound));
    }
    // An ASCII name spells out its parts and their stems, except for irregular
    // variants (e.g. `entries` <-> `entry`, `rename` <-> `renam`).
    let scan_symbols = !prepared.symbols.is_empty()
        && (!prepared.ascii_symbols
            || prepared.names.contains(term_text)
            || variants.iter().any(|(v, _)| prepared.names.contains(v))
            || compound.is_some_and(|c| prepared.names.contains(&c.squashed)));
    if scan_symbols {
        for (symbol, lower, squashed) in prepared.symbols() {
            let mut score: f64 =
                if lower == term_text || compound.is_some_and(|c| squashed == c.squashed) {
                    3.0
                } else {
                    let contains = lower.contains(term_text);
                    let may_be_part = contains
                        || variants.iter().any(|(v, _)| lower.contains(v))
                        || !symbol.name.is_ascii();
                    if may_be_part && has_part(&symbol.name, term_text) {
                        if lower.starts_with(term_text) {
                            2.0
                        } else {
                            1.5
                        }
                    } else if contains {
                        // Inside a word, like "log" in "Catalog": weak evidence.
                        0.4
                    } else {
                        0.0
                    }
                };
            if score < 1.35 && !variants.is_empty() {
                for (variant, _) in variants {
                    let v = variant.as_str();
                    let v_score = if lower == v {
                        2.7
                    } else if lower.contains(v) && has_part(&symbol.name, v) {
                        if lower.starts_with(v) {
                            1.8
                        } else {
                            1.35
                        }
                    } else if lower.contains(v) {
                        0.35
                    } else {
                        0.0
                    };
                    score = score.max(v_score);
                }
            }
            if score > hit.symbol_score {
                hit.symbol_score = score;
                hit.named_symbol = !symbol.name.is_empty();
            }
        }
        hit.symbol_score *= symbol_density(prepared.symbols.len());
    }
    if !text.is_empty() {
        if let Some(compound) =
            compound.filter(|c| c.first_bloom.matches(&prepared.bloom) && text.contains(&c.first))
        {
            // The word as written is one of these spellings.
            let found: f64 = compound
                .spellings
                .iter()
                .zip(&compound.spelling_blooms)
                .filter(|(_, bloom)| bloom.matches(&prepared.bloom))
                .map(|(spelling, _)| count_in_content(prepared, text, spelling))
                .sum();
            hit.content_count = found.min(50.0);
        } else {
            let mut count = if term_text.len() >= 2 && term.bloom.matches(&prepared.bloom) {
                count_in_content(prepared, text, term_text)
            } else {
                0.0
            };
            for (variant, bloom) in variants {
                if count >= 50.0 {
                    break;
                }
                if variant.contains(term_text) || !bloom.matches(&prepared.bloom) {
                    continue;
                }
                let v_count = count_in_content(prepared, text, variant) * 0.9;
                if term_text.contains(variant.as_str()) {
                    count = count.max(v_count);
                } else {
                    count += v_count;
                }
            }
            hit.content_count = count.min(50.0);
        }
    }
    hit
}

fn compound_path_score(prepared: &PreparedFile, compound: &Compound) -> f64 {
    let (path, at) = &prepared.squashed_stem;
    let name = &path[*at..];
    if name == compound.squashed {
        4.0
    } else if name.contains(&compound.squashed) {
        2.5
    } else if path.contains(&compound.squashed) {
        1.0
    } else {
        0.0
    }
}

/// As [`score_term`], for code that has no parts or stem to match.
fn score_literal(prepared: &PreparedFile, text: &str, term: &Term) -> TermHit {
    let literal = term.text.as_str();
    let written = |name: &str| literal_positions(name, literal).next().is_some();
    let mut hit = TermHit {
        path_score: if written(&prepared.lower_path) {
            1.0
        } else {
            0.0
        },
        content_count: if !text.is_empty() && term.bloom.matches(&prepared.bloom) {
            literal_positions(text, literal).take(50).count() as f64
        } else {
            0.0
        },
        ..TermHit::default()
    };
    if !prepared.symbols.is_empty() && prepared.names.contains(literal) {
        for (symbol, lower, _) in prepared.symbols() {
            let score = if lower == literal {
                3.0
            } else if written(lower) {
                1.5
            } else {
                0.0
            };
            if score > hit.symbol_score {
                hit.symbol_score = score;
                hit.named_symbol = !symbol.name.is_empty();
            }
        }
        hit.symbol_score *= symbol_density(prepared.symbols.len());
    }
    hit
}

/// The first 50 occurrences of `term`, each worth 1 where it starts a word or a
/// part of an identifier.
fn count_in_content(prepared: &PreparedFile, text: &str, term: &str) -> f64 {
    // Only then are positions in the lower-cased text those in the file, whose
    // capitals show where the parts of an identifier start.
    let original = prepared
        .ascii_case
        .then(|| prepared.file.content.as_bytes());
    let bytes = text.as_bytes();
    text.match_indices(term)
        .take(50)
        .map(|(at, _)| {
            let starts_word = at == 0
                || !bytes[at - 1].is_ascii_alphanumeric()
                || original.is_some_and(|original| {
                    original[at].is_ascii_uppercase() && original[at - 1].is_ascii_lowercase()
                });
            if starts_word {
                1.0
            } else {
                MID_WORD_WEIGHT
            }
        })
        .sum()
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
fn best_symbol<'a>(
    prepared: &'a PreparedFile,
    terms: &[Term],
    qualified: &[(String, String)],
) -> Option<&'a Symbol> {
    // Squashed, "c++" would be any name with a "c".
    let texts: Vec<String> = terms
        .iter()
        .map(|t| {
            if t.literal {
                String::new()
            } else {
                squash(&t.text)
            }
        })
        .collect();
    let mut best = None;
    let mut best_score = 0.0;
    for (symbol, _, name) in prepared.symbols() {
        let mut score = 0.0;
        for (parent, member) in qualified {
            if symbol.parent.eq_ignore_ascii_case(parent)
                && symbol.name.eq_ignore_ascii_case(member)
            {
                score += 4.0;
            }
        }
        for (term, text) in terms.iter().zip(&texts) {
            if text.is_empty() {
                continue;
            }
            if name.contains(text) {
                score += term.weight;
                if name == text.as_str() {
                    score += 1.0;
                }
            } else if term.variants.iter().any(|(v, _)| name.contains(v)) {
                score += term.weight * 0.9;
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

fn phrase_bonus(prepared: &PreparedFile, quotes_phrase: bool, pairs: &[String]) -> f64 {
    if pairs.is_empty() {
        return 0.0;
    }
    let mut bonus = 0.0;
    if quotes_phrase {
        bonus += 3.0;
    }
    for pair in pairs {
        if prepared.symbols().any(|(_, _, name)| name.contains(pair)) {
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
    quoted: &[&str],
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
            let found = if term.literal {
                literal_positions(&lower, &term.text).next().is_some()
            } else if let Some(compound) = &term.compound {
                compound.spellings.iter().any(|s| lower.contains(s))
            } else {
                lower.contains(&term.text) || term.variants.iter().any(|(v, _)| lower.contains(v))
            };
            if found {
                score += term.weight;
            }
        }
        if score == 0.0 {
            continue;
        }
        if definitions.contains(&(index + 1)) {
            score += 0.5;
        }
        let is_exact = (!exact.is_empty() && lower.contains(exact))
            || quoted.iter().any(|q| lower.contains(q));
        found.push(Candidate {
            line: index + 1,
            score,
            text,
            exact: is_exact,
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
        want make fix add change update implement using use used also am been being both but did \
        done each either had has have if may might more most must neither no nor not now only onto \
        other out over per should so some still such than them then these they those too under \
        until up via was were while whose yet";
    STOP_WORDS.split_ascii_whitespace().any(|w| w == word)
}
