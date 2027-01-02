//! Assembles the most relevant code for a task into one token-budgeted block of
//! text that an AI assistant can read in a single call.

mod pairing;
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
/// A token count as wide as any expected, for measuring what an entry costs.
const MAX_BUDGET: usize = 100_000;
pub const DEFAULT_MAX_FILES: usize = 12;

/// Covers the "~N of M tokens used" line.
const STATUS_RESERVE: usize = 40;
// Caps on per-file and summary lists, which would otherwise dwarf the code.
const MAX_REASONS: usize = 3;
const MAX_IMPORTS: usize = 10;
/// The files named beside those included, one a line.
const MAX_NAMED: usize = 30;
/// The first of them that say which definition matched.
const NAMED_HINTS: usize = 8;
/// The first source files of the pack whose tests are looked for.
const PAIRED_SOURCES: usize = 5;
const TESTS_PER_SOURCE: usize = 2;
const MAX_TASK_CHARS: usize = 200;
const EXCERPT_RADIUS: usize = 12;
const MAX_OUTLINE_SYMBOLS: usize = 60;
const MIN_EXCERPT: usize = 150;
/// The longest symbol an excerpt window grows to cover; tighter snapping keeps
/// a single long function from crowding out other matching regions in the file.
const MAX_SYMBOL_SNAP: usize = 80;
/// Maximum line gap between two adjacent excerpt windows to bridge into one block.
const GAP_BRIDGE_MAX: usize = 4;
/// The budget is shared among the best files: one for about this many tokens,
/// and no fewer than [`MIN_SHARED_FILES`].
const FILE_SHARE: usize = 500;
const MIN_SHARED_FILES: usize = 3;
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
/// With fewer tokens left than this, a file that is shown does not grow.
const MIN_GROWTH: usize = 60;
/// What a file added from left-over tokens may take.
const ADDED_SHARE: usize = 200;
/// The lines that declare a class, shown with a method of one the task names.
const MAX_DECLARATION_LINES: usize = 16;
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
    /// Relevant files that did not fit, the most relevant first.
    pub omitted: Vec<Omitted>,
    /// Tests of the included source files, and the setup those tests share,
    /// that are not included either.
    pub tests: Vec<Omitted>,
    pub candidates: usize,
}

/// A file that is only named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Omitted {
    pub path: String,
    pub note: Note,
}

/// What is said about a file that is only named.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Note {
    #[default]
    None,
    /// The definition that matched, and its line.
    Symbol(String, usize),
    /// It tests this file.
    Tests(String),
    /// Fixtures or helpers that the tests near it share.
    Setup,
}

struct Candidate {
    file: Arc<FileSnapshot>,
    score: f64,
    reason: String,
    hit: Option<SearchResult>,
    /// Synthetic terms (connecting symbols or task words) used to build
    /// excerpts for neighbors and anchors that have no direct search hit.
    seed_terms: Vec<(String, f64)>,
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
        budget => budget,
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

    let limit = max_files.saturating_mul(3);
    let candidates = rank(index, request, limit, max_files + MAX_NAMED)?;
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
        // A bare outline does not go ahead of a better file that is only named.
        let entry = entry.filter(|e| e.mode != Mode::Outline || context.omitted.is_empty());
        match entry {
            Some(entry) => {
                remaining = remaining.saturating_sub(entry.tokens + overhead);
                context.entries.push(entry);
                packed.push(item);
            }
            None => context.omitted.push(named(item)),
        }
    }

    if !request.exclude_tests {
        name_tests(index, &mut context);
    }
    link_entries(index, &mut context.entries);
    fill(&mut context, &candidates, packed, max_files, excerpt_cap);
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
        let omitted = Omitted {
            path: last.path,
            note: Note::None,
        };
        context.omitted.insert(0, omitted);
        link_entries(index, &mut context.entries);
    }
    Ok(context)
}

/// Spends the tokens that packing by upper bounds left over: first on more
/// files, then on more of those shown, best first. Both the token estimate and
/// a quarter of the characters stay within the budget. `packed` holds the
/// candidate behind each entry.
fn fill<'a>(
    context: &mut TaskContext,
    candidates: &'a [Candidate],
    mut packed: Vec<&'a Candidate>,
    max_files: usize,
    excerpt_cap: usize,
) {
    context.used = context.budget;
    let text = render(context);
    let size = estimate_tokens(&text).max(text.len() / 4);
    let mut spare = context.budget.saturating_sub(size);

    for item in candidates {
        if context.entries.len() >= max_files || spare < ADDED_SHARE {
            break;
        }
        if context.entries.iter().any(|e| e.path == item.file.path) {
            continue;
        }
        let overhead = entry_overhead(item);
        let room = spare.saturating_sub(overhead);
        let entry = pack(item, room, ADDED_SHARE, ADDED_SHARE);
        let Some(entry) = entry.filter(|e| e.mode != Mode::Outline) else {
            continue;
        };
        spare = spare.saturating_sub(entry.tokens + overhead);
        context.omitted.retain(|o| o.path != entry.path);
        context.tests.retain(|o| o.path != entry.path);
        context.entries.push(entry);
        packed.push(item);
    }

    for (entry, item) in context.entries.iter_mut().zip(packed) {
        if entry.mode == Mode::Full || spare < MIN_GROWTH {
            continue;
        }
        let room = entry.tokens + spare;
        let cap = excerpt_cap.max(entry.tokens);
        let Some(mut larger) = pack(item, room, room, cap) else {
            continue;
        };
        if larger.mode == Mode::Outline || larger.tokens <= entry.tokens {
            continue;
        }
        let longer = larger.body.len().saturating_sub(entry.body.len()) / 4;
        let growth = longer.max(larger.tokens - entry.tokens);
        if growth <= spare {
            spare -= growth;
            larger.depends_on = std::mem::take(&mut entry.depends_on);
            *entry = larger;
        }
    }
}

fn named(item: &Candidate) -> Omitted {
    let note = item
        .hit
        .as_ref()
        .filter(|hit| !hit.symbol.is_empty())
        .map_or(Note::None, |hit| Note::Symbol(hit.symbol.clone(), hit.line));
    Omitted {
        path: item.file.path.clone(),
        note,
    }
}

/// Names the tests of the leading source files, and the setup that those and
/// the included tests share: a change to the source often changes them, and
/// their words seldom say so.
fn name_tests(index: &Indexer, context: &mut TaskContext) {
    let snapshot = index.snapshot();
    let tests = pairing::Tests::of(&snapshot.files);
    let shown = || context.entries.iter().map(|e| e.path.as_str());
    let mut listed: HashSet<&str> = shown().collect();
    let mut found: Vec<Omitted> = Vec::new();
    let mut in_play: Vec<&str> = shown().filter(|path| is_test_path(path)).collect();
    let sources = shown().filter(|path| !is_test_path(path));
    for source in sources.take(PAIRED_SOURCES) {
        for test in tests.paired_with(source, TESTS_PER_SOURCE) {
            in_play.push(test);
            if listed.insert(test) {
                found.push(Omitted {
                    path: test.to_string(),
                    note: Note::Tests(source.to_string()),
                });
            }
        }
    }
    for test in in_play {
        if let Some(setup) = tests.shared_setup(test) {
            if listed.insert(setup) {
                found.push(Omitted {
                    path: setup.to_string(),
                    note: Note::Setup,
                });
            }
        }
    }
    context
        .omitted
        .retain(|o| !found.iter().any(|f| f.path == o.path));
    context.tests = found;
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
    estimate_tokens(&entry_line(99, &entry, &Numbers::upper_bound(&entry)))
        + estimate_tokens(&entry_section(&entry))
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
            seed_terms: Vec::new(),
            anchor: false,
        });
    }

    /// Adds capped score to an already-tracked non-hit neighbor so multiple
    /// leading hits reinforce a shared neighbor without pushing out direct hits.
    fn add_capped(&mut self, path: &str, delta: f64, cap: f64, reason: &str) {
        if let Some(&at) = self.by_path.get(path) {
            let existing = &mut self.found[at];
            if existing.score < cap {
                existing.score = (existing.score + delta).min(cap);
            }
            if !existing.reason.contains(reason) {
                existing.reason.push_str("; ");
                existing.reason.push_str(reason);
            }
        }
    }

    /// Attaches fallback excerpt-seeding terms to a candidate.
    fn add_seeds(&mut self, path: &str, seeds: &[(String, f64)]) {
        let Some(&at) = self.by_path.get(path) else {
            return;
        };
        let existing = &mut self.found[at].seed_terms;
        for (term, weight) in seeds {
            if existing.len() >= 24 {
                break;
            }
            if let Some(prev) = existing.iter_mut().find(|(t, _)| t == term) {
                prev.1 = prev.1.max(*weight);
            } else {
                existing.push((term.clone(), *weight));
            }
        }
    }
}

/// Extracts interface symbols shared between a connected neighbor and the file
/// that pulled it in, so large neighbors without direct search hits still get
/// targeted excerpts instead of falling back to outlines.
fn connecting_terms(
    neighbor: &FileSnapshot,
    origin: &FileSnapshot,
    neighbor_is_dependent: bool,
) -> Vec<(String, f64)> {
    let (provider, consumer) = if neighbor_is_dependent {
        (origin, neighbor)
    } else {
        (neighbor, origin)
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for symbol in &provider.symbols {
        if symbol.name.len() < 3 {
            continue;
        }
        let lower = symbol.name.to_lowercase();
        if !seen.insert(lower.clone()) {
            continue;
        }
        if consumer.content.contains(&symbol.name) {
            let weight = if symbol.exported { 3.0 } else { 1.5 };
            out.push((lower, weight));
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

/// Extracts fallback lowercase task words for excerpting files with no direct
/// search hit (e.g. anchors or co-changed files).
fn task_fallback_terms(task: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in task.split(|c: char| !c.is_alphanumeric() && c != '_') {
        let lower = token.to_lowercase();
        if lower.len() < 3 || !seen.insert(lower.clone()) {
            continue;
        }
        out.push((lower, 1.0));
        if out.len() >= 16 {
            break;
        }
    }
    out
}

/// Boosts files explicitly named in `task` (by path or `Type::method` / `Type.method`).
fn boost_explicit_mentions(index: &Indexer, task: &str, top: f64, candidates: &mut Candidates<'_>) {
    if task.trim().is_empty() {
        return;
    }
    let snapshot = index.snapshot();
    let mut path_mentions = Vec::new();
    let mut qualified_mentions = Vec::new();
    for raw in task.split(|c: char| c.is_whitespace() || "(),;\"'`[]{}<>".contains(c)) {
        let token = raw.trim_matches(['.', ':', '!', '?']);
        if token.len() < 3 {
            continue;
        }
        let has_path_shape = token.contains('/')
            || (!util::ext(token).is_empty() && !crate::parser::detect_language(token).is_empty());
        if has_path_shape {
            path_mentions.push(token.trim_start_matches("./").to_string());
        } else if token.contains("::") || token.contains('.') {
            let normalized = token.replace("::", ".");
            if let Some((parent, member)) = normalized.rsplit_once('.') {
                if parent.len() >= 2
                    && member.len() >= 2
                    && parent.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && member.chars().all(|c| c.is_alphanumeric() || c == '_')
                {
                    qualified_mentions.push((parent.to_string(), member.to_string(), normalized));
                }
            }
        }
    }
    for mention in path_mentions {
        let suffix = format!("/{mention}");
        let matches: Vec<&str> = snapshot
            .files
            .iter()
            .map(|f| f.path.as_str())
            .filter(|p| *p == mention || p.ends_with(&suffix))
            .collect();
        if matches.len() == 1 {
            candidates.add(matches[0], top * 0.45, "named in task", None, false);
        }
    }
    for (parent, member, qualified) in qualified_mentions {
        let mut matched_files: Vec<&str> = Vec::new();
        for file in &snapshot.files {
            if file
                .symbols
                .iter()
                .any(|s| s.parent == parent && s.name == member)
            {
                matched_files.push(&file.path);
            }
        }
        if matched_files.len() <= 3 {
            let reason = format!("defines {qualified}");
            let seeds = vec![(member.to_lowercase(), 4.0), (parent.to_lowercase(), 2.0)];
            for path in matched_files {
                candidates.add(path, top * 0.35, &reason, None, false);
                candidates.add_seeds(path, &seeds);
            }
        }
    }
}

/// The `limit` best files, then further hits up to `named` in all: more to
/// name, without changing how the best ones rank.
fn rank(index: &Indexer, request: &Request, limit: usize, named: usize) -> Result<Vec<Candidate>> {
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
            limit: limit.max(named),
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

    let matching = |hit: &SearchResult| {
        let terms: Vec<&str> = hit.terms.iter().take(4).map(String::as_str).collect();
        format!("matches {}", terms.join(", "))
    };
    let (best, further) = hits.split_at(limit.min(hits.len()));
    let direct_hits: HashSet<&str> = best.iter().map(|h| h.file_path.as_str()).collect();
    let floor_hit = best
        .last()
        .map(|h| h.score)
        .filter(|&s| s > 0.0)
        .unwrap_or(top * 0.25);
    let neighbor_cap = (top * 0.35).min(floor_hit * 0.85);
    for hit in best {
        candidates.add(&hit.file_path, hit.score, &matching(hit), Some(hit), false);
    }

    // Direct boosts for explicit file paths or Type.method / Type::method names in the task.
    boost_explicit_mentions(index, &request.task, top, &mut candidates);

    let snapshot = index.snapshot();
    let dependents_map = index.dependents_map(&snapshot);
    let task_seeds = task_fallback_terms(&request.task);

    // One hop from the best hits pulls in local dependencies and callers that
    // may not repeat the words of the task. High-degree utility hubs are damped
    // and repeat links reinforce within a cap strictly below direct hits.
    for hit in hits.iter().take(3) {
        if request.exclude_tests && is_test_path(&hit.file_path) {
            continue;
        }
        let origin_file = index.get_file_info(&hit.file_path);
        for related in index.get_related(&hit.file_path, 1, "both") {
            let is_dependent = related.kind == "dependent";
            let relation = if is_dependent {
                "imports"
            } else {
                "dependency of"
            };
            let reason = format!("{relation} {}", hit.file_path);
            let degree = dependents_map.get(&related.file_path).map_or(0, Vec::len);
            let damp = 1.0 / (1.0 + (degree as f64 / 6.0).ln_1p());
            if direct_hits.contains(related.file_path.as_str()) {
                // Modest graph tie-break for already-matched files connected to top hits.
                candidates.add(
                    &related.file_path,
                    hit.score * 0.06 * damp,
                    &reason,
                    None,
                    false,
                );
            } else if candidates.by_path.contains_key(&related.file_path) {
                candidates.add_capped(
                    &related.file_path,
                    hit.score * 0.06 * damp,
                    neighbor_cap,
                    &reason,
                );
            } else {
                let score = (hit.score * NEIGHBOR_WEIGHT * damp).min(neighbor_cap);
                candidates.add(&related.file_path, score, &reason, None, false);
            }
            if let (Some(origin), Some(neighbor)) = (
                origin_file.as_deref(),
                index.get_file_info(&related.file_path),
            ) {
                let seeds = connecting_terms(&neighbor, origin, is_dependent);
                if !seeds.is_empty() {
                    candidates.add_seeds(&related.file_path, &seeds);
                } else if !task_seeds.is_empty() {
                    candidates.add_seeds(&related.file_path, &task_seeds);
                }
            }
        }
    }

    // Co-change expansion from cached git history surfaces files that regularly
    // change together with the top hits even without a direct static import edge.
    if !request.task.trim().is_empty() && !hits.is_empty() {
        let top_paths: Vec<&str> = hits
            .iter()
            .take(3)
            .filter(|h| !(request.exclude_tests && is_test_path(&h.file_path)))
            .map(|h| h.file_path.as_str())
            .collect();
        let co_cap = (top * 0.2).min(floor_hit * 0.75);
        for (co_path, strength) in index.co_changed_with(&top_paths, 4) {
            if strength < 0.35 {
                continue;
            }
            let reason = "often changed with leading hits";
            if direct_hits.contains(co_path.as_str()) {
                candidates.add(&co_path, top * 0.06 * strength, reason, None, false);
            } else if !candidates.by_path.contains_key(&co_path) {
                candidates.add(
                    &co_path,
                    (top * 0.16 * strength).min(co_cap),
                    reason,
                    None,
                    false,
                );
                if !task_seeds.is_empty() {
                    candidates.add_seeds(&co_path, &task_seeds);
                }
            }
        }
    }

    if !request.anchor.trim().is_empty() {
        let anchor = index.resolve_path(&request.anchor)?;
        let Some(anchor_file) = index.get_file_info(&anchor) else {
            bail!("anchor file is not indexed: {}", request.anchor);
        };
        candidates.add(&anchor, top * 3.0 + 10.0, "anchor file", None, true);
        if let Some(&at) = candidates.by_path.get(&anchor) {
            candidates.found[at].anchor = true;
        }
        if !task_seeds.is_empty() {
            candidates.add_seeds(&anchor, &task_seeds);
        }
        for related in index.get_related(&anchor, 1, "both") {
            let is_dependent = related.kind == "dependent";
            let reason = if is_dependent {
                "imports the anchor file"
            } else {
                "imported by the anchor file"
            };
            candidates.add(&related.file_path, top * 0.6, reason, None, false);
            if let Some(neighbor) = index.get_file_info(&related.file_path) {
                let seeds = connecting_terms(&neighbor, &anchor_file, is_dependent);
                if !seeds.is_empty() {
                    candidates.add_seeds(&related.file_path, &seeds);
                } else if !task_seeds.is_empty() {
                    candidates.add_seeds(&related.file_path, &task_seeds);
                }
            }
        }
    }

    let mut found = std::mem::take(&mut candidates.found);
    found.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.file.path.cmp(&b.file.path))
    });
    found.truncate(limit);
    let mut seen: HashSet<String> = found.iter().map(|c| c.file.path.clone()).collect();
    candidates.by_path.clear();
    for hit in further {
        if seen.insert(hit.file_path.clone()) {
            candidates.add(&hit.file_path, hit.score, &matching(hit), Some(hit), false);
        }
    }
    found.extend(candidates.found);
    found.truncate(named.max(limit));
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
    if excerpt_budget >= MIN_EXCERPT {
        let synthetic;
        let hit = match item.hit.as_ref() {
            Some(hit) => Some(hit),
            None if !item.seed_terms.is_empty() => {
                synthetic = SearchResult {
                    terms: item.seed_terms.iter().map(|(t, _)| t.clone()).collect(),
                    weights: item.seed_terms.iter().map(|(_, w)| *w).collect(),
                    ..SearchResult::default()
                };
                Some(&synthetic)
            }
            None => None,
        };
        if let Some(hit) = hit {
            let excerpt = build_excerpt(&item.file, content, hit, excerpt_budget);
            if !excerpt.is_empty() {
                let tokens = estimate_tokens(&excerpt);
                return Some(entry(Mode::Excerpt, excerpt, tokens));
            }
        }
    }
    let outline = build_outline_for(&item.file, item.hit.as_ref());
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
    /// The class or type it is in, by position among the file's symbols.
    owner: Option<usize>,
}

impl Window {
    fn render(&self, lines: &[&str], start: usize, end: usize) -> String {
        Window::block(lines, start, end, &self.label)
    }

    fn header_line(start: usize, end: usize, label: &str) -> String {
        let mut header = format!("// ... lines {}-{}", start + 1, end + 1);
        if !label.is_empty() {
            header.push_str(&format!(" ({label})"));
        }
        header.push('\n');
        header
    }

    fn block(lines: &[&str], start: usize, end: usize, label: &str) -> String {
        let mut block = Window::header_line(start, end, label);
        for line in &lines[start..=end] {
            block.push_str(line);
            block.push('\n');
        }
        block
    }
}

/// The class or type that declares `symbol`, or `symbol` itself if it is one,
/// by position among the file's symbols.
fn owner_of(file: &FileSnapshot, symbol: &Symbol) -> Option<usize> {
    let is_type = |kind: &str| {
        matches!(
            kind,
            "class" | "struct" | "interface" | "type" | "enum" | "trait" | "record"
        )
    };
    let name = if is_type(&symbol.kind) {
        &symbol.name
    } else if symbol.parent.is_empty() {
        return None;
    } else {
        &symbol.parent
    };
    let symbols = &file.symbols;
    let line = symbol.location.line;
    // Prefer a type whose span actually contains `symbol` (handles duplicate/nested names).
    symbols
        .iter()
        .position(|s| {
            &s.name == name
                && is_type(&s.kind)
                && (s.location.line..=s.location.end_line.max(s.location.line)).contains(&line)
        })
        .or_else(|| {
            symbols
                .iter()
                .position(|s| &s.name == name && is_type(&s.kind))
        })
}

/// The lines, 0-based and inclusive, that declare a type and its fields: those
/// of its definition that belong to no member, comments and docstrings aside.
fn declaration_runs(file: &FileSnapshot, lines: &[&str], owner: &Symbol) -> Vec<(usize, usize)> {
    let first = owner.location.line.saturating_sub(1);
    let last = owner.location.end_line.saturating_sub(1).max(first);
    let last = last.min(lines.len().saturating_sub(1));
    let members: Vec<(usize, usize)> = file
        .symbols
        .iter()
        .filter(|s| s.location.line > owner.location.line && s.location.end_line > s.location.line)
        .map(|s| (s.location.line - 1, s.location.end_line - 1))
        .collect();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut count = 0;
    // The quotes that close the docstring being passed over.
    let mut docstring = "";
    let mut at = first;
    while at <= last && count < MAX_DECLARATION_LINES {
        if let Some(&(_, end)) = members.iter().find(|m| (m.0..=m.1).contains(&at)) {
            at = end + 1;
            continue;
        }
        let line = at;
        at += 1;
        let text = lines[line].trim();
        if !docstring.is_empty() {
            if text.contains(docstring) {
                docstring = "";
            }
            continue;
        }
        if let Some(quotes) = ["\"\"\"", "'''"].into_iter().find(|q| text.starts_with(q)) {
            if !text[quotes.len()..].contains(quotes) {
                docstring = quotes;
            }
            continue;
        }
        let comment = ["//", "/*", "* ", "# ", "@"]
            .iter()
            .any(|prefix| text.starts_with(prefix));
        if comment || matches!(text, "" | "*" | "*/" | "#" | "{" | "}" | "};" | "end") {
            continue;
        }
        count += 1;
        match runs.last_mut() {
            Some(run) if run.1 + 1 == line => run.1 = line,
            _ => runs.push((line, line)),
        }
    }
    runs
}

/// Scans upward from `first` (0-based) to include contiguous decorators,
/// attributes, and leading doc comments (up to 5 lines above).
fn decorated_start(lines: &[&str], first: usize) -> usize {
    let floor = first.saturating_sub(5);
    let mut start = first;
    while start > floor {
        let prev = lines[start - 1].trim();
        let is_attached = prev.starts_with('@')
            || prev.starts_with("#[")
            || prev.starts_with("///")
            || prev.starts_with("//!")
            || prev.starts_with("//")
            || prev.starts_with("/**")
            || prev.starts_with('*')
            || prev.starts_with("*/")
            || prev.starts_with("# ");
        if is_attached {
            start -= 1;
        } else {
            break;
        }
    }
    start
}

/// The query terms of a file and where they are.
struct Matches {
    /// The terms, lower-cased.
    words: Vec<String>,
    /// The weight of each term.
    weights: Vec<f64>,
    /// The terms on each line, by bit (substring match).
    lines: Vec<u64>,
    /// The terms on each line that hit a word or camelCase boundary, by bit.
    boundary_lines: Vec<u64>,
    /// The 1-based lines that define a symbol.
    definitions: HashSet<usize>,
}

impl Matches {
    fn new(file: &FileSnapshot, content: &str, hit: &SearchResult) -> Matches {
        let mut merged: Vec<(&str, f64)> = hit
            .terms
            .iter()
            .map(String::as_str)
            .zip(hit.weights.iter().copied())
            .collect();
        for (spelling, weight) in &hit.extra_spellings {
            let sp = spelling.as_str();
            if let Some(existing) = merged.iter_mut().find(|(t, _)| *t == sp) {
                existing.1 = existing.1.max(*weight);
            } else if !merged
                .iter()
                .any(|(t, _)| t.contains(sp) || sp.contains(*t))
            {
                // Skip substring/superstring variants so one occurrence never
                // double-counts weight or steals an extra distinct-term bit.
                merged.push((sp, *weight));
            }
        }
        // A long query keeps the words that say the most.
        merged.sort_by(|a, b| b.1.total_cmp(&a.1));
        merged.truncate(MAX_EXCERPT_TERMS);
        // Lower-casing ASCII alone is much faster, and enough for ASCII terms.
        let lower = if merged.iter().all(|term| term.0.is_ascii()) {
            content.to_ascii_lowercase()
        } else {
            content.to_lowercase()
        };
        let (lines, boundary_lines) = lines_with(content, &lower, &merged);
        Matches {
            lines,
            boundary_lines,
            weights: merged.iter().map(|term| term.1).collect(),
            words: merged.iter().map(|term| term.0.to_string()).collect(),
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

    /// Whether the task names `name`, alone or as part of "Name.member".
    fn names(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        let mut words = self.words.iter();
        words.any(|word| word.split('.').any(|part| part == name))
    }

    fn line_weight(&self, at: usize) -> f64 {
        let all = self.lines[at];
        if all == 0 {
            return 0.0;
        }
        let boundary = self.boundary_lines[at];
        let mid_word = all & !boundary;
        let weight = self.weight(boundary) + 0.35 * self.weight(mid_word);
        if self.definitions.contains(&(at + 1)) {
            weight * DEFINITION_WEIGHT
        } else {
            weight
        }
    }

    /// The windows around the weightiest matching lines.
    fn windows(&self, file: &FileSnapshot, lines: &[&str]) -> Vec<Window> {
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
            let mut owner = None;
            if let Some(symbol) = enclosing_symbol(file, at + 1) {
                owner = owner_of(file, symbol);
                let first = symbol.location.line.saturating_sub(1).min(last_line);
                let last = symbol.location.end_line.saturating_sub(1);
                let last = last.clamp(first, last_line);
                if last - first < MAX_SYMBOL_SNAP {
                    // Include leading decorators, attributes, or doc comments.
                    (start, end) = (decorated_start(lines, first), last);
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
                owner,
            });
        }
        windows
    }
}

/// Which of the terms, by bit, each line of `lower` has, plus a second mask
/// tracking matches that start or end on a word or camelCase boundary. One pass
/// over the text for all of them: excerpts are cut from many large files for
/// one task.
fn lines_with(original: &str, lower: &str, terms: &[(&str, f64)]) -> (Vec<u64>, Vec<u64>) {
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
    let orig = original.as_bytes();
    let same_len = orig.len() == bytes.len();
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut lines = vec![0];
    let mut boundary_lines = vec![0];
    let mut line = 0;
    for (at, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' {
            lines.push(0);
            boundary_lines.push(0);
            line += 1;
            continue;
        }
        let Some(&next) = bytes.get(at + 1) else {
            break;
        };
        let mut unseen =
            first[usize::from(byte)] & second[usize::from(next)] & !boundary_lines[line];
        while unseen != 0 {
            let bit = unseen.trailing_zeros() as usize;
            let needle = terms[bit].0.as_bytes();
            if bytes[at..].starts_with(needle) {
                lines[line] |= 1 << bit;
                let end = at + needle.len();
                let start_ok = at == 0
                    || !is_ident(bytes[at - 1])
                    || (same_len
                        && orig[at].is_ascii_uppercase()
                        && orig[at - 1].is_ascii_lowercase());
                let end_ok = end >= bytes.len()
                    || !is_ident(bytes[end])
                    || (same_len
                        && end > 0
                        && orig[end].is_ascii_uppercase()
                        && orig[end - 1].is_ascii_lowercase());
                if start_ok || end_ok {
                    boundary_lines[line] |= 1 << bit;
                }
            }
            unseen &= unseen - 1;
        }
    }
    (lines, boundary_lines)
}

/// Windows around the lines matching the task, chosen for the rare words they
/// add to those already shown and narrowed to the lines around the match when a
/// whole window does not fit. They are shown in file order, merged where they
/// overlap or lie only a few lines apart. A short file header is added only if
/// room remains, so an excerpt never consists of the header alone.
fn build_excerpt(file: &FileSnapshot, content: &str, hit: &SearchResult, budget: usize) -> String {
    let lines: Vec<&str> = content.split('\n').collect();
    let matches = Matches::new(file, content, hit);
    let mut windows = matches.windows(file, &lines);

    let mut chosen: Vec<(usize, usize, String)> = Vec::new();
    // The lines in a chosen window, which cost nothing more.
    let mut taken = vec![false; lines.len()];
    let mut shown = 0;
    let mut used = 0;
    // The classes whose declarations are shown.
    let mut declared = Vec::new();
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
        // A class that the task names is declared along with its first window.
        let owner = w.owner.filter(|at| !declared.contains(at));
        let mut head = Vec::new();
        let mut head_tokens = 0;
        let named = owner.map(|at| &file.symbols[at]);
        if let Some(owner) = named.filter(|owner| matches.names(&owner.name)) {
            let label = format!("{} {}", owner.kind, owner.qualified_name());
            for (start, end) in declaration_runs(file, &lines, owner) {
                if taken[start..=end].iter().all(|&t| t) {
                    continue;
                }
                let tokens = estimate_tokens(&Window::block(&lines, start, end, &label));
                let too_long = head_tokens + tokens > budget * 3 / 10;
                if too_long || used + head_tokens + tokens > budget {
                    break;
                }
                head_tokens += tokens;
                head.push((start, end, label.clone()));
            }
        }
        let fits = |start: usize, end: usize| used + head_tokens + cost(start, end) <= budget;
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
        used += head_tokens + cost(start, end);
        taken[start..=end].fill(true);
        shown |= matches.lines[start..=end].iter().fold(0, |all, &l| all | l);
        let label = w.label;
        chosen.push((start, end, label));
        declared.extend(owner);
        for (start, end, label) in head {
            taken[start..=end].fill(true);
            chosen.push((start, end, label));
        }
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
                owner: None,
            }),
        }
    }
    // Bridge tiny gaps between adjacent blocks (smallest first) when the gap
    // minus the eliminated separator header fits in the remaining budget.
    loop {
        let best_gap = merged
            .windows(2)
            .enumerate()
            .filter_map(|(i, pair)| {
                let gap = pair[1].start.saturating_sub(pair[0].end + 1);
                (1..=GAP_BRIDGE_MAX).contains(&gap).then_some((gap, i))
            })
            .min();
        let Some((_, idx)) = best_gap else {
            break;
        };
        let gap_start = merged[idx].end + 1;
        let gap_end = merged[idx + 1].start - 1;
        let gap_text: String = (gap_start..=gap_end)
            .flat_map(|line| [lines[line], "\n"])
            .collect();
        let gap_tokens = estimate_tokens(&gap_text);
        let saved = estimate_tokens(&Window::header_line(
            merged[idx + 1].start,
            merged[idx + 1].end,
            &merged[idx + 1].label,
        ));
        let net = gap_tokens.saturating_sub(saved);
        if net > 8 || used + net > budget {
            break;
        }
        used += net;
        let next = merged.remove(idx + 1);
        merged[idx].end = next.end;
        if merged[idx].label.is_empty() {
            merged[idx].label = next.label;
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
#[cfg_attr(not(test), allow(dead_code))]
fn build_outline(file: &FileSnapshot) -> String {
    build_outline_for(file, None)
}

/// The signatures of a file that is too large to include, prioritizing symbols
/// matching the search hit and exported APIs when the file exceeds `MAX_OUTLINE_SYMBOLS`.
fn build_outline_for(file: &FileSnapshot, hit: Option<&SearchResult>) -> String {
    if file.symbols.is_empty() {
        return String::new();
    }
    let mut out = String::from("// outline (file too large to include)\n");
    if file.symbols.len() <= MAX_OUTLINE_SYMBOLS {
        for symbol in &file.symbols {
            out.push_str(&format!("// {}: {}\n", line_range(symbol), label(symbol)));
        }
    } else {
        let terms: Vec<&str> = hit
            .map(|h| h.terms.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let priority = |symbol: &Symbol| {
            let name_lower = symbol.name.to_lowercase();
            let hit_boost = if terms.iter().any(|t| name_lower.contains(t)) {
                100usize
            } else {
                0
            };
            let export_boost = if symbol.exported { 10 } else { 0 };
            let kind_boost = match symbol.kind.as_str() {
                "class" | "struct" | "interface" | "trait" | "protocol" | "type" | "enum" => 3,
                "function" | "method" | "async_function" | "async_method" | "rpc" => 2,
                _ => 0,
            };
            hit_boost + export_boost + kind_boost
        };
        let mut chosen: Vec<usize> = (0..file.symbols.len()).collect();
        chosen.sort_by_key(|&at| (Reverse(priority(&file.symbols[at])), at));
        chosen.truncate(MAX_OUTLINE_SYMBOLS);
        chosen.sort_unstable();
        for at in chosen {
            let symbol = &file.symbols[at];
            out.push_str(&format!("// {}: {}\n", line_range(symbol), label(symbol)));
        }
        let more = file.symbols.len() - MAX_OUTLINE_SYMBOLS;
        out.push_str(&format!("// ... {more} more symbols\n"));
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
    let numbers = Numbers::of(&context.entries);
    for (index, entry) in context.entries.iter().enumerate() {
        out.push_str(&entry_line(index + 1, entry, &numbers));
    }
    out.push_str(&omitted_list(context, &numbers));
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

/// The place of each included file, by which the others refer to it.
struct Numbers<'a>(HashMap<&'a str, usize>);

impl<'a> Numbers<'a> {
    fn of(entries: &'a [Entry]) -> Self {
        let numbered = entries.iter().enumerate();
        Numbers(numbered.map(|(at, e)| (e.path.as_str(), at + 1)).collect())
    }

    /// Every file an entry line can refer to, at the widest number.
    fn upper_bound(entry: &'a Entry) -> Self {
        let related = entry.reason.split("; ").filter_map(relation);
        let imports = entry.depends_on.iter().map(String::as_str);
        let paths = related.map(|(_, path)| path).chain(imports);
        Numbers(paths.map(|path| (path, 99)).collect())
    }

    /// "#3" for an included file, else its path.
    fn name(&self, path: &str) -> String {
        match self.0.get(path) {
            Some(number) => format!("#{number}"),
            None => path.to_string(),
        }
    }
}

/// The two parts of a reason that relates the file to another one.
fn relation(reason: &str) -> Option<(&str, &str)> {
    ["imports", "dependency of"]
        .into_iter()
        .find_map(|verb| Some((verb, reason.strip_prefix(verb)?.strip_prefix(' ')?)))
}

fn entry_line(number: usize, entry: &Entry, numbers: &Numbers) -> String {
    // What the list of imports already says is not said twice.
    let reasons: Vec<String> = entry
        .reason
        .split("; ")
        .filter_map(|reason| match relation(reason) {
            Some(("imports", path)) if entry.depends_on.iter().any(|d| d == path) => None,
            Some((verb, path)) => Some(format!("{verb} {}", numbers.name(path))),
            None => Some(reason.to_string()),
        })
        .collect();
    let mut line = format!(
        "{number}. {} ({}, ~{} tokens)",
        entry.path, entry.mode, entry.tokens
    );
    if !reasons.is_empty() {
        line.push_str(&format!(" - {}", reasons.join("; ")));
    }
    let imports = &entry.depends_on;
    if !imports.is_empty() {
        let shown = imports.iter().take(MAX_IMPORTS);
        let shown: Vec<String> = shown.map(|path| numbers.name(path)).collect();
        line.push_str(&format!(" [imports: {}", shown.join(", ")));
        if imports.len() > shown.len() {
            line.push_str(&format!(", +{} more", imports.len() - shown.len()));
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
    (budget / 16).max(40)
}

/// Names the first omitted candidates, one a line, as far as their share of the
/// budget goes, with room kept for the tests.
fn omitted_list(context: &TaskContext, numbers: &Numbers) -> String {
    let line = |file: &Omitted, hinted: bool| {
        let note = match &file.note {
            Note::Symbol(name, at) if hinted => format!(" ({name} L{at})"),
            Note::None | Note::Symbol(..) => String::new(),
            Note::Tests(source) => format!(" (tests {})", numbers.name(source)),
            Note::Setup => " (shared test setup)".to_string(),
        };
        format!("- {}{note}\n", file.path)
    };
    let heading = "\nAlso relevant (not included):\n";
    let cap = omitted_token_cap(context.budget);
    let mut used = estimate_tokens(heading);
    let mut fits = |line: &String| {
        used += estimate_tokens(line);
        used <= cap
    };
    let tests = context.tests.iter().map(|file| line(file, false));
    let tests: Vec<String> = tests.take_while(&mut fits).collect();
    let others = context.omitted.iter().enumerate();
    let others: String = others
        .map(|(at, file)| line(file, at < NAMED_HINTS))
        .take(MAX_NAMED.saturating_sub(tests.len()))
        .take_while(&mut fits)
        .collect();
    if tests.is_empty() && others.is_empty() {
        return String::new();
    }
    format!("{heading}{others}{}", tests.concat())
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
