//! Assembles the most relevant code for a task into one token-budgeted block of
//! text that an AI assistant can read in a single call.

#[cfg(test)]
mod tests;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{bail, Result};

use crate::indexer::{
    enclosing_symbol, estimate_tokens, Indexer, LineMatch, SearchOptions, SearchResult,
    WeightedTerm,
};
use crate::model::{FileSnapshot, Symbol};
use crate::parser::is_test_path;
use crate::util;

pub const DEFAULT_BUDGET: usize = 8000;
pub const MAX_BUDGET: usize = 100_000;
pub const DEFAULT_MAX_FILES: usize = 12;

/// Covers the "~N of M tokens used" line.
const STATUS_RESERVE: usize = 40;
// Caps on per-file and summary lists, which would otherwise dwarf the code.
const MAX_REASONS: usize = 3;
const MAX_IMPORTS: usize = 5;
const MAX_OMITTED: usize = 10;
const MAX_TASK_CHARS: usize = 200;
const EXCERPT_RADIUS: usize = 12;
const MAX_OUTLINE_SYMBOLS: usize = 60;
const MIN_EXCERPT: usize = 150;
/// The longest symbol an excerpt window grows to cover.
const MAX_SYMBOL_SNAP: usize = 80;

/// The task to assemble context for.
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub task: String,
    /// A file the task is centered on: always included first, and its imports
    /// and importers are boosted.
    pub anchor: String,
    pub scope: String,
    pub exclude_tests: bool,
    /// Tokens of rendered text; 0 means [`DEFAULT_BUDGET`].
    pub budget: usize,
    /// 0 means [`DEFAULT_MAX_FILES`].
    pub max_files: usize,
    pub extra_terms: Vec<WeightedTerm>,
}

/// How much of a file was included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Full,
    Excerpt,
    Outline,
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Mode::Full => "full",
            Mode::Excerpt => "excerpt",
            Mode::Outline => "outline",
        })
    }
}

/// One file in the assembled context.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub path: String,
    pub reason: String,
    pub mode: Mode,
    pub tokens: usize,
    pub body: String,
    /// The language of the code fence.
    pub lang: &'static str,
    /// The other included files this one imports.
    pub depends_on: Vec<String>,
}

/// The assembled context.
#[derive(Clone, Debug, Default)]
pub struct TaskContext {
    /// The heading; a caller may replace it before rendering.
    pub task: String,
    pub budget: usize,
    /// Tokens of the rendered text.
    pub used: usize,
    pub entries: Vec<Entry>,
    /// Relevant files that did not fit.
    pub omitted: Vec<String>,
    pub candidates: usize,
}

struct Candidate {
    file: Arc<FileSnapshot>,
    score: f64,
    reason: String,
    hit: Option<SearchResult>,
}

/// Ranks files for the task and packs them into the budget: full content for
/// the best matches while it fits, excerpts around the matching lines (snapped
/// to symbol boundaries) for larger files, and outlines of signatures after
/// that. Fails for a scope or anchor outside the project, or an anchor that is
/// not indexed.
pub fn build(index: &Indexer, request: &Request) -> Result<TaskContext> {
    let budget = match request.budget {
        0 => DEFAULT_BUDGET,
        budget => budget.min(MAX_BUDGET),
    };
    let max_files = match request.max_files {
        0 => DEFAULT_MAX_FILES,
        files => files,
    };
    let mut context = TaskContext {
        task: request.task.clone(),
        budget,
        ..TaskContext::default()
    };

    let candidates = rank(index, request, max_files.saturating_mul(3))?;
    context.candidates = candidates.len();

    // The budget covers the whole rendered text, not just the code.
    let reserved =
        estimate_tokens(&render_title(&context.task)) + STATUS_RESERVE + omitted_token_cap(budget);
    let mut remaining = budget.saturating_sub(reserved);
    // One large file's excerpts may not crowd out every other file.
    let excerpt_cap = (budget * 2 / 5).max(MIN_EXCERPT * 2);
    for item in &candidates {
        let overhead = entry_overhead(item);
        let entry = (context.entries.len() < max_files)
            .then(|| pack(item, remaining.saturating_sub(overhead), excerpt_cap))
            .flatten();
        match entry {
            Some(entry) => {
                remaining = remaining.saturating_sub(entry.tokens + overhead);
                context.entries.push(entry);
            }
            None => context.omitted.push(item.file.path.clone()),
        }
    }

    link_entries(index, &mut context.entries);
    // The estimates above are upper bounds; this guarantees the limit.
    loop {
        context.used = budget;
        context.used = estimate_tokens(&render(&context));
        if context.used <= budget {
            break;
        }
        let Some(last) = context.entries.pop() else {
            break;
        };
        context.omitted.insert(0, last.path);
        link_entries(index, &mut context.entries);
    }
    Ok(context)
}

/// Records the local imports between included entries.
fn link_entries(index: &Indexer, entries: &mut [Entry]) {
    let included: HashSet<String> = entries.iter().map(|e| e.path.clone()).collect();
    for entry in entries {
        entry.depends_on.clear();
        let Some(file) = index.get_file_info(&entry.path) else {
            continue;
        };
        entry.depends_on = file
            .resolved_imports
            .iter()
            .filter(|&dep| included.contains(dep) && *dep != entry.path)
            .cloned()
            .collect();
        entry.depends_on.sort();
    }
}

/// Bounds the tokens a file costs beyond its body: its summary line, with the
/// longest import list it could get, and its heading and fence.
fn entry_overhead(item: &Candidate) -> usize {
    let mut longest = item.file.resolved_imports.clone();
    longest.sort_by_key(|path| Reverse(path.len()));
    let entry = Entry {
        path: item.file.path.clone(),
        reason: cap_reason(&item.reason),
        mode: Mode::Outline,
        tokens: MAX_BUDGET,
        lang: fence_language(&item.file.path),
        depends_on: longest,
        ..Entry::default()
    };
    estimate_tokens(&entry_line(99, &entry)) + estimate_tokens(&entry_section(&entry))
}

fn cap_reason(reason: &str) -> String {
    let parts: Vec<&str> = reason.split("; ").take(MAX_REASONS).collect();
    parts.join("; ")
}

/// The candidates collected so far, one per file.
struct Candidates<'a> {
    index: &'a Indexer,
    scope: String,
    exclude_tests: bool,
    /// In the order they were first seen.
    found: Vec<Candidate>,
    by_path: HashMap<String, usize>,
}

impl Candidates<'_> {
    /// Adds to a file's score. `force` overrides the scope and test filters.
    fn add(
        &mut self,
        path: &str,
        score: f64,
        reason: &str,
        hit: Option<&SearchResult>,
        force: bool,
    ) {
        if !force {
            let in_scope = self.scope.is_empty()
                || path == self.scope
                || path
                    .strip_prefix(&self.scope)
                    .is_some_and(|rest| rest.starts_with('/'));
            if !in_scope || (self.exclude_tests && is_test_path(path)) {
                return;
            }
        }
        if let Some(&at) = self.by_path.get(path) {
            let existing = &mut self.found[at];
            existing.score += score;
            if existing.hit.is_none() {
                existing.hit = hit.cloned();
            }
            if !existing.reason.contains(reason) {
                existing.reason.push_str("; ");
                existing.reason.push_str(reason);
            }
            return;
        }
        let Some(file) = self.index.get_file_info(path) else {
            return;
        };
        self.by_path.insert(path.to_string(), self.found.len());
        self.found.push(Candidate {
            file,
            score,
            reason: reason.to_string(),
            hit: hit.cloned(),
        });
    }
}

fn rank(index: &Indexer, request: &Request, limit: usize) -> Result<Vec<Candidate>> {
    let mut scope = String::new();
    if !request.scope.trim().is_empty() {
        let resolved = index.resolve_path(&request.scope)?;
        if resolved != "." {
            scope = resolved;
        }
    }

    let hits = if request.task.trim().is_empty() {
        Vec::new()
    } else {
        index.search(&SearchOptions {
            query: request.task.clone(),
            scope: request.scope.clone(),
            limit,
            extra_terms: request.extra_terms.clone(),
            max_lines: 6,
            ..SearchOptions::default()
        })
    };
    let top = hits
        .first()
        .map(|hit| hit.score)
        .filter(|&score| score > 0.0)
        .unwrap_or(1.0);
    let mut candidates = Candidates {
        index,
        scope,
        exclude_tests: request.exclude_tests,
        found: Vec::new(),
        by_path: HashMap::new(),
    };

    for hit in &hits {
        let terms: Vec<&str> = hit.terms.iter().take(4).map(String::as_str).collect();
        let reason = format!("matches {}", terms.join(", "));
        candidates.add(&hit.file_path, hit.score, &reason, Some(hit), false);
    }

    // One hop from the best hits pulls in local dependencies and callers that
    // may not repeat the words of the task.
    for hit in hits.iter().take(3) {
        if request.exclude_tests && is_test_path(&hit.file_path) {
            continue;
        }
        for related in index.get_related(&hit.file_path, 1, "both") {
            // A dependent imports the hit; a dependency is imported by it.
            let relation = if related.kind == "dependent" {
                "imports"
            } else {
                "dependency of"
            };
            let reason = format!("{relation} {}", hit.file_path);
            candidates.add(&related.file_path, hit.score * 0.35, &reason, None, false);
        }
    }

    if !request.anchor.trim().is_empty() {
        let anchor = index.resolve_path(&request.anchor)?;
        if index.get_file_info(&anchor).is_none() {
            bail!("anchor file is not indexed: {}", request.anchor);
        }
        candidates.add(&anchor, top * 3.0 + 10.0, "anchor file", None, true);
        for related in index.get_related(&anchor, 1, "both") {
            let reason = if related.kind == "dependent" {
                "imports the anchor file"
            } else {
                "imported by the anchor file"
            };
            candidates.add(&related.file_path, top * 0.6, reason, None, false);
        }
    }

    let mut found = candidates.found;
    found.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.file.path.cmp(&b.file.path))
    });
    found.truncate(limit);
    Ok(found)
}

/// Fits one file's body into the available tokens.
fn pack(item: &Candidate, available: usize, excerpt_cap: usize) -> Option<Entry> {
    if available == 0 {
        return None;
    }
    let entry = |mode: Mode, body: String, tokens: usize| Entry {
        path: item.file.path.clone(),
        reason: cap_reason(&item.reason),
        mode,
        tokens,
        body,
        lang: fence_language(&item.file.path),
        depends_on: Vec::new(),
    };
    let content = item.file.content.trim_end_matches('\n');
    let tokens = estimate_tokens(content);
    if tokens <= available {
        return Some(entry(Mode::Full, content.to_string(), tokens));
    }
    let excerpt_budget = available.min(excerpt_cap);
    let matches = item.hit.as_ref().map_or(&[][..], |hit| &hit.lines);
    if excerpt_budget >= MIN_EXCERPT && !matches.is_empty() {
        let excerpt = build_excerpt(&item.file, content, matches, excerpt_budget);
        if !excerpt.is_empty() {
            let tokens = estimate_tokens(&excerpt);
            return Some(entry(Mode::Excerpt, excerpt, tokens));
        }
    }
    let outline = build_outline(&item.file);
    let tokens = estimate_tokens(&outline);
    (!outline.is_empty() && tokens <= available).then(|| entry(Mode::Outline, outline, tokens))
}

/// Lines `start..=end` (0-based) of an excerpt.
struct Window {
    start: usize,
    end: usize,
    /// The best matching line inside the window.
    matched: usize,
    /// The position of that line among the matches.
    rank: usize,
    label: String,
}

impl Window {
    fn render(&self, lines: &[&str], start: usize, end: usize) -> String {
        let mut block = format!("// ... lines {}-{}", start + 1, end + 1);
        if !self.label.is_empty() {
            block.push_str(&format!(" ({})", self.label));
        }
        block.push('\n');
        for line in &lines[start..=end] {
            block.push_str(line);
            block.push('\n');
        }
        block
    }
}

/// The window around a match: its whole symbol when that is short enough.
fn window(
    file: &FileSnapshot,
    line_count: usize,
    matched: &LineMatch,
    rank: usize,
) -> Option<Window> {
    let at = matched
        .line
        .checked_sub(1)
        .filter(|&line| line < line_count)?;
    let mut start = at.saturating_sub(EXCERPT_RADIUS);
    let mut end = at + EXCERPT_RADIUS;
    let mut label = String::new();
    if let Some(symbol) = enclosing_symbol(file, matched.line) {
        let first = symbol.location.line.saturating_sub(1);
        let last = symbol.location.end_line.saturating_sub(1).max(first);
        if last - first < MAX_SYMBOL_SNAP {
            // Include the two lines above, usually its documentation.
            start = first.saturating_sub(2);
            end = last;
        }
        label = format!("{} {}", symbol.kind, symbol.qualified_name());
    }
    Some(Window {
        start,
        end: end.min(line_count - 1),
        matched: at,
        rank,
        label,
    })
}

/// Windows around the matching lines, merged where they overlap and filled in
/// match order (best first), narrowing to the lines around the match when a
/// whole window does not fit. A short file header is added only if room
/// remains, so an excerpt never consists of the header alone.
fn build_excerpt(
    file: &FileSnapshot,
    content: &str,
    matches: &[LineMatch],
    budget: usize,
) -> String {
    let lines: Vec<&str> = content.split('\n').collect();
    let mut windows: Vec<Window> = matches
        .iter()
        .enumerate()
        .filter_map(|(rank, matched)| window(file, lines.len(), matched, rank))
        .collect();
    windows.sort_by_key(|w| w.start);
    let mut merged: Vec<Window> = Vec::with_capacity(windows.len());
    for current in windows {
        match merged.last_mut() {
            Some(last) if current.start <= last.end + 1 => {
                last.end = last.end.max(current.end);
                if current.rank < last.rank {
                    (last.rank, last.matched) = (current.rank, current.matched);
                }
                if last.label.is_empty() {
                    last.label = current.label;
                }
            }
            _ => merged.push(current),
        }
    }

    let mut order: Vec<usize> = (0..merged.len()).collect();
    order.sort_by_key(|&index| merged[index].rank);
    let mut blocks = vec![String::new(); merged.len()];
    let mut used = 0;
    for index in order {
        let w = &merged[index];
        let fits = |start: usize, end: usize| {
            used + estimate_tokens(&w.render(&lines, start, end)) <= budget
        };
        let (mut start, mut end) = (w.start, w.end);
        if !fits(start, end) {
            (start, end) = (w.matched, w.matched);
            if !fits(start, end) {
                continue;
            }
            while end - start < EXCERPT_RADIUS * 2 {
                let mut grown = false;
                if end < w.end && fits(start, end + 1) {
                    end += 1;
                    grown = true;
                }
                if start > w.start && fits(start - 1, end) {
                    start -= 1;
                    grown = true;
                }
                if !grown {
                    break;
                }
            }
        }
        blocks[index] = w.render(&lines, start, end);
        used += estimate_tokens(&blocks[index]);
    }
    let mut body = blocks.concat();

    // The package and imports, if the first window is further down the file.
    if !body.is_empty() && merged.first().is_some_and(|w| w.start > 15) {
        let mut header_end = 11;
        if let Some(first) = file.symbols.first() {
            let line = first.location.line;
            if line > 2 && line - 2 < header_end {
                header_end = line - 2;
            }
        }
        header_end = header_end.min(lines.len() - 1);
        let mut header = format!("// ... lines 1-{} (header)\n", header_end + 1);
        for line in &lines[..=header_end] {
            header.push_str(line);
            header.push('\n');
        }
        // Only spend tokens on it if plenty of room remains for the matches.
        let tokens = estimate_tokens(&header);
        if tokens < budget / 4 && used + tokens <= budget {
            body.insert_str(0, &header);
        }
    }
    body.truncate(body.trim_end_matches('\n').len());
    body
}

/// The signatures of a file that is too large to include.
fn build_outline(file: &FileSnapshot) -> String {
    if file.symbols.is_empty() {
        return String::new();
    }
    let mut out = String::from("// outline (file too large to include)\n");
    for (index, symbol) in file.symbols.iter().enumerate() {
        if index >= MAX_OUTLINE_SYMBOLS {
            let more = file.symbols.len() - MAX_OUTLINE_SYMBOLS;
            out.push_str(&format!("// ... {more} more symbols\n"));
            break;
        }
        out.push_str(&format!("// {}: {}\n", line_range(symbol), label(symbol)));
    }
    out.truncate(out.trim_end_matches('\n').len());
    out
}

fn line_range(symbol: &Symbol) -> String {
    let location = &symbol.location;
    if location.end_line > location.line {
        format!("L{}-{}", location.line, location.end_line)
    } else {
        format!("L{}", location.line)
    }
}

fn label(symbol: &Symbol) -> String {
    if symbol.signature.is_empty() {
        format!("{} {}", symbol.kind, symbol.qualified_name())
    } else {
        symbol.signature.clone()
    }
}

/// Formats the context as Markdown.
pub fn render(context: &TaskContext) -> String {
    let mut out = render_title(&context.task);
    if context.entries.is_empty() {
        out.push_str("No relevant indexed files were found. Try different keywords or pass an anchor file_path.\n");
        return out;
    }
    let count = |mode: Mode| context.entries.iter().filter(|e| e.mode == mode).count();
    out.push_str(&format!(
        "~{} of {} tokens used: {} full, {} excerpts, {} outlines",
        context.used,
        context.budget,
        count(Mode::Full),
        count(Mode::Excerpt),
        count(Mode::Outline)
    ));
    if !context.omitted.is_empty() {
        let omitted = context.omitted.len();
        out.push_str(&format!("; {omitted} more candidates omitted"));
    }
    out.push_str(".\n\n");
    for (index, entry) in context.entries.iter().enumerate() {
        out.push_str(&entry_line(index + 1, entry));
    }
    out.push_str(&omitted_line(
        &context.omitted,
        omitted_token_cap(context.budget),
    ));
    for entry in &context.entries {
        out.push_str(&entry_section(entry));
    }
    out
}

fn render_title(task: &str) -> String {
    let head = util::take_chars(task, MAX_TASK_CHARS);
    let ellipsis = if head.len() < task.len() { "…" } else { "" };
    format!("# Context for: {head}{ellipsis}\n\n")
}

fn entry_line(number: usize, entry: &Entry) -> String {
    let mut line = format!(
        "{number}. {} ({}, ~{} tokens) - {}",
        entry.path, entry.mode, entry.tokens, entry.reason
    );
    let imports = &entry.depends_on;
    if !imports.is_empty() {
        let shown = imports.len().min(MAX_IMPORTS);
        line.push_str(&format!(" [imports: {}", imports[..shown].join(", ")));
        if imports.len() > shown {
            line.push_str(&format!(", +{} more", imports.len() - shown));
        }
        line.push(']');
    }
    line.push('\n');
    line
}

fn entry_section(entry: &Entry) -> String {
    format!(
        "\n## {}\n\n```{}\n{}\n```\n",
        entry.path, entry.lang, entry.body
    )
}

fn omitted_token_cap(budget: usize) -> usize {
    (budget / 20).max(40)
}

/// Names the first omitted candidates that fit in `max_tokens`.
fn omitted_line(omitted: &[String], max_tokens: usize) -> String {
    let mut line = String::new();
    for count in 1..=omitted.len().min(MAX_OMITTED) {
        let next = format!(
            "\nAlso relevant (not included): {}\n",
            omitted[..count].join(", ")
        );
        if estimate_tokens(&next) > max_tokens {
            break;
        }
        line = next;
    }
    line
}

fn fence_language(path: &str) -> &'static str {
    match util::ext(path).to_lowercase().as_str() {
        ".go" => "go",
        ".js" | ".mjs" | ".cjs" => "javascript",
        ".jsx" => "jsx",
        ".ts" | ".mts" | ".cts" => "typescript",
        ".tsx" => "tsx",
        ".vue" => "vue",
        ".svelte" => "svelte",
        ".py" => "python",
        ".rs" => "rust",
        ".java" => "java",
        ".c" | ".h" => "c",
        ".cc" | ".cpp" | ".cxx" | ".hpp" | ".hh" => "cpp",
        ".cs" => "csharp",
        ".rb" => "ruby",
        ".php" => "php",
        ".kt" | ".kts" => "kotlin",
        ".swift" => "swift",
        ".proto" => "protobuf",
        ".graphql" | ".gql" => "graphql",
        ".sql" => "sql",
        _ => "",
    }
}
