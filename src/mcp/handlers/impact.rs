//! `analyze_impact`: what calls into a change by hop, the tests to run, and
//! what only imports it.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;

use super::navigation::not_indexed;
use super::notes;
use crate::indexer::{CallSite, CalleeSite, ImpactDirection, ImpactOptions, ImpactReport};
use crate::mcp::args::{self, Args};
use crate::mcp::{Runtime, ToolResult};
use crate::util::{group_paths, quote};

// What is listed of each kind. A `limit` asks for up to that many instead.

/// The files listed with calls at hop 1 and at each later hop.
const FIRST_HOP_FILES: usize = 40;
const LATER_HOP_FILES: usize = 25;
/// The callers listed of one file.
const CALLERS_PER_FILE: usize = 8;
/// The implementing and overriding methods listed.
const IMPLEMENTATIONS_LISTED: usize = 20;
/// The test files listed to run.
const TESTS_LISTED: usize = 200;
/// Importers without a call found: direct, through others, and tests.
const DIRECT_LISTED: usize = 30;
const INDIRECT_LISTED: usize = 10;
const UNCALLED_TESTS_LISTED: usize = 10;
/// Unfollowed uses named.
const UNVERIFIED_SHOWN: usize = 5;
/// Calls through widely implemented methods named.
const DISPATCHED_SHOWN: usize = 8;
/// The followed symbols of a file named.
const TARGETS_SHOWN: usize = 12;
/// The symbols named for one call.
const CALLED_SHOWN: usize = 3;

pub(crate) fn analyze_impact(runtime: &Runtime, args: &Args) -> ToolResult {
    impact(runtime, args).unwrap_or_else(|reply| reply)
}

fn impact(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    args::require(args, &["file_path"]).map_err(ToolResult::error)?;
    let index = runtime.fresh_index().map_err(ToolResult::error)?;
    let file_path = args::string(args, "file_path", "");
    runtime
        .resolve_path(file_path, false)
        .map_err(|e| ToolResult::error(format!("Invalid file path: {e}")))?;
    let direction_str = args::string(args, "direction", "callers");
    let direction = match direction_str {
        "callers" => ImpactDirection::Callers,
        "callees" => ImpactDirection::Callees,
        "both" => ImpactDirection::Both,
        _ => {
            return Err(ToolResult::error(
                "direction must be one of: callers, callees, both",
            ));
        }
    };
    let limit = args
        .contains_key("limit")
        .then(|| args::bounded(args, "limit", args::ANY, 1, args::ANY));
    let Some(report) = index.analyze_impact(&ImpactOptions {
        // A small limit only shortens the lists.
        exhaustive: limit.is_some_and(|limit| limit > TESTS_LISTED),
        file_path: file_path.to_string(),
        symbol: args::string(args, "symbol", "").to_string(),
        depth: args::bounded(args, "depth", 2, 1, args::ANY),
        direction,
        deadline: None,
    }) else {
        return Err(not_indexed(index, file_path));
    };

    let mut out = String::new();
    let mut target = report.target_file.clone();
    if !report.target_symbol.is_empty() {
        let _ = write!(target, " :: {}", report.target_symbol);
    }
    if direction == ImpactDirection::Callees {
        let _ = writeln!(
            out,
            "Downstream call trace for {target} (depth {}):",
            report.depth
        );
        if report.symbol_missing {
            let symbol = quote(&report.target_symbol);
            let mut line = format!("Symbol {symbol} was not found in {}.", report.target_file);
            if !report.similar_symbols.is_empty() {
                let _ = write!(
                    line,
                    " Did you mean: {}?",
                    report.similar_symbols.join(", ")
                );
            }
            let _ = writeln!(out, "{line}");
        } else if report.callees.is_empty() {
            let _ = writeln!(
                out,
                "No indexed downstream calls found within {} {}.",
                report.depth,
                if report.depth == 1 { "hop" } else { "hops" }
            );
        } else {
            write_callees(&mut out, &report, limit);
        }
        return Ok(ToolResult::text(out));
    }

    let _ = writeln!(out, "Impact analysis for {target}");
    let _ = writeln!(out, "Risk level: {}", risk_line(&report));
    write_confidence(&mut out, &report);
    write_notes(&mut out, runtime, &report);
    if report.target_symbol.is_empty() && !report.targets.is_empty() {
        let _ = writeln!(
            out,
            "Followed the file's symbols: {}",
            listed(&report.targets, TARGETS_SHOWN)
        );
    }
    write_callers(&mut out, &report, limit);
    if direction == ImpactDirection::Both {
        write_callees(&mut out, &report, limit);
    }
    write_tests(&mut out, &report, limit);
    if !report.implementations.is_empty() {
        out.push_str("\nImplemented or overridden by (change these with the signature):\n");
        let most = limit.unwrap_or(IMPLEMENTATIONS_LISTED);
        for method in report.implementations.iter().take(most) {
            let _ = writeln!(out, "  - {method}");
        }
        if report.implementations.len() > most {
            let _ = writeln!(out, "  ... +{} more", report.implementations.len() - most);
        }
    }
    write_dispatched(&mut out, &report, limit);
    write_unverified(&mut out, &report, limit);
    write_uncalled(&mut out, &report, limit);
    if !report.cut_off.is_empty() {
        out.push_str("\nCut off:\n");
        for cut in report.cut_off.iter().take(6) {
            let _ = writeln!(out, "  - {cut}");
        }
        if report.cut_off.len() > 6 {
            let _ = writeln!(out, "  ... +{} more", report.cut_off.len() - 6);
        }
    }

    let mut coupled = runtime
        .git()
        .and_then(|git| git.get_co_changed_files(&report.target_file, 50, 8).ok())
        .unwrap_or_default();
    // One shared commit, such as the first one, is not coupling.
    coupled.retain(|file| file.co_change_count > 1);
    if !coupled.is_empty() {
        out.push_str("\nHistorical co-change coupling (committed together at least twice):\n");
        for file in &coupled {
            let _ = writeln!(
                out,
                "  - {} ({}/{} commits, {:.0}%)",
                file.path,
                file.co_change_count,
                file.total_commits,
                file.coupling_ratio * 100.0
            );
        }
    }
    Ok(ToolResult::text(out))
}

/// Renders downstream callees grouped by hop and calling file.
fn write_callees(out: &mut String, report: &ImpactReport, limit: Option<usize>) {
    if report.callees.is_empty() {
        return;
    }
    let mixed =
        report.callees.iter().any(|s| s.confirmed) && report.callees.iter().any(|s| !s.confirmed);
    let furthest = report.callees.iter().map(|s| s.hop).max().unwrap_or(0);
    for hop in 1..=furthest {
        let mut by_file: BTreeMap<&str, Vec<&CalleeSite>> = BTreeMap::new();
        for site in report.callees.iter().filter(|s| s.hop == hop) {
            by_file
                .entry(site.from_file.as_str())
                .or_default()
                .push(site);
        }
        if by_file.is_empty() {
            continue;
        }
        let count: usize = by_file.values().map(Vec::len).sum();
        let _ = match hop {
            1 => writeln!(out, "\nCalls made by the target, hop 1 ({count}):"),
            _ => writeln!(out, "\nHop {hop}, calls made by hop {} ({count}):", hop - 1),
        };
        let most = limit.unwrap_or(if hop == 1 {
            FIRST_HOP_FILES
        } else {
            LATER_HOP_FILES
        });
        let per_file = limit.unwrap_or(CALLERS_PER_FILE);
        for (file, calls) in by_file.iter().take(most) {
            let mut items: Vec<String> = calls
                .iter()
                .take(per_file)
                .map(|site| {
                    let from = if site.from_symbol.is_empty() {
                        "top level"
                    } else {
                        &site.from_symbol
                    };
                    let doubt = if mixed && !site.confirmed { "?" } else { "" };
                    format!(
                        "{from}:{} → {}{doubt} ({}:{})",
                        site.line, site.target_symbol, site.target_file, site.target_line
                    )
                })
                .collect();
            if calls.len() > per_file {
                items.push(format!("+{} more", calls.len() - per_file));
            }
            let _ = writeln!(out, "  - {file}: {}", items.join(", "));
        }
        if by_file.len() > most {
            let _ = writeln!(out, "  ... +{} more files", by_file.len() - most);
        }
    }
    if mixed {
        out.push_str("(? = likely: matched by unique name across the project, not established by imports/types)\n");
    }
}

/// "HIGH: 12 functions outside tests call into it ..." and the like.
fn risk_line(report: &ImpactReport) -> String {
    let level = report.risk_level.to_uppercase();
    let code: Vec<&CallSite> = report.callers.iter().filter(|s| !s.is_test).collect();
    let functions: HashSet<(&str, &str)> = code
        .iter()
        .map(|s| (s.file_path.as_str(), s.caller.as_str()))
        .collect();
    let direct: HashSet<&str> = code
        .iter()
        .filter(|s| s.hop == 1 && s.file_path != report.target_file)
        .map(|s| s.file_path.as_str())
        .collect();
    let undefined = report
        .symbol_references
        .as_ref()
        .is_some_and(|r| r.definitions.is_empty());
    if !functions.is_empty() && report.risk_level != "unknown" {
        let count = functions.len();
        let (functions, call) = if count == 1 {
            ("function", "calls")
        } else {
            ("functions", "call")
        };
        return format!(
            "{level}: {count} {functions} outside tests {call} into it ({} other {} directly), within {} {}",
            direct.len(),
            if direct.len() == 1 { "file calls it" } else { "files call it" },
            report.depth,
            if report.depth == 1 { "hop" } else { "hops" }
        );
    }
    if report.risk_level == "unknown" {
        let why = if report.symbol_missing {
            "the symbol was not found"
        } else if undefined {
            "no definition of it is indexed"
        } else if !report.unknown_reason.is_empty() {
            &report.unknown_reason
        } else if report.dispatched.iter().any(|s| !s.is_test) {
            "it is reached through a method that many types implement"
        } else {
            "the search was cut off or could not type some uses"
        };
        if !functions.is_empty() {
            return format!(
                "{level}: {why}; the calls below are matched by name and may be of something else"
            );
        }
        let found = if report.callers.is_empty() {
            "no call found"
        } else {
            "only tests call it"
        };
        return format!("{level}: {found}, and {why}, so callers cannot be ruled out");
    }
    if !report.callers.is_empty() {
        return format!("{level}: only tests call into it");
    }
    let exported = !report.target_symbol.is_empty()
        && report
            .exported_symbols
            .iter()
            .any(|s| s.name == report.target_symbol || s.qualified_name() == report.target_symbol);
    let outside = if exported {
        "; it is exported, so code outside this repository is not seen"
    } else {
        ""
    };
    format!(
        "{level}: no call found in this repository{outside}. That is not proof that nothing \
         depends on it: reflection and names built at run time are not seen"
    )
}

fn write_notes(out: &mut String, runtime: &Runtime, report: &ImpactReport) {
    out.push_str(&notes::impact_symbol(report));
    let undefined = report
        .symbol_references
        .as_ref()
        .is_some_and(|refs| refs.definitions.is_empty());
    if undefined {
        let symbol = quote(&report.target_symbol);
        let mut line = if report.symbol_missing {
            format!("Symbol {symbol} was not found: the index has no definition or use of it.")
        } else {
            format!("No definition of {symbol} is indexed; its references are matched by name.")
        };
        if !report.similar_symbols.is_empty() {
            let _ = write!(
                line,
                " Did you mean: {}?",
                report.similar_symbols.join(", ")
            );
        }
        let _ = writeln!(out, "{line}");
    }
    if let Some(refs) = &report.symbol_references {
        if !refs.engines.is_empty() {
            let _ = writeln!(
                out,
                "Type-aware references from {}.",
                refs.engines.join(", ")
            );
        }
        for note in &refs.notes {
            let _ = writeln!(out, "Note: {note}");
        }
    }
    let note = runtime.indexer.file_dependency_note(&report.target_file);
    if !note.is_empty() {
        let _ = writeln!(out, "{note}");
    }
}

/// The calls outside tests, by hop and file.
fn write_callers(out: &mut String, report: &ImpactReport, limit: Option<usize>) {
    let code: Vec<&CallSite> = report.callers.iter().filter(|s| !s.is_test).collect();
    if code.is_empty() {
        return;
    }
    // Only the doubtful are marked, and only where others are not.
    let mixed = code.iter().any(|s| s.confirmed) && code.iter().any(|s| !s.confirmed);
    // Only one symbol followed: what a first-hop call uses goes without saying.
    let single = !report.target_symbol.is_empty() || report.targets.len() == 1;
    let furthest = code.iter().map(|s| s.hop).max().unwrap_or(0);
    for hop in 1..=furthest {
        // By file and caller: the first line, and what is used there.
        let mut files: BTreeMap<&str, Vec<(&CallSite, Vec<String>)>> = BTreeMap::new();
        for site in code.iter().filter(|s| s.hop == hop) {
            let called = if site.declares {
                format!("declares {}, whose own calls were not found", site.calls)
            } else if site.through {
                format!("via {}", site.calls)
            } else if hop == 1 && single {
                String::new()
            } else {
                format!("→ {}", site.calls)
            };
            let callers = files.entry(&site.file_path).or_default();
            match callers.iter_mut().find(|(s, _)| s.caller == site.caller) {
                Some((_, all)) => {
                    if !called.is_empty() && !all.contains(&called) {
                        all.push(called);
                    }
                }
                None => {
                    let all = if called.is_empty() {
                        Vec::new()
                    } else {
                        vec![called]
                    };
                    callers.push((site, all));
                }
            }
        }
        if files.is_empty() {
            continue;
        }
        let count: usize = files.values().map(Vec::len).sum();
        let _ = match hop {
            1 => writeln!(out, "\nCalls into the change, hop 1 ({count}):"),
            _ => writeln!(out, "\nHop {hop}, calls into hop {} ({count}):", hop - 1),
        };
        let most = limit.unwrap_or(if hop == 1 {
            FIRST_HOP_FILES
        } else {
            LATER_HOP_FILES
        });
        let per_file = limit.unwrap_or(CALLERS_PER_FILE);
        for (file, callers) in files.iter().take(most) {
            let mut places: Vec<String> = callers
                .iter()
                .take(per_file)
                .map(|(site, called)| {
                    let caller = if site.caller.is_empty() {
                        "top level"
                    } else {
                        &site.caller
                    };
                    let doubt = if mixed && !site.confirmed { "?" } else { "" };
                    let mut place = format!("{caller}:{}{doubt}", site.line);
                    if !called.is_empty() {
                        place.push(' ');
                        place.push_str(&listed(called, CALLED_SHOWN));
                    }
                    place
                })
                .collect();
            if callers.len() > per_file {
                places.push(format!("+{} more", callers.len() - per_file));
            }
            let _ = writeln!(out, "  - {file}: {}", places.join(", "));
        }
        if files.len() > most {
            let _ = writeln!(out, "  ... +{} more files", files.len() - most);
        }
    }
    if mixed {
        out.push_str("(? = likely: matched by name and imports, not established by types)\n");
    }
}

/// How sure the calls found are, and what could not be resolved at all.
fn write_confidence(out: &mut String, report: &ImpactReport) {
    // As the lists below, which leave tests to their own.
    let code = report.callers.iter().filter(|s| !s.is_test);
    let confirmed = code.clone().filter(|s| s.confirmed).count();
    let likely = code.clone().count() - confirmed;
    let tested = report.callers.len() - confirmed - likely;
    let unresolved = report.unverified_total + report.dispatched_total;
    if report.callers.is_empty() && unresolved == 0 {
        return;
    }
    let _ = write!(
        out,
        "Call sites: {confirmed} confirmed (by types, imports or a language server), {likely} likely (inferred from names)"
    );
    if unresolved > 0 {
        let _ = write!(
            out,
            ", {unresolved} unknown (could not be resolved; listed below)"
        );
    }
    if tested > 0 {
        let _ = write!(out, "; {tested} more in tests");
    }
    out.push('\n');
}

fn write_tests(out: &mut String, report: &ImpactReport, limit: Option<usize>) {
    let tests = &report.affected_tests;
    if tests.is_empty() {
        return;
    }
    let direct: HashSet<&str> = report
        .callers
        .iter()
        .filter(|s| s.is_test && s.hop == 1)
        .map(|s| s.file_path.as_str())
        .collect();
    let (first, through): (Vec<&str>, Vec<&str>) = tests
        .iter()
        .map(String::as_str)
        .partition(|t| direct.contains(t));
    let files = if tests.len() == 1 { "file" } else { "files" };
    let _ = writeln!(out, "\nAffected tests to run ({} {files}):", tests.len());
    let most = limit.unwrap_or(TESTS_LISTED);
    let mut room = most;
    for (title, files) in [("call it", first), ("reach it through callers", through)] {
        let shown = &files[..files.len().min(room)];
        room -= shown.len();
        if shown.is_empty() {
            continue;
        }
        let _ = writeln!(out, "  {title}:");
        for test in group_paths(shown.iter().copied()) {
            let _ = writeln!(out, "  - {test}");
        }
    }
    if tests.len() > most {
        let _ = writeln!(out, "  ... +{} more", tests.len() - most);
    }
}

fn write_unverified(out: &mut String, report: &ImpactReport, limit: Option<usize>) {
    if report.unverified_total == 0 {
        return;
    }
    // Code first: a test among them matters less.
    let mut shown: Vec<_> = report.unverified.iter().collect();
    shown.sort_by_key(|hit| hit.is_test);
    let places: Vec<String> = shown
        .iter()
        .take(limit.unwrap_or(UNVERIFIED_SHOWN))
        .map(|hit| format!("{}:{}", hit.file_path, hit.line))
        .collect();
    let more = match report.unverified_total - places.len() {
        0 => String::new(),
        more => format!(", +{more} more"),
    };
    let _ = writeln!(
        out,
        "\nNot followed: {} lines use the name on a receiver of unknown type ({}{more}); find_references lists them.",
        report.unverified_total,
        places.join(", ")
    );
}

/// Calls through interfaces that many types implement, code before tests.
fn write_dispatched(out: &mut String, report: &ImpactReport, limit: Option<usize>) {
    let mut methods: Vec<(&str, usize)> = Vec::new();
    for site in &report.dispatched {
        if !methods.iter().any(|(method, _)| *method == site.calls) {
            methods.push((&site.calls, site.one_of));
        }
    }
    let mut sites: Vec<&CallSite> = report.dispatched.iter().collect();
    sites.sort_by_key(|s| s.is_test);
    for (method, implementations) in methods {
        let places: Vec<String> = sites
            .iter()
            .filter(|s| s.calls == method)
            .take(limit.unwrap_or(DISPATCHED_SHOWN))
            .map(|s| format!("{}:{}", s.file_path, s.line))
            .collect();
        let count = sites.iter().filter(|s| s.calls == method).count();
        let more = match count - places.len() {
            0 => String::new(),
            more => format!(", +{more} more"),
        };
        let _ = writeln!(
            out,
            "\nMay also run it, through {method} ({implementations}+ implementations; not counted above): {}{more}",
            places.join(", ")
        );
    }
}

/// What imports the file, or may test it, without a call found.
fn write_uncalled(out: &mut String, report: &ImpactReport, limit: Option<usize>) {
    let called: HashSet<&str> = report
        .callers
        .iter()
        .map(|s| s.file_path.as_str())
        .collect();
    let direct: Vec<&str> = report
        .direct_dependents
        .iter()
        .map(String::as_str)
        .filter(|path| !called.contains(path))
        .collect();
    let indirect: Vec<&str> = report
        .transitive_dependents
        .iter()
        .map(|d| d.file_path.as_str())
        .filter(|path| !called.contains(path))
        .collect();
    let tests: Vec<&str> = report.uncalled_tests.iter().map(String::as_str).collect();
    if direct.is_empty() && indirect.is_empty() && tests.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "\nImporting {}, no call found (not counted above):",
        report.target_file
    );
    for (title, files, listed) in [
        ("", direct, DIRECT_LISTED),
        ("through other files: ", indirect, INDIRECT_LISTED),
        ("tests by import or name: ", tests, UNCALLED_TESTS_LISTED),
    ] {
        let most = limit.unwrap_or(listed);
        if files.is_empty() {
            continue;
        }
        let shown = &files[..files.len().min(most)];
        let mut line = group_paths(shown.iter().copied()).join(", ");
        if files.len() > most {
            let _ = write!(line, ", +{} more", files.len() - most);
        }
        let _ = writeln!(out, "  - {title}{line}");
    }
}

/// The first `most` of `names`, and how many more there are.
fn listed(names: &[String], most: usize) -> String {
    let mut text = names[..names.len().min(most)].join(", ");
    if names.len() > most {
        let _ = write!(text, " +{} more", names.len() - most);
    }
    text
}
