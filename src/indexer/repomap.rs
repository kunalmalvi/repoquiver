//! A token-budgeted map of the files most central to the import graph.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{estimate_tokens, in_scope, is_generated, language_name, Indexer};
use crate::model::{FileSnapshot, Symbol};
use crate::parser::is_test_path;

const DEFAULT_BUDGET: usize = 3000;
const DEFAULT_MAP_FILES: usize = 40;
const SYMBOLS_PER_FILE: usize = 14;

/// Options for [`Indexer::build_repo_map`]. Zero means the default.
#[derive(Clone, Debug, Default)]
pub struct RepoMapOptions {
    pub scope: String,
    pub max_tokens: usize,
    pub max_files: usize,
    /// Files to personalize the ranking toward.
    pub focus_files: Vec<String>,
}

/// One ranked file.
#[derive(Clone, Debug)]
pub struct RepoMapEntry {
    pub path: String,
    pub language: String,
    pub rank: f64,
    pub dependents: usize,
    pub dependencies: usize,
    pub symbols: Vec<Symbol>,
    pub omitted_syms: usize,
}

/// One file's place in the ranking. Entries with their symbols are only made
/// for the files the map shows.
pub(super) struct Ranked {
    /// The position of the file among those ranked, which are in path order.
    at: usize,
    rank: f64,
    dependents: usize,
}

impl Ranked {
    fn entry(&self, files: &[&FileSnapshot]) -> RepoMapEntry {
        let file = files[self.at];
        let symbols = select_symbols(&file.symbols, SYMBOLS_PER_FILE);
        RepoMapEntry {
            path: file.path.clone(),
            language: file.language.clone(),
            rank: self.rank,
            dependents: self.dependents,
            dependencies: file.resolved_imports.len(),
            omitted_syms: file.symbols.len() - symbols.len(),
            symbols,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RepoMapResult {
    pub total_files: usize,
    pub shown_files: usize,
    pub used_tokens: usize,
    pub budget: usize,
    pub entries: Vec<RepoMapEntry>,
    pub rendered: String,
}

fn or_default(value: usize, default: usize) -> usize {
    if value == 0 {
        default
    } else {
        value
    }
}

impl Indexer {
    /// Ranks files by PageRank over the local import graph and renders their
    /// public signatures within a token budget.
    pub fn build_repo_map(&self, options: RepoMapOptions) -> RepoMapResult {
        let budget = or_default(options.max_tokens, DEFAULT_BUDGET);
        let max_files = or_default(options.max_files, DEFAULT_MAP_FILES);
        // A scope outside the project is ignored.
        let scope = self.resolve_scope(&options.scope).unwrap_or_default();

        let snapshot = self.snapshot();
        // Ranked among all files, so that importers outside the scope count.
        let files: Vec<&FileSnapshot> = snapshot.files.iter().map(Arc::as_ref).collect();
        let focus: HashSet<String> = options
            .focus_files
            .iter()
            .filter_map(|p| self.resolve_path(p).ok())
            .filter(|rel| in_scope(rel, &scope) && files.iter().any(|f| &f.path == rel))
            .collect();
        let all = if focus.is_empty() {
            self.rank_cache
                .get_or_build(snapshot.generation, || score(&files, &focus))
        } else {
            Arc::new(score(&files, &focus))
        };
        let scored: Vec<&Ranked> = all
            .iter()
            .filter(|ranked| in_scope(&files[ranked.at].path, &scope))
            .collect();

        let mut result = RepoMapResult {
            total_files: scored.len(),
            budget,
            ..RepoMapResult::default()
        };
        if scored.is_empty() {
            return result;
        }
        let label = if scope.is_empty() { "project" } else { &scope };
        let mut out = format!(
            "# Repository Map ({label} — {} indexed files, ranked by architectural centrality)\n\n",
            scored.len()
        );
        let mut used = estimate_tokens(&out);
        for ranked in scored.iter() {
            if result.entries.len() >= max_files {
                break;
            }
            let mut entry = ranked.entry(&files);
            let mut block = render(&entry);
            let mut tokens = estimate_tokens(&block);
            if used + tokens > budget && !result.entries.is_empty() {
                // Try a compact version before stopping.
                if entry.symbols.len() > 5 {
                    entry.omitted_syms += entry.symbols.len() - 5;
                    entry.symbols.truncate(5);
                }
                block = render(&entry);
                tokens = estimate_tokens(&block);
                if used + tokens > budget {
                    break;
                }
            }
            out.push_str(&block);
            used += tokens;
            result.entries.push(entry);
        }
        result.shown_files = result.entries.len();
        result.used_tokens = used;
        if result.shown_files < result.total_files {
            out.push_str(&format!(
                "\n... {} additional files omitted (raise max_tokens or narrow scope).\n",
                result.total_files - result.shown_files
            ));
        }
        result.rendered = out;
        result
    }
}

/// Every file, most important first.
fn score(files: &[&FileSnapshot], focus: &HashSet<String>) -> Vec<Ranked> {
    let positions: HashMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(at, f)| (f.path.as_str(), at))
        .collect();
    let mut dependents = vec![0usize; files.len()];
    let outgoing: Vec<Vec<usize>> = files
        .iter()
        .enumerate()
        .map(|(at, file)| {
            let targets: Vec<usize> = file
                .resolved_imports
                .iter()
                .filter_map(|dep| positions.get(dep.as_str()).copied())
                .filter(|&target| target != at)
                .collect();
            for &target in &targets {
                dependents[target] += 1;
            }
            targets
        })
        .collect();
    let ranks = page_rank(files, &outgoing, focus);

    let mut scored: Vec<Ranked> = files
        .iter()
        .zip(ranks)
        .zip(dependents)
        .enumerate()
        .map(|(at, ((file, mut rank), dependents))| {
            // Tests and generated files matter less to the architecture unless explicitly focused.
            if !focus.contains(&file.path) {
                if is_test_path(&file.path) {
                    rank *= 0.45;
                }
                if is_generated(&file.content) {
                    rank *= 0.15;
                }
            }
            // Files that define exported APIs matter more.
            let exported = file.symbols.iter().filter(|s| s.exported).count();
            rank *= 1.0 + (exported as f64 * 0.04).min(0.6);
            Ranked {
                at,
                rank,
                dependents,
            }
        })
        .collect();
    // Equal ranks stay in path order.
    scored.sort_by(|a, b| b.rank.total_cmp(&a.rank).then_with(|| a.at.cmp(&b.at)));
    scored
}

fn page_rank(
    files: &[&FileSnapshot],
    outgoing: &[Vec<usize>],
    focus: &HashSet<String>,
) -> Vec<f64> {
    const DAMPING: f64 = 0.85;
    // 1 - DAMPING, without the rounding error of computing it.
    const RESTART: f64 = 0.15;
    const ITERATIONS: usize = 20;
    const TOLERANCE: f64 = 1e-6;

    // Down-weight tests and generated files *inside* PageRank so large test
    // suites do not inflate the centrality of test helpers and mocks.
    let node_weights: Vec<f64> = files
        .iter()
        .map(|file| {
            if focus.contains(&file.path) {
                1.0
            } else if is_generated(&file.content) {
                0.05
            } else if is_test_path(&file.path) {
                0.25
            } else {
                1.0
            }
        })
        .collect();
    let total_base: f64 = node_weights.iter().sum::<f64>().max(f64::EPSILON);
    let personalization: Vec<f64> = files
        .iter()
        .zip(&node_weights)
        .map(|(file, &w)| {
            if focus.is_empty() {
                return w / total_base;
            }
            let base = 0.3 * (w / total_base);
            if focus.contains(&file.path) {
                base + 0.7 / focus.len() as f64
            } else {
                base
            }
        })
        .collect();
    let mut ranks = personalization.clone();
    let mut next = vec![0.0; files.len()];
    for _ in 0..ITERATIONS {
        let mut dangling = 0.0;
        for (next, p) in next.iter_mut().zip(&personalization) {
            *next = RESTART * p;
        }
        for ((targets, &rank), &w) in outgoing.iter().zip(&ranks).zip(&node_weights) {
            if targets.is_empty() {
                dangling += rank;
                continue;
            }
            // Non-production files transfer a reduced share of rank; the
            // remainder redistributes via personalization to conserve mass.
            let transmitted = rank * w;
            dangling += rank - transmitted;
            let share = DAMPING * transmitted / targets.len() as f64;
            for &target in targets {
                next[target] += share;
            }
        }
        if dangling > 0.0 {
            for (next, p) in next.iter_mut().zip(&personalization) {
                *next += DAMPING * dangling * p;
            }
        }
        let difference: f64 = next.iter().zip(&ranks).map(|(a, b)| (a - b).abs()).sum();
        std::mem::swap(&mut ranks, &mut next);
        if difference < TOLERANCE {
            break;
        }
    }
    ranks
}

/// At most `max` symbols in file order, preferring exported types, then
/// exported functions.
fn select_symbols(symbols: &[Symbol], max: usize) -> Vec<Symbol> {
    if symbols.len() <= max {
        return symbols.to_vec();
    }
    let priority = |symbol: &Symbol| {
        let kind = match symbol.kind.as_str() {
            "interface" | "trait" | "protocol" | "struct" | "class" | "service" => 3,
            "function" | "method" | "rpc" => 2,
            _ => 0,
        };
        1 + kind + if symbol.exported { 4 } else { 0 }
    };
    let mut chosen: Vec<usize> = (0..symbols.len()).collect();
    chosen.sort_by_key(|&at| (std::cmp::Reverse(priority(&symbols[at])), at));
    chosen.truncate(max);
    chosen.sort_unstable();
    chosen.into_iter().map(|at| symbols[at].clone()).collect()
}

fn render(entry: &RepoMapEntry) -> String {
    let mut out = format!(
        "{} [{} | used by {}, imports {}]\n",
        entry.path,
        language_name(&entry.language),
        entry.dependents,
        entry.dependencies
    );
    for symbol in &entry.symbols {
        let location = &symbol.location;
        let lines = if location.end_line > location.line {
            format!("L{}-{}", location.line, location.end_line)
        } else {
            format!("L{}", location.line)
        };
        if symbol.signature.is_empty() {
            let label = symbol.qualified_name();
            out.push_str(&format!("  {} {label} ({lines})\n", symbol.kind));
        } else {
            out.push_str(&format!("  {} ({lines})\n", symbol.signature));
        }
    }
    if entry.omitted_syms > 0 {
        out.push_str(&format!("  ... +{} more symbols\n", entry.omitted_syms));
    }
    out
}
