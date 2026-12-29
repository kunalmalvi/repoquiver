//! Assembles the most relevant code for a task into one token-budgeted block of
//! text that an AI assistant can read in a single call.

#[cfg(test)]
mod tests;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{bail, Result};

use crate::estimate::prefix_within;
use crate::indexer::{
    enclosing_symbol, estimate_tokens, Indexer, SearchOptions, SearchResult, WeightedTerm,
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
/// The budget is shared among the best files: one for about this many tokens,
/// and no fewer than [`MIN_SHARED_FILES`].
const FILE_SHARE: usize = 500;
const MIN_SHARED_FILES: usize = 3;
/// The best files that may grow into what the shares left unused.
const TOPPED_UP_FILES: usize = 3;
/// No share is smaller than this, and the files after those sharing the budget
/// get this much while any is left.
const MIN_SHARE: usize = 250;
/// What a dependency or dependent of a leading hit counts for, as a share of
/// that hit's score: enough to be listed, not enough to push out the files
/// that match the task.
const NEIGHBOR_WEIGHT: f64 = 0.2;
/// The matching lines of a file that excerpt windows are built around.
const MAX_EXCERPT_SEEDS: usize = 64;
/// The words of a task that excerpts are chosen by, the rarest ones. The bits
/// of a [`Matches`] mask.
const MAX_EXCERPT_TERMS: usize = 48;
/// With fewer tokens left than this, no further window is looked for.
const MIN_WINDOW: usize = 24;
/// How excerpt windows are chosen. A line that defines a symbol counts for
/// more; so does a window whose matches are close together; a word already
/// shown counts for less.
const DEFINITION_WEIGHT: f64 = 2.0;
const DENSITY_WEIGHT: f64 = 10.0;
const DENSITY_SMOOTHING: f64 = 20.0;
const SHOWN_WEIGHT: f64 = 0.3;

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
    /// Whether this is the file the request is centered on.
    anchor: bool,
}

/// Ranks files for the task and packs them into the budget, which the best ones
/// share: full content where a file fits its share, otherwise excerpts around
/// the lines matching the rarest words of the task (snapped to symbol
/// boundaries), or outlines of signatures. Fails for a scope or anchor outside the project, or an anchor that is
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
    let sharing = candidates
        .len()
        .min(max_files)
        .min((budget / FILE_SHARE).max(MIN_SHARED_FILES));
    // A file's share falls off with its place in the ranking.
    let weight = |at: usize| 1.0 / (at + 1) as f64;
    let total_weight: f64 = (0..sharing).map(weight).sum();
    // What is left for the code once the sharing files have their headings.
    let headings: usize = candidates[..sharing].iter().map(entry_overhead).sum();
    let to_share = remaining.saturating_sub(headings) as f64;
    // The candidate behind each entry.
    let mut packed = Vec::new();
    for (at, item) in candidates.iter().enumerate() {
        let overhead = entry_overhead(item);
        let available = remaining.saturating_sub(overhead);
        // Fixed shares, so that what one file leaves unused does not end up
        // with the worst of them.
        let share = if at < sharing {
            let share = (to_share * weight(at) / total_weight) as usize;
            share.clamp(MIN_SHARE, excerpt_cap.max(MIN_SHARE))
        } else {
            MIN_SHARE
        };
        // The anchor is what the task is about: whole whenever it fits.
        let whole = if item.anchor { available } else { share };
        let cap = if item.anchor { excerpt_cap } else { share };
        let entry = (context.entries.len() < max_files)
            .then(|| pack(item, available, whole, cap))
            .flatten();
        match entry {
            Some(entry) => {
                remaining = remaining.saturating_sub(entry.tokens + overhead);
                context.entries.push(entry);
                packed.push(item);
            }
            None => context.omitted.push(item.file.path.clone()),
        }
    }
    // What the shares left over goes to the best files that are not yet whole.
    for (entry, item) in context.entries.iter_mut().zip(packed).take(TOPPED_UP_FILES) {
        // Repacking is not free, and a few tokens would change little.
        if entry.mode == Mode::Full || remaining < MIN_EXCERPT {
            continue;
        }
        let room = entry.tokens + remaining;
        let cap = excerpt_cap.max(entry.tokens);
        if let Some(larger) = pack(item, room, room, cap) {
            if larger.tokens > entry.tokens && larger.mode != Mode::Outline {
                remaining = room - larger.tokens;
                *entry = larger;
            }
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
            anchor: false,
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
            rank_only: true,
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
            // The hits are in score order, so the first neighbor score is the
            // highest; matched files and repeat neighbors gain nothing more.
            let score = if candidates.by_path.contains_key(&related.file_path) {
                0.0
            } else {
                hit.score * NEIGHBOR_WEIGHT
            };
            candidates.add(&related.file_path, score, &reason, None, false);
        }
    }

    if !request.anchor.trim().is_empty() {
        let anchor = index.resolve_path(&request.anchor)?;
        if index.get_file_info(&anchor).is_none() {
            bail!("anchor file is not indexed: {}", request.anchor);
        }
        candidates.add(&anchor, top * 3.0 + 10.0, "anchor file", None, true);
        if let Some(&at) = candidates.by_path.get(&anchor) {
            candidates.found[at].anchor = true;
        }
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

/// Fits one file's body into `available` tokens: whole if that takes at most
/// `whole_up_to`, else excerpts of at most `excerpt_up_to`, else an outline.
fn pack(
    item: &Candidate,
    available: usize,
    whole_up_to: usize,
    excerpt_up_to: usize,
) -> Option<Entry> {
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
    // Stops reading as soon as the file is too large.
    let whole = available.min(whole_up_to);
    if prefix_within(content, whole) == content.len() {
        let tokens = estimate_tokens(content);
        return Some(entry(Mode::Full, content.to_string(), tokens));
    }
    let excerpt_budget = available.min(excerpt_up_to);
    if let Some(hit) = item.hit.as_ref().filter(|_| excerpt_budget >= MIN_EXCERPT) {
        let excerpt = build_excerpt(&item.file, content, hit, excerpt_budget);
        if !excerpt.is_empty() {
            let tokens = estimate_tokens(&excerpt);
            return Some(entry(Mode::Excerpt, excerpt, tokens));
        }
    }
    let outline = build_outline(&item.file);
    let tokens = estimate_tokens(&outline);
    (!outline.is_empty() && tokens <= available).then(|| entry(Mode::Outline, outline, tokens))
}

/// Lines `start..=end` (0-based) that could go into an excerpt: a short symbol,
/// or the lines around a match.
struct Window {
    start: usize,
    end: usize,
    /// The matching line it was built around.
    matched: usize,
    /// The query terms in it, by bit.
    terms: u64,
    /// The weight of its matching lines, for its size.
    density: f64,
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

/// The query terms of a file and where they are.
struct Matches {
    /// The weight of each term.
    weights: Vec<f64>,
    /// The terms on each line, by bit.
    lines: Vec<u64>,
    /// The 1-based lines that define a symbol.
    definitions: HashSet<usize>,
}

impl Matches {
    fn new(file: &FileSnapshot, content: &str, hit: &SearchResult) -> Matches {
        let mut terms: Vec<(&str, f64)> = hit
            .terms
            .iter()
            .map(String::as_str)
            .zip(hit.weights.iter().copied())
            .collect();
        // A long query keeps the words that say the most.
        terms.sort_by(|a, b| b.1.total_cmp(&a.1));
        terms.truncate(MAX_EXCERPT_TERMS);
        // Lower-casing ASCII alone is much faster, and enough for ASCII terms.
        let lower = if terms.iter().all(|term| term.0.is_ascii()) {
            content.to_ascii_lowercase()
        } else {
            content.to_lowercase()
        };
        Matches {
            lines: lines_with(&lower, &terms),
            weights: terms.iter().map(|term| term.1).collect(),
            definitions: file.symbols.iter().map(|s| s.location.line).collect(),
        }
    }

    /// The total weight of the terms in `mask`.
    fn weight(&self, mut mask: u64) -> f64 {
        let mut sum = 0.0;
        while mask != 0 {
            sum += self.weights[mask.trailing_zeros() as usize];
            mask &= mask - 1;
        }
        sum
    }

    fn line_weight(&self, at: usize) -> f64 {
        if self.lines[at] == 0 {
            return 0.0;
        }
        let weight = self.weight(self.lines[at]);
        if self.definitions.contains(&(at + 1)) {
            weight * DEFINITION_WEIGHT
        } else {
            weight
        }
    }

    /// The windows around the weightiest matching lines.
    fn windows(&self, file: &FileSnapshot) -> Vec<Window> {
        let last_line = self.lines.len() - 1;
        let weights: Vec<f64> = (0..=last_line).map(|at| self.line_weight(at)).collect();
        let mut seeds: Vec<usize> = (0..=last_line).filter(|&at| self.lines[at] != 0).collect();
        seeds.sort_by(|&a, &b| weights[b].total_cmp(&weights[a]).then(a.cmp(&b)));
        seeds.truncate(MAX_EXCERPT_SEEDS);

        let mut seen = HashSet::new();
        let mut windows = Vec::new();
        for at in seeds {
            let mut start = at.saturating_sub(EXCERPT_RADIUS);
            let mut end = (at + EXCERPT_RADIUS).min(last_line);
            let mut label = String::new();
            if let Some(symbol) = enclosing_symbol(file, at + 1) {
                let first = symbol.location.line.saturating_sub(1).min(last_line);
                let last = symbol.location.end_line.saturating_sub(1);
                let last = last.clamp(first, last_line);
                if last - first < MAX_SYMBOL_SNAP {
                    // Include the two lines above, usually its documentation.
                    (start, end) = (first.saturating_sub(2), last);
                }
                label = format!("{} {}", symbol.kind, symbol.qualified_name());
            }
            if !seen.insert((start, end)) {
                continue;
            }
            let terms = self.lines[start..=end].iter().fold(0, |all, &l| all | l);
            let total: f64 = weights[start..=end].iter().sum();
            windows.push(Window {
                start,
                end,
                matched: at,
                terms,
                density: total / ((end - start + 1) as f64 + DENSITY_SMOOTHING),
                label,
            });
        }
        windows
    }
}

/// Which of the terms, by bit, each line of `lower` has. One pass over the text
/// for all of them: excerpts are cut from many large files for one task.
fn lines_with(lower: &str, terms: &[(&str, f64)]) -> Vec<u64> {
    // The terms with each first and each second byte; terms have at least two.
    let mut first = [0u64; 256];
    let mut second = [0u64; 256];
    for (bit, (term, _)) in terms.iter().enumerate() {
        if let &[a, b, ..] = term.as_bytes() {
            first[usize::from(a)] |= 1 << bit;
            second[usize::from(b)] |= 1 << bit;
        }
    }
    let bytes = lower.as_bytes();
    let mut lines = vec![0];
    let mut line = 0;
    for (at, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' {
            lines.push(0);
            line += 1;
            continue;
        }
        let Some(&next) = bytes.get(at + 1) else {
            break;
        };
        let mut unseen = first[usize::from(byte)] & second[usize::from(next)] & !lines[line];
        while unseen != 0 {
            let bit = unseen.trailing_zeros() as usize;
            if bytes[at..].starts_with(terms[bit].0.as_bytes()) {
                lines[line] |= 1 << bit;
            }
            unseen &= unseen - 1;
        }
    }
    lines
}

/// Windows around the lines matching the task, chosen for the rare words they
/// add to those already shown and narrowed to the lines around the match when a
/// whole window does not fit. They are shown in file order, merged where they
/// overlap. A short file header is added only if room remains, so an excerpt
/// never consists of the header alone.
fn build_excerpt(file: &FileSnapshot, content: &str, hit: &SearchResult, budget: usize) -> String {
    let lines: Vec<&str> = content.split('\n').collect();
    let matches = Matches::new(file, content, hit);
    let mut windows = matches.windows(file);

    let mut chosen: Vec<(usize, usize, String)> = Vec::new();
    // The lines in a chosen window, which cost nothing more.
    let mut taken = vec![false; lines.len()];
    let mut shown = 0;
    let mut used = 0;
    while !windows.is_empty() && used + MIN_WINDOW <= budget {
        let value = |w: &Window| {
            matches.weight(w.terms & !shown)
                + SHOWN_WEIGHT * matches.weight(w.terms & shown)
                + DENSITY_WEIGHT * w.density
        };
        let mut best = 0;
        for at in 1..windows.len() {
            if value(&windows[at]) > value(&windows[best]) {
                best = at;
            }
        }
        let w = windows.remove(best);
        if taken[w.matched] {
            continue;
        }
        // Overlapping and adjoining windows are shown as one, so only new
        // lines are paid for, and a heading only for a window on its own.
        let cost = |start: usize, end: usize| {
            let joins =
                (start.saturating_sub(1)..=(end + 1).min(lines.len() - 1)).any(|line| taken[line]);
            if !joins {
                return estimate_tokens(&w.render(&lines, start, end));
            }
            let fresh: String = (start..=end)
                .filter(|&line| !taken[line])
                .flat_map(|line| [lines[line], "\n"])
                .collect();
            estimate_tokens(&fresh)
        };
        let fits = |start: usize, end: usize| used + cost(start, end) <= budget;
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
        used += cost(start, end);
        taken[start..=end].fill(true);
        shown |= matches.lines[start..=end].iter().fold(0, |all, &l| all | l);
        chosen.push((start, end, w.label));
    }

    chosen.sort_by_key(|&(start, end, _)| (start, end));
    let mut merged: Vec<Window> = Vec::with_capacity(chosen.len());
    for (start, end, label) in chosen {
        match merged.last_mut() {
            Some(last) if start <= last.end + 1 => {
                last.end = last.end.max(end);
                if last.label.is_empty() {
                    last.label = label;
                }
            }
            _ => merged.push(Window {
                start,
                end,
                matched: start,
                terms: 0,
                density: 0.0,
                label,
            }),
        }
    }
    let mut body: String = merged
        .iter()
        .map(|w| w.render(&lines, w.start, w.end))
        .collect();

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
