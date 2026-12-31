//! The blast radius of a change: what calls into it, hop by hop, and which
//! tests reach it.
//!
//! Each symbol's uses come from the reference search. The function holding a
//! use is a caller, whose own uses are looked up in turn, to a bounded depth.
//! A method is also reached through the interface or base method it
//! implements. A caller found by name alone is not followed further where its
//! own name is shared, which would chain one guess onto another. A use whose
//! receiver cannot be typed is followed only in
//! JavaScript, TypeScript, Python and languages without type inference, and
//! there only where imports or naming point at the definition.
//!
//! What imports the changed file without a call found is reported apart.

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rayon::prelude::*;

use super::types::{Evaluator, Family, Shared, TypeIndex};
use super::{
    decorated_start, enclosing_symbol, line_span, naming, split_qualified, summarize, Bounds,
    CodeText, ReferenceHit, ReferenceOptions, ReferenceResult,
};
use crate::cancel::Cancel;
use crate::indexer::{dependents_unknown, language_family, Indexer, RelatedResult, Snapshot};
use crate::model::{Around, FileSnapshot, Symbol};
use crate::parser::is_test_path;
use crate::util;

const DEFAULT_DEPTH: usize = 2;
/// Past this many files naming a symbol, only those that can see its
/// definition through imports are read: for callers, and for the symbols of a
/// whole file. A symbol asked for by name is searched everywhere.
const WIDE_NAME: usize = 500;
/// The import hops by which a file can see a definition.
const REACH_HOPS: usize = 6;
/// The interfaces and base methods searched for one method.
const MAX_STAND_INS: usize = 4;
/// The most implementations for which a call through an interface or base
/// method still counts as a caller of one of them.
const NARROW_DISPATCH: usize = 3;
/// The calls through widely implemented methods kept.
const MAX_DISPATCHED: usize = 50;
/// The lines a declaration or call is read over for its parameter list.
const MAX_CALL_LINES: usize = 20;
/// The unfollowed uses kept.
const MAX_UNVERIFIED: usize = 50;

/// How long one walk looks past the first hop before it says what it left out,
/// unless everything is asked for. Every caller found in that time is followed.
const ANALYSIS_TIME: Duration = Duration::from_secs(5);
/// Longer than any walk.
const UNBOUNDED_TIME: Duration = Duration::from_secs(60 * 60 * 24 * 365);
/// For the test lists of a review or an edit, which must not slow it much.
const SIDE_NOTE_TIME: Duration = Duration::from_millis(1500);

/// What [`Indexer::analyze_impact`] analyzes.
#[derive(Clone, Debug, Default)]
pub struct ImpactOptions {
    pub file_path: String,
    /// The symbol to follow; without one, the file's public and top-level
    /// symbols are followed together.
    pub symbol: String,
    /// Follow every caller, however long it takes.
    pub exhaustive: bool,
    /// Caller hops to follow; 0 means 2. Importers are listed to the same
    /// depth.
    pub depth: usize,
    /// As [`ReferenceOptions::deadline`].
    pub deadline: Option<Instant>,
}

/// A use of the change, or of a function that uses it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallSite {
    pub file_path: String,
    pub line: usize,
    /// The function or other symbol holding the line, "" at the top level.
    pub caller: String,
    /// What it uses there.
    pub calls: String,
    /// 1 for a use of the change itself.
    pub hop: usize,
    /// `calls` is an interface or base method of what changed.
    pub through: bool,
    /// How many implement `calls`, where that is too many for the use to count
    /// as a call of the change; 0 otherwise.
    pub one_of: usize,
    /// No use of `calls` was found, but `caller` declares it, so that it is
    /// only reached through `caller`.
    pub declares: bool,
    /// The receiver could not be typed: the name matches, and imports or
    /// naming point at the definition.
    pub by_name: bool,
    /// Declared types, imports or a language server establish this call, and
    /// every call between it and the change. Otherwise it is only likely.
    pub confirmed: bool,
    pub is_test: bool,
}

/// The blast radius of changing a file or symbol.
#[derive(Clone, Debug, Default)]
pub struct ImpactReport {
    pub target_file: String,
    pub target_symbol: String,
    /// "low", "medium", "high", "critical", or "unknown", from the callers.
    pub risk_level: &'static str,
    /// The hops followed.
    pub depth: usize,
    /// The symbols whose callers were looked up first.
    pub targets: Vec<String>,
    /// By hop, then file and line.
    pub callers: Vec<CallSite>,
    /// Calls through a widely implemented interface or base method, which may
    /// or may not run the change; `dispatched_total` counts them all.
    pub dispatched: Vec<CallSite>,
    pub dispatched_total: usize,
    /// Subclass or implementing methods of the symbol asked for.
    pub implementations: Vec<String>,
    /// Test files among `callers`.
    pub affected_tests: Vec<String>,
    /// Uses of the targets by name alone, on receivers that could not be
    /// typed, which were not followed; `unverified_total` counts them all.
    pub unverified: Vec<ReferenceHit>,
    pub unverified_total: usize,
    /// Test files that import the file or are named after it, with no call
    /// found.
    pub uncalled_tests: Vec<String>,
    /// Non-test files importing the file, with or without a call.
    pub direct_dependents: Vec<String>,
    /// Those importing it through others.
    pub transitive_dependents: Vec<RelatedResult>,
    /// What a bound left out.
    pub cut_off: Vec<String>,
    /// Why finding no callers does not show that there are none.
    pub unknown_reason: String,
    /// The uses of the symbol asked for.
    pub symbol_references: Option<ReferenceResult>,
    /// The symbol asked for is neither defined nor used in the index.
    pub symbol_missing: bool,
    /// Indexed names close to a symbol without a definition, each as
    /// `name (file:line)`.
    pub similar_symbols: Vec<String>,
    pub exported_symbols: Vec<Symbol>,
}

/// The tests a change calls for.
#[derive(Default)]
pub(crate) struct TestsToRun {
    /// Test files that call into the change.
    pub reached: BTreeSet<String>,
    /// For changed files whose calls reach no test: the tests that import
    /// them or are named after them.
    pub by_import: BTreeSet<String>,
}

/// One symbol whose uses are looked up.
#[derive(Clone, Debug)]
struct Target {
    /// As searched: `Type.name` for a method.
    symbol: String,
    name: String,
    parent: String,
    /// The defining file.
    file: usize,
    /// A directory or file outside which nothing can use it, or "".
    scope: String,
    /// Stands in for a method that implements or overrides it.
    through: bool,
    /// As [`CallSite::one_of`].
    one_of: usize,
    /// Only uses that construct the class count.
    construction: bool,
    /// For a Java method with overloads: the parameter counts of those meant,
    /// and whether each takes more. Empty where any call may be of them.
    arities: Vec<(usize, bool)>,
    /// Nothing defines it, so the callers of its callers are not looked up.
    undefined: bool,
    /// The call it was found by is not established, so none of its own callers
    /// is either.
    guessed: bool,
}

#[derive(Default)]
struct Walked {
    sites: Vec<CallSite>,
    dispatched: Vec<CallSite>,
    dispatched_total: usize,
    unverified: Vec<ReferenceHit>,
    unverified_total: usize,
    /// Unfollowed uses outside tests.
    unverified_code: usize,
    cut: Vec<String>,
    /// The result for the first target.
    first: Option<ReferenceResult>,
}

/// What one walk has worked out about the index.
struct Walker<'a> {
    index: &'a Indexer,
    snapshot: &'a Snapshot,
    files: &'a [Arc<FileSnapshot>],
    types: Arc<TypeIndex>,
    shared: Shared,
    importers: OnceLock<Vec<Vec<usize>>>,
    reach: Mutex<HashMap<usize, Arc<HashSet<usize>>>>,
    /// For a name: how many places define it as a function or value, and how
    /// many files export it.
    definitions: Mutex<HashMap<String, (usize, usize)>>,
    /// The [`Nesting`] of each file asked about.
    nesting: Mutex<HashMap<usize, Arc<Nesting>>>,
    /// Go's interfaces: their file, name, and methods.
    interfaces: OnceLock<Vec<(usize, &'a str, Vec<&'a str>)>>,
    cancel: Cancel,
}

impl Indexer {
    /// The blast radius of modifying a file or symbol: the functions that call
    /// into it by hop, the tests among them, and what imports the file without
    /// a call found. `None` when the file is not indexed.
    pub fn analyze_impact(&self, options: &ImpactOptions) -> Option<ImpactReport> {
        let file = self.get_file_info(&options.file_path)?;
        let depth = match options.depth {
            0 => DEFAULT_DEPTH,
            depth => depth,
        };
        let snapshot = self.snapshot();
        let walker = Walker::new(self, &snapshot);
        let at = walker.types.position(&file.path)?;
        let mut report = ImpactReport {
            target_file: file.path.clone(),
            target_symbol: options.symbol.trim().to_string(),
            depth,
            exported_symbols: file
                .symbols
                .iter()
                .filter(|s| s.exported)
                .cloned()
                .collect(),
            ..ImpactReport::default()
        };

        let targets = if report.target_symbol.is_empty() {
            walker.file_targets(at)
        } else {
            match walker.unindexed(at, &report.target_symbol) {
                true => Vec::new(),
                false => vec![walker.named_target(at, &report.target_symbol)],
            }
        };
        report.targets = targets.iter().map(|t| t.symbol.clone()).collect();
        // Language servers are asked about a named symbol only: a file's
        // symbols would each wait for them.
        let servers = (!report.target_symbol.is_empty()).then_some(options.deadline);
        let whole_file = report.target_symbol.is_empty();
        let walked = walker.walk(
            targets.clone(),
            depth,
            Instant::now()
                + if options.exhaustive {
                    UNBOUNDED_TIME
                } else {
                    ANALYSIS_TIME
                },
            servers,
            whole_file,
        );

        if let Some(references) = walked.first.filter(|_| !report.target_symbol.is_empty()) {
            if references.definitions.is_empty() {
                report.symbol_missing =
                    references.total_hits == 0 && references.unconfirmed_total == 0;
                report.similar_symbols = self.similar_symbols(&report.target_symbol);
            } else if let Some(target) = targets.first() {
                report.implementations = walker.implementations(target);
            }
            report.symbol_references = Some(references);
        }
        report.callers = walked.sites;
        report.dispatched = walked.dispatched;
        report.dispatched_total = walked.dispatched_total;
        report.unverified = walked.unverified;
        report.unverified_total = walked.unverified_total;
        report.cut_off.extend(walked.cut);
        report.affected_tests = report
            .callers
            .iter()
            .filter(|site| site.is_test)
            .map(|site| site.file_path.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let dependents = self.get_related(&file.path, depth, "dependents");
        let has_dependents = !dependents.is_empty();
        let mut tests = BTreeSet::new();
        for dependent in dependents {
            if is_test_path(&dependent.file_path) {
                tests.insert(dependent.file_path);
            } else if dependent.distance == 1 {
                report.direct_dependents.push(dependent.file_path);
            } else {
                report.transitive_dependents.push(dependent);
            }
        }
        report.direct_dependents.sort();
        tests.extend(walker.tests_by_name(&file));
        for test in &report.affected_tests {
            tests.remove(test);
        }
        report.uncalled_tests = tests.into_iter().collect();

        if report.callers.is_empty() {
            report.unknown_reason = walker.unknown_reason(&report, &targets, has_dependents);
        }
        if !report.target_symbol.is_empty() && targets.is_empty() {
            report.unknown_reason = "it is declared in an anonymous class or object literal, \
                                     which is not indexed, so calls of it cannot be told from \
                                     others of the name"
                .to_string();
        }
        // Nothing found in an index that lacks files is not nothing to find.
        let no_code_caller = report.callers.iter().all(|site| site.is_test);
        if no_code_caller && report.unknown_reason.is_empty() && self.incomplete_note().is_some() {
            report.unknown_reason = "the index does not hold every file".to_string();
        }
        report.risk_level = risk(&report, walked.unverified_code);
        Some(report)
    }

    /// The tests that call into the changed symbols of each file, or into any
    /// of a file's public and top-level symbols where none are named, for
    /// review and edit notes: within tighter bounds than
    /// [`Indexer::analyze_impact`]. Where no call reaches a test, those that
    /// import the file or are named after it.
    pub(crate) fn tests_to_run(&self, changes: &[(String, Vec<String>)]) -> TestsToRun {
        let until = Instant::now() + SIDE_NOTE_TIME;
        let mut found = TestsToRun::default();
        let snapshot = self.snapshot();
        let walker = Walker::new(self, &snapshot);
        for (path, symbols) in changes {
            let Some(at) = walker.types.position(path) else {
                continue;
            };
            let file = &walker.files[at];
            let targets = if symbols.is_empty() {
                walker.file_targets(at)
            } else {
                let named = symbols.iter();
                named.map(|name| walker.named_target(at, name)).collect()
            };
            let walked = walker.walk(targets, DEFAULT_DEPTH, until, None, true);
            let reached: Vec<String> = walked
                .sites
                .into_iter()
                .filter(|site| site.is_test)
                .map(|site| site.file_path)
                .collect();
            if reached.is_empty() {
                let importers = self.get_related(path, DEFAULT_DEPTH, "dependents");
                let importers = importers.into_iter().map(|d| d.file_path);
                found.by_import.extend(
                    importers
                        .chain(walker.tests_by_name(file))
                        .filter(|test| is_test_path(test)),
                );
            }
            found.reached.extend(reached);
        }
        found.by_import.retain(|test| !found.reached.contains(test));
        found
    }
}

/// The level of risk a report's callers show.
fn risk(report: &ImpactReport, unverified_code: usize) -> &'static str {
    let code = report.callers.iter().filter(|s| !s.is_test);
    let functions: HashSet<(&str, &str)> = code
        .clone()
        .map(|s| (s.file_path.as_str(), s.caller.as_str()))
        .collect();
    let direct: HashSet<&str> = code
        .filter(|s| s.hop == 1 && s.file_path != report.target_file)
        .map(|s| s.file_path.as_str())
        .collect();
    let (functions, direct) = (functions.len(), direct.len());
    let undefined = report
        .symbol_references
        .as_ref()
        .is_some_and(|r| r.definitions.is_empty());
    if report.symbol_missing || undefined {
        "unknown"
    } else if functions >= 25 || direct >= 10 {
        "critical"
    } else if functions >= 10 || direct >= 5 {
        "high"
    } else if functions >= 3 || direct >= 2 {
        "medium"
    } else if functions == 0
        && (!report.unknown_reason.is_empty()
            || report.callers.is_empty() && report.unverified_total > 0
            || unverified_code > 0
            || report.dispatched.iter().any(|s| !s.is_test)
            || !report.cut_off.is_empty())
    {
        // Some caller may be among what could not be followed.
        "unknown"
    } else {
        "low"
    }
}

impl<'a> Walker<'a> {
    fn new(index: &'a Indexer, snapshot: &'a Snapshot) -> Self {
        let files = &snapshot.files;
        let types = index
            .type_index
            .get_or_build(snapshot.generation, || TypeIndex::build(files));
        Walker {
            index,
            snapshot,
            files,
            shared: Shared::new(files.len()),
            types,
            importers: OnceLock::new(),
            reach: Mutex::default(),
            definitions: Mutex::default(),
            nesting: Mutex::default(),
            interfaces: OnceLock::new(),
            cancel: Cancel::current(),
        }
    }

    /// The target for a symbol asked for by name in the file at `at`.
    fn named_target(&self, at: usize, symbol: &str) -> Target {
        let file = &self.files[at];
        let (parent, name) = split_qualified(symbol);
        let defined: Vec<&Symbol> = file
            .symbols
            .iter()
            .filter(|s| s.name == name && (parent.is_empty() || s.parent == parent))
            .collect();
        if let Some(&first) = defined.first() {
            // A bare name that the file defines in one type only means that
            // method.
            if defined.iter().all(|s| s.parent == first.parent) {
                return self.target(at, first);
            }
        }
        // A bare name also held by a method means the top-level definition.
        if let Some(&top) = defined.iter().find(|s| s.parent.is_empty()) {
            return self.target(at, top);
        }
        // Defined elsewhere, or nowhere, or in several types of this file.
        let elsewhere = || {
            self.files.iter().any(|f| {
                f.symbols
                    .iter()
                    .any(|s| s.name == name && (parent.is_empty() || s.parent == parent))
            })
        };
        Target {
            symbol: symbol.to_string(),
            name: name.to_string(),
            parent: parent.to_string(),
            file: at,
            scope: String::new(),
            through: false,
            one_of: 0,
            construction: false,
            arities: Vec::new(),
            undefined: defined.is_empty() && !elsewhere(),
            guessed: false,
        }
    }

    /// Whether the file declares `symbol` only where nothing indexes it, in an
    /// anonymous class or an object literal.
    fn unindexed(&self, at: usize, symbol: &str) -> bool {
        let file = &self.files[at];
        let (_, name) = split_qualified(symbol);
        !name.is_empty()
            && !file.symbols.iter().any(|s| s.name == name)
            && file.content.split('\n').any(|line| {
                super::find_identifier(line, name)
                    .is_some_and(|column| declares_unindexed(&file.language, line, column))
            })
    }

    /// The target for one defined symbol.
    fn target(&self, at: usize, symbol: &Symbol) -> Target {
        let file = &self.files[at];
        let mut target = Target {
            symbol: symbol.qualified_name(),
            name: symbol.name.clone(),
            parent: symbol.parent.clone(),
            file: at,
            scope: String::new(),
            through: false,
            one_of: 0,
            construction: false,
            arities: Vec::new(),
            undefined: false,
            guessed: false,
        };
        if is_constructor(file, symbol) {
            target.symbol.clone_from(&symbol.parent);
            target.name.clone_from(&symbol.parent);
            target.parent.clear();
            target.construction = true;
            return target;
        }
        // Where nothing outside can name it, nothing outside is read.
        let first_line = || file.line(symbol.location.line);
        let lower = symbol
            .name
            .starts_with(|c: char| c.is_lowercase() || c == '_');
        if file.language == "java" && first_line().trim_start().starts_with("private ") {
            target.scope.clone_from(&file.path);
        } else if file.language == "go" && lower {
            let directory = util::dir(&file.path);
            if directory != "." {
                target.scope = directory;
            }
        }
        target
    }

    /// Whether a use the search attributed to `label`, a `Type.name` or a
    /// `file:line`, is of `target`.
    fn is_of(&self, label: &str, target: &Target) -> bool {
        let path = self.files[target.file].path.as_str();
        match label.rsplit_once(':') {
            Some((file, line)) if line.parse::<usize>().is_ok() => file == path,
            _ => label.rsplit_once('.').is_none_or(|(owner, _)| {
                owner == target.parent
                    // A bare name that several types of the file declare.
                    || target.parent.is_empty()
                        && !self.files[target.file]
                            .symbols
                            .iter()
                            .any(|s| s.name == target.name && s.parent.is_empty())
            }),
        }
    }

    /// The function declaring a nested target, with the site saying so.
    fn declarer(&self, target: &Target, hop: usize) -> Option<(CallSite, (usize, &'a Symbol))> {
        let file = &self.files[target.file];
        let symbol = file
            .symbols
            .iter()
            .find(|s| s.name == target.name && s.parent == target.parent)?;
        if !is_function(&symbol.kind) {
            return None;
        }
        let (start, end) = line_span(symbol);
        let outer = file
            .symbols
            .iter()
            .filter(|s| {
                let (from, to) = line_span(s);
                is_function(&s.kind) && from < start && end <= to
            })
            .min_by_key(|s| {
                let (from, to) = line_span(s);
                to - from
            })?;
        let site = CallSite {
            file_path: file.path.clone(),
            line: symbol.location.line,
            caller: outer.qualified_name(),
            calls: target.symbol.clone(),
            hop,
            declares: true,
            is_test: is_test_path(&file.path),
            ..CallSite::default()
        };
        Some((site, (target.file, outer)))
    }

    /// The target for a function found calling into the change.
    fn caller_target(&self, at: usize, symbol: &Symbol) -> Target {
        let file = &self.files[at];
        let mut target = self.target(at, symbol);
        // A function inside another is mostly used only there; a name defined
        // nowhere else may also be handed out and used elsewhere.
        if is_function(&symbol.kind)
            && self.nesting(at).holds(symbol)
            && self.defined(&symbol.name) > 1
        {
            target.scope.clone_from(&file.path);
        }
        // A call passes as many arguments as the overload it means takes.
        if file.language == "java" && !target.construction {
            let overloads = file
                .symbols
                .iter()
                .filter(|s| s.name == symbol.name && s.parent == symbol.parent)
                .count();
            if overloads > 1 {
                target.arities.extend(parameters(file, symbol));
            }
        }
        target
    }

    fn nesting(&self, at: usize) -> Arc<Nesting> {
        let mut known = self.nesting.lock().unwrap_or_else(PoisonError::into_inner);
        let made = || Arc::new(Nesting::of(&self.files[at]));
        known.entry(at).or_insert_with(made).clone()
    }

    /// The public and top-level symbols of a file, the most called kinds
    /// first.
    fn file_targets(&self, at: usize) -> Vec<Target> {
        let file = &self.files[at];
        let nesting = self.nesting(at);
        let mut found: Vec<(u8, usize, &Symbol)> = file
            .symbols
            .iter()
            .filter(|s| !nesting.holds(s) && !is_implicit(file, s))
            .filter_map(|s| {
                let function = is_function(&s.kind);
                let value = matches!(s.kind.as_str(), "constant" | "variable");
                let rank = match (function, value, s.exported) {
                    (true, _, true) => 0,
                    (false, false, true) => 1,
                    (true, _, false) => 2,
                    (false, false, false) if s.parent.is_empty() => 3,
                    (false, true, true) => 4,
                    _ => return None,
                };
                Some((rank, s.location.line, s))
            })
            .collect();
        found.sort_by_key(|&(rank, line, _)| (rank, line));
        let mut seen = HashSet::new();
        found.retain(|(_, _, s)| seen.insert(s.qualified_name()));
        let targets = found.into_iter();
        targets.map(|(_, _, s)| self.target(at, s)).collect()
    }

    /// The uses of `targets`, and of the functions making them, to `depth`.
    /// Language servers are asked about the first targets when `servers` holds
    /// their deadline. `many` first targets are bounded as callers are. Past
    /// `until` no further symbol is looked up.
    fn walk(
        &self,
        targets: Vec<Target>,
        depth: usize,
        until: Instant,
        servers: Option<Option<Instant>>,
        many: bool,
    ) -> Walked {
        let mut walked = Walked::default();
        // The code of the files whose argument lists were counted.
        let mut code: HashMap<usize, Vec<String>> = HashMap::new();
        // The symbols looked up, and where the change itself is.
        let mut queried: HashSet<(usize, String)> =
            targets.iter().map(|t| (t.file, t.symbol.clone())).collect();
        let changed = queried.clone();
        let mut reached: HashSet<(usize, String)> = HashSet::new();
        let mut lines: HashSet<(usize, usize)> = HashSet::new();
        let mut level = targets;
        // The hop each caller is listed at, and what has a use listed.
        let mut listed: HashMap<(usize, String), usize> = HashMap::new();
        let mut called: HashSet<String> = HashSet::new();
        for hop in 1..=depth {
            if level.is_empty() || self.cancel.requested() {
                break;
            }
            let stand_ins: Vec<Target> = level
                .iter()
                .flat_map(|t| self.stand_ins(t))
                .filter(|t| queried.insert((t.file, t.symbol.clone())))
                .collect();
            level.extend(stand_ins);
            let bounded = hop > 1 || many;
            let names: Vec<&str> = level.iter().map(|t| t.name.as_str()).collect();
            let naming = naming(self.files, &names, &self.cancel);
            let results = self.search(&level, naming.as_deref(), hop, servers, bounded, until);
            let skipped = results.iter().filter(|r| r.is_none()).count();
            if skipped > 0 {
                walked.cut.push(format!(
                    "time ran out: the uses of {skipped} symbols at hop {hop} were not looked up (a limit over 200 waits for all)"
                ));
            }
            let mut next: Vec<(bool, bool, usize, usize, Target)> = Vec::new();
            let mut queued: HashMap<(usize, String), usize> = HashMap::new();
            for (position, (target, found)) in level.iter().zip(results).enumerate() {
                let Some((mut result, narrowed)) = found else {
                    continue;
                };
                if narrowed {
                    walked.cut.push(format!(
                        "{} is a common name: only files that can import it were searched for its callers",
                        target.symbol
                    ));
                }
                if position == 0 && hop == 1 {
                    walked.first = Some(result.clone());
                }
                // What a server did not report is matched by name only.
                for mut hit in std::mem::take(&mut result.unconfirmed) {
                    hit.by_name = true;
                    result.references.push(hit);
                }
                for hit in result.references.iter().chain(&result.test_refs) {
                    let Some(at) = self.types.position(&hit.file_path) else {
                        continue;
                    };
                    let file = &self.files[at];
                    if hit.kind == "import"
                        || !hit.target.is_empty() && !self.is_of(&hit.target, target)
                        || lines.contains(&(at, hit.line))
                        || !self.can_use(at, target.file)
                    {
                        continue;
                    }
                    let raw = file.line(hit.line);
                    let column = hit.column.saturating_sub(1);
                    let name = if hit.alias.is_empty() {
                        &target.name
                    } else {
                        &hit.alias
                    };
                    if names_package(raw)
                        || declares_unindexed(&file.language, raw, column)
                        || hit.kind == "reference" && in_import_list(file, hit.line)
                        || target.construction && !constructs(raw, column, hit.kind)
                        || hit.kind == "call" && !self.arity_fits(&mut code, target, at, hit)
                    {
                        continue;
                    }
                    if hit.by_name && !self.follows(target, at, hit, name) {
                        if hop == 1 && !target.through {
                            walked.unverified_total += 1;
                            walked.unverified_code += usize::from(!hit.is_test);
                            if walked.unverified.len() < MAX_UNVERIFIED {
                                walked.unverified.push(hit.clone());
                            }
                        }
                        continue;
                    }
                    let holder = function_at(file, hit.line);
                    let caller = holder
                        .or_else(|| enclosing_symbol(file, hit.line))
                        .map(Symbol::qualified_name)
                        .unwrap_or_default();
                    // The change calling itself is not a caller of it.
                    if !caller.is_empty() && changed.contains(&(at, caller.clone())) {
                        continue;
                    }
                    lines.insert((at, hit.line));
                    let first = target.one_of > 0 || reached.insert((at, caller.clone()));
                    let site = CallSite {
                        file_path: file.path.clone(),
                        line: hit.line,
                        caller: caller.clone(),
                        calls: target.symbol.clone(),
                        hop,
                        through: target.through,
                        one_of: target.one_of,
                        declares: false,
                        by_name: hit.by_name,
                        confirmed: hit.typed && !hit.by_name && !target.through && !target.guessed,
                        is_test: hit.is_test,
                    };
                    let guessed = !site.confirmed;
                    // Which of many implementations runs is anyone's guess.
                    if target.one_of > 0 {
                        walked.dispatched_total += 1;
                        if walked.dispatched.len() < MAX_DISPATCHED {
                            walked.dispatched.push(site);
                        }
                        lines.remove(&(at, hit.line));
                        continue;
                    }
                    // A function already listed at an earlier hop stays there.
                    let at_hop = *listed.entry((at, caller.clone())).or_insert(hop);
                    if !first && at_hop < hop {
                        continue;
                    }
                    called.insert(site.calls.clone());
                    walked.sites.push(site);
                    // A type that only names another in passing does not call it.
                    let passing = hit.kind == "reference" && self.is_type(target);
                    let Some(holder) = holder.filter(|_| hop < depth && !target.undefined) else {
                        continue;
                    };
                    let guess_on_guess = hit.by_name && self.defined(&holder.name) > 1;
                    if passing
                        || guess_on_guess
                        || is_implicit(file, holder)
                        || is_test_entry(file, holder)
                    {
                        continue;
                    }
                    let mut following = self.caller_target(at, holder);
                    following.guessed = guessed;
                    // Overloads reached at one hop are searched together.
                    let pending = queued.get(&(at, following.symbol.clone()));
                    if let Some(&pending) = pending {
                        let pending = &mut next[pending];
                        // One sure way to it is enough.
                        pending.4.guessed &= following.guessed;
                        if following.arities.is_empty() {
                            pending.4.arities.clear();
                        } else if !pending.4.arities.is_empty() {
                            pending.4.arities.extend(following.arities);
                        }
                    } else if queried.insert((at, following.symbol.clone())) {
                        queued.insert((at, following.symbol.clone()), next.len());
                        next.push((hit.is_test, hit.by_name, at, hit.line, following));
                    }
                }
            }
            // A function inside another with no use found is still reached
            // through the one declaring it.
            for target in &level {
                if target.through || called.contains(&target.symbol) {
                    continue;
                }
                let Some((site, outer)) = self.declarer(target, hop) else {
                    continue;
                };
                let at = outer.0;
                if changed.contains(&(at, site.caller.clone()))
                    || !reached.insert((at, site.caller.clone()))
                {
                    continue;
                }
                let is_test = site.is_test;
                let line = site.line;
                listed.entry((at, site.caller.clone())).or_insert(hop);
                called.insert(site.calls.clone());
                walked.sites.push(site);
                let following = self.caller_target(at, outer.1);
                if hop < depth
                    && !is_test_entry(&self.files[at], outer.1)
                    && queried.insert((at, following.symbol.clone()))
                {
                    next.push((is_test, false, at, line, following));
                }
            }
            next.sort_by_key(|&(is_test, by_name, at, line, _)| (is_test, by_name, at, line));
            level = next.into_iter().map(|n| n.4).collect();
        }
        walked
            .sites
            .sort_by(|a, b| (a.hop, &a.file_path, a.line).cmp(&(b.hop, &b.file_path, b.line)));
        walked.cut.dedup();
        walked
    }

    /// The uses of each target, and whether only part of the project was read
    /// for it. A `bounded` search reads only importers for a widely used name,
    /// and gives `None` where time ran out first.
    fn search(
        &self,
        targets: &[Target],
        naming: Option<&[Vec<usize>]>,
        hop: usize,
        servers: Option<Option<Instant>>,
        bounded: bool,
        until: Instant,
    ) -> Vec<Option<(ReferenceResult, bool)>> {
        let provider = servers.filter(|_| hop == 1).and_then(|deadline| {
            let provider = self.index.precise.read();
            let provider = provider.unwrap_or_else(PoisonError::into_inner).clone();
            provider.map(|p| (p, deadline))
        });
        let searches: Vec<_> = targets
            .par_iter()
            .enumerate()
            .map(|(position, target)| {
                if bounded && Instant::now() > until {
                    return None;
                }
                let options = ReferenceOptions {
                    symbol: target.symbol.clone(),
                    file_path: self.files[target.file].path.clone(),
                    scope: target.scope.clone(),
                    include_tests: true,
                    limit: usize::MAX,
                    deadline: provider.as_ref().and_then(|p| p.1),
                    names_only: provider.is_none(),
                };
                let among = bounded.then(|| self.reach(target.file));
                let bounds = Bounds {
                    limit: usize::MAX,
                    among: among.as_deref().map(|files| (files, WIDE_NAME)),
                    naming: naming.map(|naming| naming[position].as_slice()),
                };
                Some(self.index.name_search(
                    self.snapshot,
                    &options,
                    provider.is_some(),
                    &self.cancel,
                    &bounds,
                ))
            })
            .collect();
        let skipped: Vec<bool> = searches.iter().map(Option::is_none).collect();
        let mut searches: Vec<_> = searches.into_iter().flatten().collect();
        if let Some((provider, _)) = provider {
            self.index
                .refine(provider, self.files, &mut searches, &self.cancel);
        }
        let mut results = searches.into_iter().map(|search| {
            let narrowed = search.narrowed;
            (summarize(search), narrowed)
        });
        skipped
            .into_iter()
            .map(|skipped| if skipped { None } else { results.next() })
            .collect()
    }

    /// Whether code of the file at `from` can use what `definition` declares:
    /// a name shared with another language means something else there, unless
    /// code is generated from it, as from a schema.
    fn can_use(&self, from: usize, definition: usize) -> bool {
        let defines = self.files[definition].language.as_str();
        matches!(defines, "proto" | "graphql" | "sql")
            || language_family(&self.files[from].language) == language_family(defines)
    }

    /// Whether a call passes as many arguments as an overload `target` means
    /// takes; true where that cannot be told.
    fn arity_fits(
        &self,
        code: &mut HashMap<usize, Vec<String>>,
        target: &Target,
        at: usize,
        hit: &ReferenceHit,
    ) -> bool {
        if target.arities.is_empty() {
            return true;
        }
        let lines = code.entry(at).or_insert_with(|| {
            let text = CodeText::new(&self.files[at]);
            text.code().split('\n').map(str::to_string).collect()
        });
        let start = hit.line.saturating_sub(1);
        let following = lines.iter().skip(start).take(MAX_CALL_LINES);
        let passed = arguments(following.map(String::as_str), hit.column.saturating_sub(1));
        passed.is_none_or(|passed| {
            target
                .arities
                .iter()
                .any(|&(takes, more)| passed == takes || more && passed + 1 >= takes)
        })
    }

    /// Whether a use by name alone, on a receiver that could not be typed, is
    /// likely enough a use of `target` to follow.
    fn follows(&self, target: &Target, at: usize, hit: &ReferenceHit, name: &str) -> bool {
        let file = &self.files[at];
        let raw = file.line(hit.line);
        let column = hit.column.saturating_sub(1).min(raw.len());
        let before = raw.get(..column).unwrap_or_default().trim_end();
        let member = before.ends_with('.') && !before.ends_with("..");
        let after = raw.get(column + name.len()..).unwrap_or_default();
        // A generic call split over lines is read as a reference.
        let call = hit.kind == "call" || after.starts_with('<');
        let method = !target.parent.is_empty();
        match Family::of(&file.language) {
            // Their types are read well: a name that stays untyped is nearly
            // always another type's, such as the standard library's.
            Some(Family::Go | Family::Java | Family::Rust) => false,
            Some(family @ (Family::Script | Family::Python)) if method => {
                member
                    && call
                    && (resembles(receiver(before), &target.parent)
                        // Every list, map, and promise has a `get` or `then`.
                        || !built_in(family, name)
                            && self.reaches(at, target.file)
                            && (family == Family::Script || self.defined(name) == 1))
            }
            Some(Family::Script | Family::Python) => {
                self.defined(name) == 1 && self.reaches(at, target.file)
                    || call
                        && !member
                        && self.exported(name) == 1
                        && imports_name(&file.content, name)
            }
            None => {
                call && (self.defined(name) == 1 || method && file.content.contains(&target.parent))
            }
        }
    }

    /// How many places define `name` as a function or value, overloads in one
    /// type counted once.
    fn defined(&self, name: &str) -> usize {
        self.definitions_of(name).0
    }

    /// How many files export a function or value called `name` from their top
    /// level: what an import of it can mean.
    fn exported(&self, name: &str) -> usize {
        self.definitions_of(name).1
    }

    fn definitions_of(&self, name: &str) -> (usize, usize) {
        let known = self.definitions.lock();
        if let Some(&counts) = known.unwrap_or_else(PoisonError::into_inner).get(name) {
            return counts;
        }
        let counts = self
            .files
            .par_iter()
            .map(|file| {
                let mut parents = HashSet::new();
                let mut exported = false;
                for symbol in &file.symbols {
                    let value = matches!(symbol.kind.as_str(), "constant" | "variable");
                    if symbol.name == name && (is_function(&symbol.kind) || value) {
                        parents.insert(symbol.parent.as_str());
                        exported |= symbol.exported && symbol.parent.is_empty();
                    }
                }
                (parents.len(), usize::from(exported))
            })
            .reduce(|| (0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        self.definitions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.to_string(), counts);
        counts
    }

    fn reaches(&self, from: usize, definition: usize) -> bool {
        self.reach(definition).contains(&from)
    }

    /// The files that can see a definition: its own, those importing it
    /// directly or through others, and, where a package shares its names,
    /// their neighbours.
    fn reach(&self, definition: usize) -> Arc<HashSet<usize>> {
        let known = self.reach.lock();
        if let Some(found) = known
            .unwrap_or_else(PoisonError::into_inner)
            .get(&definition)
        {
            return found.clone();
        }
        let importers = self.importers.get_or_init(|| {
            let mut importers = vec![Vec::new(); self.files.len()];
            for (at, file) in self.files.iter().enumerate() {
                for dependency in &file.resolved_imports {
                    if let Some(target) = self.types.position(dependency) {
                        importers[target].push(at);
                    }
                }
            }
            importers
        });
        let mut found = HashSet::new();
        let mut level = vec![definition];
        for _ in 0..=REACH_HOPS {
            let mut next = Vec::new();
            for at in level {
                if !found.insert(at) {
                    continue;
                }
                next.extend(importers[at].iter().copied());
                let family = Family::of(&self.files[at].language);
                if let Some(family @ (Family::Go | Family::Java | Family::Rust)) = family {
                    let directory = self.types.directory(at);
                    found.extend(self.types.in_directory(family, directory));
                }
            }
            level = next;
        }
        let found = Arc::new(found);
        self.reach
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(definition, found.clone());
        found
    }

    fn evaluator(&self) -> Evaluator<'_> {
        Evaluator::new(self.files, &self.types, &self.shared)
    }

    /// Whether the target is a type rather than something called.
    fn is_type(&self, target: &Target) -> bool {
        let mut defined = self.files[target.file]
            .symbols
            .iter()
            .filter(|s| s.name == target.name && s.parent == target.parent)
            .peekable();
        !target.construction
            && defined.peek().is_some()
            && defined.all(|s| {
                matches!(
                    s.kind.as_str(),
                    "class" | "struct" | "interface" | "type" | "enum" | "trait" | "record"
                )
            })
    }

    /// The interface and base methods a call may go through to reach a method.
    /// Whether every method `name` that `parent` declares in the file is
    /// private, so that no subclass can override it.
    fn private(&self, at: usize, parent: &str, name: &str) -> bool {
        let file = &self.files[at];
        let mut declared = file
            .symbols
            .iter()
            .filter(|s| s.parent == parent && s.name == name)
            .peekable();
        declared.peek().is_some()
            && declared.all(|symbol| match file.language.as_str() {
                // Java and TypeScript say so before the name.
                "java" | "ts" => file
                    .line(symbol.location.line)
                    .split(name)
                    .next()
                    .is_some_and(|head| head.split_whitespace().any(|w| w == "private")),
                "py" => name.starts_with("__") && !name.ends_with("__"),
                _ => false,
            })
    }

    fn stand_ins(&self, target: &Target) -> Vec<Target> {
        if target.parent.is_empty() || target.through || target.undefined {
            return Vec::new();
        }
        let file = &self.files[target.file];
        let Some(family) = Family::of(&file.language) else {
            return Vec::new();
        };
        // A private method overrides nothing.
        if self.private(target.file, &target.parent, &target.name) {
            return Vec::new();
        }
        let mut owners: Vec<(usize, String)> = Vec::new();
        if family == Family::Go {
            owners = self.go_interfaces(target);
        } else {
            let evaluator = self.evaluator();
            if let Some(class) = evaluator.own(target.file, &target.parent) {
                let lineage = evaluator.lineage(&class);
                for base in lineage.types.iter().filter(|base| **base != class) {
                    let found = evaluator.lookup(base, &target.name);
                    if let Some(declared) = found.declarers.iter().find(|d| d.0 == *base) {
                        if self.private(declared.1, &base.name, &target.name) {
                            continue;
                        }
                        owners.push((declared.1, base.name.to_string()));
                    }
                }
            }
        }
        owners.sort();
        owners.dedup();
        owners
            .into_iter()
            .take(MAX_STAND_INS)
            .map(|(at, owner)| Target {
                symbol: format!("{owner}.{}", target.name),
                name: target.name.clone(),
                parent: owner,
                file: at,
                scope: String::new(),
                through: true,
                one_of: 0,
                construction: false,
                arities: Vec::new(),
                undefined: false,
                guessed: target.guessed,
            })
            .map(|mut stand_in| {
                let implementations = self.implementations(&stand_in).len();
                if implementations > NARROW_DISPATCH {
                    stand_in.one_of = implementations;
                }
                stand_in
            })
            .collect()
    }

    /// The Go interfaces with the method whose methods the receiver's type all
    /// has, by name.
    fn go_interfaces(&self, target: &Target) -> Vec<(usize, String)> {
        let directory = self.types.directory(target.file);
        let has: HashSet<&str> = self
            .types
            .in_directory(Family::Go, directory)
            .iter()
            .flat_map(|&at| &self.files[at].symbols)
            .filter(|s| s.parent == target.parent)
            .map(|s| s.name.as_str())
            .collect();
        let interfaces = self.interfaces.get_or_init(|| {
            let files = self.files.iter().enumerate();
            files
                .filter(|(_, f)| f.language == "go" && f.content.contains("interface"))
                .flat_map(|(at, file)| {
                    file.symbols
                        .iter()
                        .filter(|s| s.kind == "interface")
                        .map(move |interface| {
                            let methods = methods_of(file, &interface.name).collect();
                            (at, interface.name.as_str(), methods)
                        })
                })
                .collect()
        });
        interfaces
            .iter()
            .filter(|(_, name, methods)| {
                *name != target.parent
                    && methods.contains(&target.name.as_str())
                    && methods.iter().all(|method| has.contains(method))
            })
            .map(|&(at, name, _)| (at, name.to_string()))
            .collect()
    }

    /// The methods that implement or override the method asked for.
    fn implementations(&self, target: &Target) -> Vec<String> {
        if target.parent.is_empty() {
            return Vec::new();
        }
        let file = &self.files[target.file];
        let Some(family) = Family::of(&file.language) else {
            return Vec::new();
        };
        if self.private(target.file, &target.parent, &target.name) {
            return Vec::new();
        }
        let mut found: Vec<(usize, String)> = Vec::new();
        if family == Family::Go {
            let wanted: Vec<&str> = methods_of(file, &target.parent).collect();
            let interface = file
                .symbols
                .iter()
                .any(|s| s.kind == "interface" && s.name == target.parent);
            if !interface || wanted.is_empty() {
                return Vec::new();
            }
            // The methods of each type, by directory.
            let mut types: HashMap<(&str, &str), HashSet<&str>> = HashMap::new();
            for (at, file) in self.files.iter().enumerate() {
                if file.language != "go" {
                    continue;
                }
                for symbol in file.symbols.iter().filter(|s| !s.parent.is_empty()) {
                    let key = (self.types.directory(at), symbol.parent.as_str());
                    types.entry(key).or_default().insert(&symbol.name);
                }
            }
            for ((directory, owner), has) in types {
                if owner == target.parent || !wanted.iter().all(|m| has.contains(m)) {
                    continue;
                }
                for &at in self.types.in_directory(family, directory) {
                    let methods = self.files[at].symbols.iter();
                    for method in methods.filter(|s| s.parent == owner && s.name == target.name) {
                        let line = method.location.line;
                        found.push((at, format!("{owner}.{} ({line})", target.name)));
                    }
                }
            }
        } else {
            let evaluator = self.evaluator();
            let Some(class) = evaluator.own(target.file, &target.parent) else {
                return Vec::new();
            };
            for below in evaluator.descendants(std::slice::from_ref(&class)) {
                let methods = self.files[below.file].symbols.iter();
                for method in methods.filter(|s| *s.parent == *below.name && s.name == target.name)
                {
                    let line = method.location.line;
                    found.push((
                        below.file,
                        format!("{}.{} ({line})", below.name, target.name),
                    ));
                }
            }
        }
        found.sort();
        found.dedup();
        found
            .into_iter()
            .map(|(at, label)| match label.split_once(" (") {
                Some((method, line)) => {
                    format!("{method} ({}:{line}", self.files[at].path)
                }
                None => label,
            })
            .collect()
    }

    /// Tests that may exercise a file without importing it: named after it,
    /// or, in Go, anywhere in its package.
    fn tests_by_name(&self, file: &FileSnapshot) -> impl Iterator<Item = String> + 'a {
        let directory = util::dir(&file.path);
        let name = util::base(&file.path);
        let stem = name.strip_suffix(util::ext(name)).unwrap_or(name);
        let stem = stem.to_lowercase();
        let go = file.language == "go";
        self.files
            .iter()
            .filter(move |candidate| {
                if !is_test_path(&candidate.path) {
                    return false;
                }
                let named_after = util::base(&candidate.path).to_lowercase().contains(&stem);
                if util::dir(&candidate.path) == directory {
                    go || named_after
                } else {
                    named_after && stem.len() >= 4
                }
            })
            .map(|candidate| candidate.path.clone())
    }

    /// Why no caller was found does not mean there is none, or "".
    fn unknown_reason(
        &self,
        report: &ImpactReport,
        targets: &[Target],
        has_dependents: bool,
    ) -> String {
        let Some(at) = self.types.position(&report.target_file) else {
            return String::new();
        };
        let file = &self.files[at];
        if dependents_unknown(file, has_dependents) {
            return "callers cannot be told for this kind of file".to_string();
        }
        if report.unverified_total > 0 {
            return "uses by name alone could not be typed".to_string();
        }
        if file.degraded {
            return "the file was only partly parsed".to_string();
        }
        if targets.is_empty() {
            return if has_dependents {
                "the file declares no function or public symbol to follow".to_string()
            } else {
                String::new()
            };
        }
        if report.target_symbol.is_empty() {
            return String::new();
        }
        let defined: Vec<&Symbol> = file
            .symbols
            .iter()
            .filter(|s| {
                let (parent, name) = split_qualified(&report.target_symbol);
                s.name == name && (parent.is_empty() || s.parent == parent)
            })
            .collect();
        if defined.iter().any(|s| is_implicit(file, s)) {
            return "the runtime or framework calls it".to_string();
        }
        let text = CodeText::new(file);
        let code: Vec<&str> = text.code().split('\n').collect();
        if defined
            .iter()
            .any(|s| is_function(&s.kind) && decorated_start(file, &code, s) < s.location.line)
        {
            return "it is decorated or annotated: a framework may call it".to_string();
        }
        if let Some(target) = targets.first().filter(|t| !t.parent.is_empty()) {
            let evaluator = self.evaluator();
            let external = evaluator
                .own(target.file, &target.parent)
                .is_some_and(|class| evaluator.supertypes(&class).external);
            if external {
                return "its type extends or implements one outside the project, which may call it"
                    .to_string();
            }
        }
        String::new()
    }
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "function" | "async_function" | "method" | "async_method"
    )
}

/// A function, or a variable or constant holding one.
fn is_callable(file: &FileSnapshot, symbol: &Symbol) -> bool {
    is_function(&symbol.kind)
        || matches!(symbol.kind.as_str(), "constant" | "variable") && {
            let line = file.line(symbol.location.line);
            ["=>", "function", "lambda ", "func("]
                .iter()
                .any(|mark| line.contains(mark))
        }
}

/// The innermost function containing a line.
fn function_at(file: &FileSnapshot, line: usize) -> Option<&Symbol> {
    file.tightest(Around::Callable, line, |s| is_callable(file, s))
}

/// Whether a symbol is declared inside a function.
/// Where the functions of a file are, to tell quickly what is inside one.
struct Nesting {
    /// Each function's first line, in order, with the furthest any function
    /// starting there or above reaches.
    reach: Vec<(usize, usize)>,
}

impl Nesting {
    fn of(file: &FileSnapshot) -> Self {
        let functions = file.symbols.iter().filter(|s| is_function(&s.kind));
        let mut reach: Vec<(usize, usize)> = functions.map(line_span).collect();
        reach.sort_unstable();
        let mut furthest = 0;
        for (_, to) in &mut reach {
            furthest = furthest.max(*to);
            *to = furthest;
        }
        Nesting { reach }
    }

    /// Whether a function that starts above `symbol` ends no earlier than it.
    fn holds(&self, symbol: &Symbol) -> bool {
        let (start, end) = line_span(symbol);
        let above = self.reach.partition_point(|&(from, _)| from < start);
        above > 0 && self.reach[above - 1].1 >= end
    }
}

fn is_constructor(file: &FileSnapshot, symbol: &Symbol) -> bool {
    !symbol.parent.is_empty()
        && is_function(&symbol.kind)
        && match file.language.as_str() {
            "js" | "ts" => symbol.name == "constructor",
            "py" => symbol.name == "__init__",
            "java" | "cs" | "cpp" => symbol.name == symbol.parent,
            _ => false,
        }
}

/// Whether a function is called without being named: an entry point, or a
/// hook of the language.
fn is_implicit(file: &FileSnapshot, symbol: &Symbol) -> bool {
    let name = symbol.name.as_str();
    is_function(&symbol.kind)
        && match file.language.as_str() {
            "go" => symbol.parent.is_empty() && matches!(name, "main" | "init"),
            "py" => name.starts_with("__") && name.ends_with("__") && name != "__init__",
            "java" | "cs" => matches!(name, "main" | "Main"),
            "rs" | "c" | "cpp" => symbol.parent.is_empty() && name == "main",
            _ => false,
        }
}

/// Whether a function is a test that only a test runner calls.
fn is_test_entry(file: &FileSnapshot, symbol: &Symbol) -> bool {
    if !is_test_path(&file.path) {
        return false;
    }
    let name = symbol.name.as_str();
    match file.language.as_str() {
        "go" => ["Test", "Benchmark", "Fuzz", "Example"]
            .iter()
            .any(|prefix| name.starts_with(prefix)),
        "py" => name.starts_with("test_"),
        "java" | "kt" | "cs" => {
            let line = symbol.location.line;
            let mut above = line.saturating_sub(3).max(1)..=line;
            above.clone().any(|n| file.line(n).contains("Test"))
                && above.any(|n| file.line(n).contains('@'))
        }
        _ => false,
    }
}

/// The names of the methods an interface or type declares in its file.
fn methods_of<'a>(file: &'a FileSnapshot, owner: &'a str) -> impl Iterator<Item = &'a str> {
    file.symbols
        .iter()
        .filter(move |s| s.parent == owner)
        .map(|s| s.name.as_str())
}

/// How many parameters a method declares, and whether the last takes any
/// number of arguments.
fn parameters(file: &FileSnapshot, symbol: &Symbol) -> Option<(usize, bool)> {
    let text = CodeText::new(file);
    let start = symbol.location.line.saturating_sub(1);
    let declaration = text.code().split('\n').skip(start).take(MAX_CALL_LINES);
    let declaration: Vec<&str> = declaration.collect();
    let column = super::find_identifier(declaration.first()?, &symbol.name)?;
    let list = enclosed(declaration.into_iter(), column)?;
    Some((items(&list, true), list.contains("...")))
}

/// How many arguments the call at byte `column` of the first of `lines`
/// passes; `None` where that cannot be told.
fn arguments<'a>(lines: impl Iterator<Item = &'a str>, column: usize) -> Option<usize> {
    let list = enclosed(lines, column)?;
    // Without the types, `<` may open a type argument or compare.
    (!list.contains('<')).then(|| items(&list, false))
}

/// What the first parentheses after byte `column` of the first line enclose.
fn enclosed<'a>(lines: impl Iterator<Item = &'a str>, column: usize) -> Option<String> {
    let mut depth = 0usize;
    let mut list = String::new();
    for (number, line) in lines.enumerate() {
        let line = if number == 0 {
            line.get(column..)?
        } else {
            line
        };
        for c in line.chars() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => return None,
                ')' => depth -= 1,
                // Something else than a call, such as a method reference.
                ';' if depth == 0 => return None,
                _ => {}
            }
            if depth == 0 && c == ')' {
                return Some(list);
            }
            if depth > 1 || depth == 1 && c != '(' {
                list.push(c);
            }
        }
        list.push(' ');
    }
    None
}

/// The items of a comma-separated list, those inside brackets counted as one
/// with what holds them; `generics` when `<` and `>` are brackets too.
fn items(list: &str, generics: bool) -> usize {
    if list.trim().is_empty() {
        return 0;
    }
    let mut depth = 0isize;
    let mut count = 1;
    for c in list.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '<' if generics => depth += 1,
            '>' if generics => depth -= 1,
            ',' if depth == 0 => count += 1,
            _ => {}
        }
    }
    count
}

/// Whether the line names the file's package or namespace.
/// Whether the values a script or Python provides have methods of this name, so
/// that a call of it on an unknown value says little about a class's own.
fn built_in(family: Family, name: &str) -> bool {
    const SCRIPT: &str = " abort add all append apply assign bind call cancel catch \
        clear close concat connect count create decode delete destroy done emit encode end \
        entries error every exec filter finally find format forEach get has includes indexOf \
        info init join keys load log map match max min next off on once open parse pipe pop \
        push race read reduce reject remove replace reset resolve reverse run save send set \
        shift slice some sort splice split start stop stringify subscribe test then \
        toString trim unsubscribe update valueOf values warn write ";
    const PYTHON: &str = " add append clear close copy count decode encode extend find format \
        get index insert items join keys lower open pop read remove replace run send set \
        sort split start stop strip update upper values write ";
    let list = match family {
        Family::Script => SCRIPT,
        Family::Python => PYTHON,
        _ => return false,
    };
    list.split_ascii_whitespace().any(|word| word == name)
}

fn names_package(raw: &str) -> bool {
    let line = raw.trim_start();
    line.starts_with("package ") || line.starts_with("namespace ")
}

/// Whether the line declares a method of an anonymous class or an object
/// literal, which has no symbol, rather than calls it.
fn declares_unindexed(language: &str, raw: &str, column: usize) -> bool {
    let java = language == "java";
    if !java && !matches!(language, "js" | "ts") {
        return false;
    }
    let (Some(before), Some(from)) = (raw.get(..column), raw.get(column..)) else {
        return false;
    };
    let Some(open) = from.find('(') else {
        return false;
    };
    if !raw.trim_end().ends_with('{') || from[..open].contains([' ', '.', ')']) {
        return false;
    }
    // The parameter list closes on this line, and a body follows it.
    let mut depth = 0;
    let close = from[open..].char_indices().find(|&(_, c)| {
        depth += i32::from(c == '(') - i32::from(c == ')');
        depth == 0
    });
    let Some((close, _)) = close else {
        return false;
    };
    let rest = from[open + close + 1..].trim();
    let mut before = before.trim();
    // Annotations, with their arguments.
    while before.starts_with('@') {
        let end = match before.find([' ', '(']) {
            Some(at) if before[at..].starts_with('(') => before.find(')').map(|at| at + 1),
            found => found,
        };
        before = end.map_or("", |at| before[at..].trim_start());
    }
    if java {
        let word = before.rsplit([' ', '\t']).next().unwrap_or_default();
        !before.is_empty()
            && !before.ends_with('.')
            && !before.contains(['=', '('])
            && !["new", "return", "throw", "else", "case", "yield"].contains(&word)
            && (rest == "{" || rest.starts_with("throws "))
    } else {
        (rest == "{" || rest.starts_with(':'))
            && before.split_whitespace().all(|word| {
                matches!(
                    word,
                    "async"
                        | "static"
                        | "public"
                        | "private"
                        | "protected"
                        | "override"
                        | "get"
                        | "set"
                        | "*"
                )
            })
    }
}

/// Whether a line is one name of an import or export list spread over lines.
fn in_import_list(file: &FileSnapshot, line: usize) -> bool {
    if !matches!(file.language.as_str(), "js" | "ts" | "py") {
        return false;
    }
    let lines: Vec<&str> = file.content.split('\n').take(line).collect();
    let Some((last, above)) = lines.split_last() else {
        return false;
    };
    let listed = |text: &str| {
        let text = text.trim().trim_end_matches(',');
        text.split_whitespace().all(|word| {
            word == "as"
                || word == "type"
                || word
                    .chars()
                    .all(|c| c.is_alphanumeric() || "_$".contains(c))
        }) && text.split_whitespace().count() <= 4
    };
    if !listed(last) {
        return false;
    }
    let opener = above.iter().rev().take(60).find(|text| !listed(text));
    opener.is_some_and(|text| {
        let text = text.trim();
        (text.starts_with("import ") || text.starts_with("export ") || text.starts_with("from "))
            && text.ends_with(['{', '('])
    })
}

/// Whether the use at `column` makes an instance of the class named there.
fn constructs(raw: &str, column: usize, kind: &str) -> bool {
    let before = raw.get(..column).unwrap_or_default().trim_end();
    before.ends_with("new") || kind == "call"
}

/// The name a member is read from, "" where it is an expression.
fn receiver(before: &str) -> &str {
    let owner = before.trim_end_matches(['.', '?', '!']);
    let start = owner
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .map_or(0, |at| {
            at + owner[at..].chars().next().map_or(1, char::len_utf8)
        });
    &owner[start..]
}

/// The lower-case words of a camel-case or snake-case name of three letters or
/// more.
fn words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut found = Vec::new();
    let mut word = String::new();
    for (at, &c) in chars.iter().enumerate() {
        let boundary = !c.is_alphanumeric()
            || c.is_uppercase()
                && (at > 0 && chars[at - 1].is_lowercase()
                    || chars.get(at + 1).is_some_and(|n| n.is_lowercase()));
        if boundary && !word.is_empty() {
            found.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
    }
    found.push(word);
    found.retain(|word| word.len() >= 3);
    found
}

/// Whether a variable's name suggests it holds a value of the type, as
/// `wsClient` does of `WsClient`.
fn resembles(variable: &str, class: &str) -> bool {
    if variable.is_empty() {
        return false;
    }
    let wanted = words(class);
    variable.eq_ignore_ascii_case(class) || words(variable).iter().any(|w| wanted.contains(w))
}

/// Whether an import statement of the file names `name`.
fn imports_name(content: &str, name: &str) -> bool {
    let mut listing = false;
    content.lines().any(|line| {
        let line = line.trim();
        let opens = line.starts_with("import ")
            || line.starts_with("from ") && line.contains(" import ")
            || line.contains("require(");
        let named = (listing || opens) && super::find_identifier(line, name).is_some();
        listing = (listing || opens)
            && (line.ends_with('{') || line.ends_with('(') || listing && line.ends_with(','));
        named
    })
}
