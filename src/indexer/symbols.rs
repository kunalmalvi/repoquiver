//! Symbol definitions, references to them, and the blast radius of a change.

mod alias;
mod impact;
mod imports;
mod modules;
mod receiver;
mod stdlib;
#[cfg(test)]
mod tests;
pub(super) mod types;
mod verdict;
mod visibility;

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, PoisonError};
use std::time::Instant;

use self::alias::{aliases_of, value_aliases, Alias};
pub use self::impact::{CallSite, CalleeSite, ImpactDirection, ImpactOptions, ImpactReport};
use self::receiver::{Member, Receiver};
use self::types::{Evaluator, Family, Shared, TypeIndex};
use self::verdict::Targets;
use self::visibility::{code_before, declares_method, importers, FileContext, Visibility};
use super::precise::{self, FileHits, NameSearch};
use super::search::{
    identifier_parts, is_letter_or_digit, snippet, squash, stem, BloomQuery, SearchCache,
};
use super::{in_scope, normalize_language_filter, parallel_map, Indexer, Snapshot};
use rayon::prelude::*;
use regex::Regex;

use crate::cancel::Cancel;
use crate::git::LineRange;
use crate::model::{Around, FileSnapshot, Symbol};
use crate::parser::{blank_spans, is_test_path};
use crate::util;

/// Longer symbol queries are cut: no name is that long, and each is compared
/// with every symbol.
pub const MAX_SYMBOL_QUERY_BYTES: usize = 256;
const DEFAULT_SYMBOL_LIMIT: usize = 20;
const DEFAULT_REFERENCE_LIMIT: usize = 60;
/// How far above a symbol its decorators are looked for.
const MAX_DECORATOR_LINES: usize = 40;
/// The occurrences on one line whose receivers are looked at.
const MAX_OCCURRENCES_PER_LINE: usize = 8;
/// Definitions listed for a reference search, or its limit where that is higher.
const MIN_DEFINITION_LIMIT: usize = 100;
/// Files searched at once for references, between cuts to what is listed.
const REFERENCE_BATCH: usize = 256;
/// Files read by a search past which the memory its type inference freed is
/// given back.
const RELEASE_AFTER_FILES: usize = 1000;

/// What [`Indexer::find_symbols`] looks for.
#[derive(Clone, Debug, Default)]
pub struct SymbolSearchOptions {
    /// A name, or `Parent.name` / `Parent::name`; at most
    /// [`MAX_SYMBOL_QUERY_BYTES`] of it are read.
    pub query: String,
    /// "function", "method", "struct", "type", "constant", ...
    pub kind: String,
    /// A directory or file to search in.
    pub scope: String,
    pub language: String,
    pub exported_only: bool,
    pub include_body: bool,
    /// 0 means 20; at most 100.
    pub limit: usize,
}

/// One matched definition.
#[derive(Clone, Debug, Default)]
pub struct SymbolMatch {
    pub file_path: String,
    pub language: String,
    pub symbol: Symbol,
    pub score: f64,
    /// The source lines, when the options asked for them.
    pub body: String,
    /// Whether the body was cut at the line limit.
    pub truncated: bool,
}

/// What [`Indexer::find_references`] looks for.
#[derive(Clone, Debug, Default)]
pub struct ReferenceOptions {
    /// A name, or `Parent.name` / `Parent::name` to pick one definition.
    pub symbol: String,
    /// The defining file: disambiguates the name and ranks its importers first.
    pub file_path: String,
    pub scope: String,
    /// Optional usage-kind filter: `"call"`, `"import"`, `"reference"`, or empty/`"all"`.
    pub kind: String,
    pub include_tests: bool,
    /// 0 means 60; at most 300. It bounds the uses outside tests, and those in
    /// tests where it is over 60 (else they stop at half of it and 10). It also
    /// bounds the definitions listed, which are never cut below 100.
    pub limit: usize,
    /// When language servers must have answered; they never get more than a
    /// minute. A server not asked by then, or still busy, leaves its files
    /// matched by name, with a note.
    pub deadline: Option<Instant>,
    /// Do not ask language servers.
    pub names_only: bool,
}

/// One occurrence of a symbol.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferenceHit {
    pub file_path: String,
    pub line: usize,
    /// 1-based byte column.
    pub column: usize,
    /// "definition", "call", "import", or "reference".
    pub kind: &'static str,
    /// The symbol the occurrence is in, such as the caller.
    pub enclosing_symbol: String,
    pub text: String,
    pub is_test: bool,
    /// The definition used, when a server tells them apart.
    pub target: String,
    /// For a `Type.name` query: the receiver here cannot be told, so only the
    /// name matches.
    pub by_name: bool,
    /// Declared types, imports or a language server show what it refers to.
    /// Otherwise that is inferred from the name and where it is written.
    pub typed: bool,
    /// The other name used here, when an import or export renamed the symbol.
    pub alias: String,
    /// Found by reading the code, though the language server asked did not
    /// report it: it may not see the file, as with tests its project leaves
    /// out.
    pub unreported: bool,
}

/// The definitions of a symbol and its uses across the project.
#[derive(Clone, Debug, Default)]
pub struct ReferenceResult {
    pub symbol: String,
    pub definitions: Vec<ReferenceHit>,
    /// Counts the definitions beyond the limit too.
    pub definitions_total: usize,
    pub references: Vec<ReferenceHit>,
    pub test_refs: Vec<ReferenceHit>,
    pub total_files: usize,
    pub total_hits: usize,
    pub truncated: bool,
    /// The language servers that answered.
    pub engines: Vec<String>,
    /// Why a server's answer is missing.
    pub notes: Vec<String>,
    /// Lines naming the symbol that imports or syntax show mean something
    /// else, such as a local of the same name; they are not listed.
    pub ruled_out: usize,
    /// Name matches in a server's language that it did not report, up to the
    /// limit; `unconfirmed_total` counts them all.
    pub unconfirmed: Vec<ReferenceHit>,
    pub unconfirmed_total: usize,
    /// Every file with uses, in path order, and how many it has: the lists
    /// above stop at the limit, these do not.
    pub uses: Vec<FileUses>,
    /// The note in `notes` saying that several definitions share the name.
    pub shared_note: Option<String>,
}

/// The uses of a symbol in one file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileUses {
    pub path: String,
    /// Usages outside tests, and in them.
    pub references: usize,
    pub tests: usize,
    /// Name matches a language server did not report.
    pub unconfirmed: usize,
}

impl Indexer {
    /// Searches all symbol definitions by name, qualified name, or identifier
    /// parts, best first.
    pub fn find_symbols(&self, options: &SymbolSearchOptions) -> Vec<SymbolMatch> {
        let query = util::take_bytes(options.query.trim(), MAX_SYMBOL_QUERY_BYTES);
        if query.is_empty() {
            return Vec::new();
        }
        let limit = match options.limit {
            0 => DEFAULT_SYMBOL_LIMIT,
            limit => limit,
        };
        let Some(scope) = self.resolve_scope(&options.scope) else {
            return Vec::new();
        };
        let language = normalize_language_filter(&options.language);
        let kind = options.kind.trim().to_lowercase();
        let (parent, name) = split_qualified(query);
        // Handle multi-segment qualified names such as `crate::store::Repo::save`.
        let parent_leaf = parent
            .rsplit_once("::")
            .or_else(|| parent.rsplit_once('.'))
            .map_or(parent, |(_, tail)| tail.trim());
        let parent = parent_leaf.to_lowercase();
        let squashed_parent = if parent.is_empty() {
            String::new()
        } else {
            squash(&parent)
        };
        let wanted = NameQuery::new(name);

        let cache = self.search_data();
        let found: Vec<_> = self.in_pool(|| {
            cache
                .files()
                .par_iter()
                .map(|prepared| {
                    let file = &prepared.file;
                    let mut matches: Vec<(f64, &Arc<FileSnapshot>, &Symbol)> = Vec::new();
                    if !in_scope(&file.path, &scope)
                        || (!language.is_empty() && file.language != language)
                    {
                        return matches;
                    }
                    let test_penalty = if is_test_path(&file.path) { 0.85 } else { 1.0 };
                    for (symbol, lower, squashed) in prepared.symbols() {
                        if (options.exported_only && !symbol.exported)
                            || (!kind.is_empty() && !matches_kind(&symbol.kind, &kind))
                        {
                            continue;
                        }
                        let mut exact_parent = false;
                        if !parent.is_empty() {
                            if symbol.parent.is_empty() {
                                continue;
                            }
                            let lower_parent = symbol.parent.to_lowercase();
                            if !lower_parent.contains(&parent)
                                && squash(&lower_parent) != squashed_parent
                            {
                                continue;
                            }
                            exact_parent = lower_parent == parent;
                        }
                        let mut score = wanted.score(symbol, lower, squashed);
                        if score <= 0.0 {
                            continue;
                        }
                        if exact_parent {
                            score += 40.0;
                        }
                        if symbol.exported {
                            score += 3.0;
                        }
                        matches.push((score * test_penalty, file, symbol));
                    }
                    matches
                })
                .collect()
        });
        let mut matches: Vec<_> = found.into_iter().flatten().collect();
        matches.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| a.1.path.cmp(&b.1.path))
                .then_with(|| a.2.location.line.cmp(&b.2.location.line))
        });
        matches.truncate(limit);
        matches
            .into_iter()
            .map(|(score, file, symbol)| {
                let (body, truncated) = if options.include_body {
                    extract_symbol_body(&file.content, symbol, usize::MAX)
                } else {
                    Default::default()
                };
                SymbolMatch {
                    file_path: file.path.clone(),
                    language: file.language.clone(),
                    symbol: symbol.clone(),
                    score,
                    body,
                    truncated,
                }
            })
            .collect()
    }

    /// Finds the whole-word occurrences of a symbol in code (not comments or
    /// literals), tells definitions, calls, and imports apart, and names the
    /// enclosing caller of each. Language servers refine the result when a
    /// reference provider is set.
    pub fn find_references(&self, options: &ReferenceOptions) -> ReferenceResult {
        self.find_references_batch(std::slice::from_ref(options))
            .pop()
            .unwrap_or_default()
    }

    /// [`Indexer::find_references`] for several symbols at once, with results
    /// in the order of the requests. Each language server works through its
    /// queries while the others work through theirs, so one deadline can cover
    /// them all:
    ///
    /// ```no_run
    /// # use std::time::{Duration, Instant};
    /// # use repoquiver::indexer::{Indexer, ReferenceOptions};
    /// # fn callers(index: &Indexer, changed: &[(String, String)]) {
    /// let deadline = Some(Instant::now() + Duration::from_secs(20));
    /// let requests: Vec<ReferenceOptions> = changed
    ///     .iter()
    ///     .map(|(qualified_name, file)| ReferenceOptions {
    ///         symbol: qualified_name.clone(),
    ///         file_path: file.clone(),
    ///         include_tests: true,
    ///         limit: 15,
    ///         deadline,
    ///         ..Default::default()
    ///     })
    ///     .collect();
    /// for result in index.find_references_batch(&requests) {
    ///     // Type-aware when `result.engines` is not empty.
    ///     let callers = result.references.len();
    /// }
    /// # }
    /// ```
    ///
    /// Earlier requests are asked first, so list the most important first.
    /// Where `engines` is empty, or `notes` says a server did not answer, the
    /// hits are name matches; `unconfirmed` holds those a server did not
    /// report. Servers are not asked about a name with more than 8
    /// definitions, so pass `file_path` and a qualified name. A server still
    /// busy with another thread's query at the deadline is noted, not waited for.
    pub fn find_references_batch(&self, requests: &[ReferenceOptions]) -> Vec<ReferenceResult> {
        self.references(requests, &Cancel::current())
    }

    /// [`Indexer::find_references_batch`] for the call that `cancel` is of.
    pub(crate) fn references(
        &self,
        requests: &[ReferenceOptions],
        cancel: &Cancel,
    ) -> Vec<ReferenceResult> {
        let (results, read) = self.in_pool(|| {
            let snapshot = self.snapshot();
            let files = &snapshot.files;
            let provider = self
                .precise
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            // Many searches share one reading of the project for where their names
            // are, rather than each reading all of it.
            let names: Vec<&str> = requests
                .iter()
                .map(|options| split_qualified(options.symbol.trim()).1)
                .collect();
            let search_cache = self.search_data_for(&snapshot);
            let named = (requests.len() >= BATCH_NAMED && names.iter().all(|n| !n.is_empty()))
                .then(|| naming(files, Some(&search_cache), &names, cancel))
                .flatten();
            let mut searches: Vec<NameSearch> = requests
                .iter()
                .enumerate()
                .map(|(at, options)| {
                    let bounds = Bounds {
                        naming: named.as_ref().map(|named| named[at].as_slice()),
                        ..Bounds::LISTED
                    };
                    self.name_search(&snapshot, options, provider.is_some(), cancel, &bounds)
                })
                .collect();
            if let Some(provider) = provider {
                self.refine(provider, files, &mut searches, cancel);
            }
            let read: usize = searches.iter().map(|s| s.files_read).sum();
            let results = searches.into_iter().map(summarize).collect();
            (results, read)
        });
        if read > RELEASE_AFTER_FILES {
            self.release_pool_memory();
        }
        results
    }

    /// The matches of one request by name alone. An unusable request (no name,
    /// or a scope outside the project) has no `name` and finds nothing. Only
    /// the hits that will be listed are kept, unless a server is to be asked,
    /// which has to be compared with all of them.
    fn name_search(
        &self,
        snapshot: &Snapshot,
        options: &ReferenceOptions,
        servers: bool,
        cancel: &Cancel,
        bounds: &Bounds,
    ) -> NameSearch {
        let mut search = self.search_name(snapshot, options, servers, cancel, bounds);
        self.add_value_aliases(&mut search, snapshot, options, cancel, bounds);
        search
    }

    /// Adds the uses of what a defining file binds the symbol to, as
    /// `const bigint = Big.create;` does: they are uses of the symbol, and
    /// name it nowhere.
    fn add_value_aliases(
        &self,
        search: &mut NameSearch,
        snapshot: &Snapshot,
        options: &ReferenceOptions,
        cancel: &Cancel,
        bounds: &Bounds,
    ) {
        if search.name.is_empty() {
            return;
        }
        let value = match search.parent.as_str() {
            "" => search.name.clone(),
            parent => format!("{parent}.{}", search.name),
        };
        let defines = |s: &Symbol| {
            s.name == search.name && (search.parent.is_empty() || s.parent == search.parent)
        };
        let types = self
            .type_index
            .get_or_build(snapshot.generation, || TypeIndex::build(&snapshot.files));
        let mut aliases: Vec<(usize, String, usize)> = Vec::new();
        for &pos in types.files_declaring(&search.name) {
            let at = pos as usize;
            let file = &snapshot.files[at];
            let asked = search.def_file.is_empty() || search.def_file == file.path;
            if asked && file.symbols.iter().any(defines) {
                let found = value_aliases(file, &value);
                aliases.extend(found.into_iter().map(|(name, line)| (at, name, line)));
            }
        }
        for (at, name, line) in aliases.into_iter().take(MAX_VALUE_ALIASES) {
            if cancel.requested() {
                break;
            }
            let options = ReferenceOptions {
                symbol: name.clone(),
                file_path: snapshot.files[at].path.clone(),
                names_only: true,
                deadline: None,
                ..options.clone()
            };
            let bounds = Bounds {
                naming: None,
                ..*bounds
            };
            let found = self.search_name(snapshot, &options, false, cancel, &bounds);
            for (position, mut hits) in found.buckets {
                let merged = search.buckets.entry(position).or_insert_with(|| FileHits {
                    file_path: hits.file_path.clone(),
                    priority: hits.priority,
                    ..FileHits::default()
                });
                for (list, from) in [
                    (&mut merged.refs, &mut hits.refs),
                    (&mut merged.tests, &mut hits.tests),
                ] {
                    for mut hit in from.drain(..) {
                        let binding = position == at && hit.line == line;
                        if binding || list.iter().any(|known| known.line == hit.line) {
                            continue;
                        }
                        if hit.alias.is_empty() {
                            hit.alias.clone_from(&name);
                        }
                        list.push(hit);
                    }
                }
            }
        }
        search
            .buckets
            .retain(|_, hits| hits.total() > 0 || hits.ruled_out > 0);
    }

    fn search_name(
        &self,
        snapshot: &Snapshot,
        options: &ReferenceOptions,
        servers: bool,
        cancel: &Cancel,
        bounds: &Bounds,
    ) -> NameSearch {
        let files = &snapshot.files;
        let symbol = options.symbol.trim();
        let kind_filter = match options.kind.trim().to_lowercase().as_str() {
            "" | "all" => String::new(),
            other => other.to_string(),
        };
        let mut search = NameSearch {
            symbol: symbol.to_string(),
            kind: kind_filter,
            include_tests: options.include_tests,
            limit: match options.limit {
                0 => DEFAULT_REFERENCE_LIMIT,
                limit => limit.min(bounds.limit),
            },
            deadline: options.deadline,
            names_only: options.names_only,
            ..NameSearch::default()
        };
        let Some(scope) = self.resolve_scope(&options.scope) else {
            return search;
        };
        // "Indexer.search" searches for "search", defined in Indexer.
        let (parent, name) = split_qualified(symbol);
        if name.is_empty() {
            return search;
        }
        if !options.file_path.trim().is_empty() {
            search.def_file = self
                .resolve_path(&options.file_path)
                .ok()
                .filter(|rel| rel != ".")
                .unwrap_or_default();
        }
        search.name = name.to_string();
        search.parent = parent.to_string();
        search.scope = scope;

        let types = self
            .type_index
            .get_or_build(snapshot.generation, || TypeIndex::build(files));
        let dependents = self.dependents_map(snapshot);
        let search_cache = self.search_data_for(snapshot);
        let name_bloom = BloomQuery::for_exact(name);
        let member = (!parent.is_empty()).then(|| Member::collect(files, parent, name));
        // In "lib.Add" the qualifier may name a package or module instead.
        let module = member.as_ref().is_some_and(|m| !m.parent_is_type);
        let member = member.filter(Member::is_member);
        let defines = |s: &Symbol| {
            s.name == name
                && (parent.is_empty() || s.parent == parent || module && s.parent.is_empty())
        };
        let asked = self.asked(files, &types, &dependents, name, &search.def_file, &defines);
        // The defining files and their importers are listed first.
        let definers: HashSet<&str> = if search.def_file.is_empty() {
            types
                .files_declaring(name)
                .iter()
                .map(|&at| &files[at as usize])
                .filter(|f| f.symbols.iter().any(defines))
                .map(|f| f.path.as_str())
                .collect()
        } else {
            HashSet::from([search.def_file.as_str()])
        };
        let searched = |path: &str| {
            in_scope(path, &search.scope) && (options.include_tests || !is_test_path(path))
        };
        let type_name = member.as_ref().map(|_| parent);
        // What imports a file that is not indexed cannot be told.
        let visibility = if asked == Asked::Unindexed {
            Visibility::open(name)
        } else {
            Visibility::new(
                files,
                &types,
                &dependents,
                name,
                &search.def_file,
                type_name,
                &defines,
            )
        };
        let shared = Shared::new(self.type_cache_for(snapshot));
        let mut targets = targets(files, &types, &shared, name, &search.def_file, &defines);
        if asked == Asked::Unindexed {
            targets.cover_all();
        }
        // Only what is imported by name can be renamed, not a type's members.
        let aliases = if parent.is_empty() || module {
            aliases_of(
                files,
                &types,
                &dependents,
                Some(&search_cache),
                &name_bloom,
                name,
                &definers,
                bounds.naming,
            )
        } else {
            BTreeMap::new()
        };
        // The files to read, with the priority of each, in the order listed.
        let prepared = search_cache.files();
        let has_bloom = prepared.len() == files.len();
        let positions: Vec<usize> = match bounds.naming {
            // Those naming it, and those using an alias of it.
            Some(naming) => {
                let others = aliases
                    .keys()
                    .filter(|at| naming.binary_search(at).is_err());
                naming.iter().chain(others).copied().collect()
            }
            None if has_bloom => (0..files.len())
                .filter(|&at| prepared[at].matches_bloom(&name_bloom) || aliases.contains_key(&at))
                .collect(),
            None => (0..files.len()).collect(),
        };
        let mut order: Vec<(u8, usize)> = parallel_map(&positions, |&at| {
            let file = &files[at];
            if cancel.requested() || !searched(&file.path) {
                return None;
            }
            let is_test = is_test_path(&file.path);
            let contains = (!has_bloom || prepared[at].matches_bloom(&name_bloom))
                && file.content.contains(name);
            let priority = if !contains {
                // Only an alias of the name can be here.
                aliases.get(&at)?;
                if is_test {
                    1
                } else {
                    3
                }
            } else if definers.contains(file.path.as_str()) {
                4
            } else if file
                .resolved_imports
                .iter()
                .any(|d| definers.contains(d.as_str()))
            {
                3
            } else if !is_test {
                2
            } else {
                1
            };
            Some((priority, at))
        })
        .into_iter()
        .flatten()
        .collect();
        order.sort_unstable_by_key(|&(priority, at)| (Reverse(priority), at));
        if let Some((among, wide)) = bounds.among {
            if order.len() > wide {
                search.narrowed = true;
                order.retain(|&(_, at)| among.contains(&at));
            }
        }

        let keep_all = servers && !options.names_only && precise::may_be_asked(files, &search);
        let mut room = if keep_all || !search.kind.is_empty() {
            Room::ALL
        } else {
            Room::listed(search.limit)
        };
        let scan = |priority: u8, at: usize, room: Room| {
            let file = &files[at];
            let mut hits = FileHits {
                file_path: file.path.clone(),
                priority,
                ..FileHits::default()
            };
            let aliases = aliases.get(&at);
            if file.content.contains(name) {
                let mut declared = Declared::default();
                for symbol in file.symbols.iter().filter(|s| s.name == name) {
                    let line = symbol.location.line;
                    if defines(symbol) {
                        declared.definitions.insert(line);
                    } else {
                        let value = matches!(symbol.kind.as_str(), "constant" | "variable");
                        declared.others.insert(line, value);
                    }
                }
                // Aliases are told apart from all the other hits of the file.
                let room = if aliases.is_some() { Room::ALL } else { room };
                let query = Query {
                    name,
                    member: member.as_ref(),
                    visibility: &visibility,
                    targets: &targets,
                    asked,
                };
                let types = Family::of(&file.language)
                    .filter(|&family| targets.covers(family))
                    .map(|family| (Evaluator::new(files, &types, &shared).scanning(at), family));
                let types = types.as_ref().map(|(e, family)| (e, at, *family));
                scan_lines(file, &query, types, &declared, room, &mut hits);
            }
            if let Some(aliases) = aliases {
                let covered = Family::of(&file.language).filter(|&f| targets.covers(f));
                let evaluator =
                    covered.map(|_| Evaluator::new(files, &types, &shared).scanning(at));
                let judge = evaluator.as_ref().map(|e| (e, at, &targets));
                scan_aliases(file, aliases, judge, &mut hits);
            }
            hits
        };
        let mut buckets = BTreeMap::new();
        for batch in order.chunks(REFERENCE_BATCH) {
            if cancel.requested() {
                break;
            }
            let found = parallel_map(batch, |&(priority, at)| scan(priority, at, room));
            for (&(_, at), mut hits) in batch.iter().zip(found) {
                room.take(&mut hits);
                // A server's notes go by every file that was searched.
                if keep_all || hits.total() > 0 || hits.ruled_out > 0 {
                    buckets.insert(at, hits);
                }
            }
        }
        search.buckets = buckets;
        search.files_read = order.len();
        let groups = targets.groups();
        search.shared = (!groups.is_empty()).then(|| {
            let evaluator = Evaluator::new(files, &types, &shared);
            let label = |group| targets.label(&evaluator, group);
            let named: Vec<String> = groups.iter().take(DEFINITIONS_NAMED).map(label).collect();
            shared_name(name, &named, groups.len())
        });
        search
    }

    /// What `def_file` says about the definitions that `defines` picks.
    fn asked(
        &self,
        files: &[Arc<FileSnapshot>],
        types: &TypeIndex,
        dependents: &HashMap<String, Vec<usize>>,
        name: &str,
        def_file: &str,
        defines: &dyn Fn(&Symbol) -> bool,
    ) -> Asked {
        if def_file.is_empty() {
            return Asked::Defined;
        }
        // The files are in path order.
        let found = files.binary_search_by(|f| f.path.as_str().cmp(def_file));
        let Ok(file) = found.map(|at| &files[at]) else {
            // Source left out of the index, not a file of another kind.
            let source = !crate::parser::detect_language(def_file).is_empty();
            return if source && self.root.join(def_file).is_file() {
                Asked::Unindexed
            } else {
                Asked::Defined
            };
        };
        if file.symbols.iter().any(defines) {
            return Asked::Defined;
        }
        let definers: HashSet<&str> = types
            .files_declaring(name)
            .iter()
            .map(|&at| &files[at as usize])
            .filter(|f| f.symbols.iter().any(defines))
            .map(|f| f.path.as_str())
            .collect();
        // A file that passes a definition on stands for it.
        if definers.is_empty() || importers(files, dependents, &definers).contains(def_file) {
            Asked::Defined
        } else {
            Asked::Elsewhere
        }
    }
    /// Up to three indexed symbols close in name to a query that matched no
    /// definition: misspellings first, else names sharing its words.
    fn similar_symbols(&self, query: &str) -> Vec<String> {
        let (parent, name) = split_qualified(query);
        let wanted: Vec<char> = name.to_lowercase().chars().collect();
        let most = match wanted.len() {
            0 | 101.. => return Vec::new(),
            1..=3 => 1,
            4..=7 => 2,
            _ => 3,
        };
        let snapshot = self.snapshot();
        let mut close: Vec<_> = self.in_pool(|| {
            snapshot
                .files
                .par_iter()
                .flat_map_iter(|file| {
                    file.symbols.iter().filter_map(|symbol| {
                        if symbol.name.chars().count().abs_diff(wanted.len()) > most {
                            return None;
                        }
                        let distance = edit_distance(&wanted, &symbol.name.to_lowercase(), most)?;
                        let elsewhere =
                            !parent.is_empty() && !symbol.parent.eq_ignore_ascii_case(parent);
                        let line = symbol.location.line;
                        Some((
                            distance,
                            elsewhere,
                            symbol.qualified_name(),
                            &file.path,
                            line,
                        ))
                    })
                })
                .collect()
        });
        close.sort_unstable();
        let mut names = HashSet::new();
        let mut found: Vec<String> = close
            .into_iter()
            .filter(|(_, _, label, _, _)| names.insert(label.clone()))
            .take(3)
            .map(|(_, _, label, path, line)| format!("{label} ({path}:{line})"))
            .collect();
        if found.is_empty() && wanted.len() >= 3 {
            let options = SymbolSearchOptions {
                query: name.to_string(),
                limit: 3,
                ..SymbolSearchOptions::default()
            };
            found = self
                .find_symbols(&options)
                .into_iter()
                .map(|m| {
                    let label = m.symbol.qualified_name();
                    format!("{label} ({}:{})", m.file_path, m.symbol.location.line)
                })
                .collect();
        }
        found
    }
}

/// The number of insertions, deletions, substitutions, and swaps of neighbours
/// that turn `a` into `b`, or `None` above `most`.
fn edit_distance(a: &[char], b: &str, most: usize) -> Option<usize> {
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > most {
        return None;
    }
    // The rows for the two previous characters of `a`, and the one being filled.
    let mut before = vec![0; b.len() + 1];
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut row = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        row[0] = i;
        for j in 1..=b.len() {
            let substituted = previous[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            row[j] = substituted.min(previous[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(before[j - 2] + 1);
            }
        }
        std::mem::swap(&mut before, &mut previous);
        std::mem::swap(&mut previous, &mut row);
    }
    Some(previous[b.len()]).filter(|&distance| distance <= most)
}

/// Splits `Parent::name` or `Parent.name` at the last separator.
fn split_qualified(query: &str) -> (&str, &str) {
    match query.rsplit_once("::").or_else(|| query.rsplit_once('.')) {
        Some((parent, name)) => (parent.trim(), name.trim()),
        None => ("", query),
    }
}

/// The name part of a symbol query, prepared for scoring.
struct NameQuery<'a> {
    raw: &'a str,
    lower: String,
    squashed: String,
    parts: Vec<String>,
    /// A name can only share a part with the query if it contains one of these.
    needles: Vec<String>,
}

impl<'a> NameQuery<'a> {
    fn new(raw: &'a str) -> Self {
        NameQuery {
            raw,
            lower: raw.to_lowercase(),
            squashed: squash(raw),
            needles: needles(&identifier_parts(raw)),
            parts: identifier_parts(raw),
        }
    }

    /// How well a symbol's name matches, 0 for not at all.
    fn score(&self, symbol: &Symbol, name: &str, squashed: &str) -> f64 {
        let extra = || name.len() as f64 - self.lower.len() as f64;
        if symbol.name == self.raw {
            return 100.0;
        }
        if name == self.lower {
            return 92.0;
        }
        if !symbol.parent.is_empty()
            && self.lower.contains('.')
            && symbol.qualified_name().to_lowercase() == self.lower
        {
            return 90.0;
        }
        if name.starts_with(&self.lower) {
            return 75.0 - extra() * 0.2;
        }
        if !self.squashed.is_empty() && squashed == self.squashed {
            return 70.0;
        }
        if name.contains(&self.lower) {
            return 55.0 - extra() * 0.15;
        }
        if self.parts.is_empty() {
            return 0.0;
        }
        // Splitting every name into parts would dominate the search.
        let qualified = if symbol.parent.is_empty() {
            Cow::Borrowed(symbol.name.as_str())
        } else {
            Cow::Owned(symbol.qualified_name())
        };
        if qualified.is_ascii() {
            if symbol.parent.is_empty() {
                if !self.needles.iter().any(|n| name.contains(n.as_str())) {
                    return 0.0;
                }
            } else {
                let qualified_lower = qualified.to_ascii_lowercase();
                if !self
                    .needles
                    .iter()
                    .any(|n| qualified_lower.contains(n.as_str()))
                {
                    return 0.0;
                }
            }
        }
        let mut known = HashSet::new();
        for part in identifier_parts(&qualified) {
            known.insert(stem(&part));
            known.insert(part);
        }
        let matched = self
            .parts
            .iter()
            .filter(|p| known.contains(*p) || known.contains(&stem(p)))
            .count();
        let share = matched as f64 / self.parts.len() as f64;
        if matched == self.parts.len() {
            50.0 - name.len() as f64 * 0.1
        } else if matched > 0 && self.parts.len() > 1 && share >= 0.6 {
            30.0 * matched as f64 / self.parts.len() as f64
        } else {
            0.0
        }
    }
}

/// The texts one of which an ASCII name must contain for one of its parts, or
/// that part's stem, to equal a query part or its stem. A stem is a prefix of
/// its word, except that "ies" becomes "y".
fn needles(parts: &[String]) -> Vec<String> {
    let mut needles = Vec::new();
    for part in parts {
        for needle in [part.clone(), stem(part)] {
            if let Some(root) = needle.strip_suffix('y') {
                needles.push(format!("{root}ies"));
            }
            needles.push(needle);
        }
    }
    needles
}

/// Whether a symbol kind answers to a lower-case kind filter.
fn matches_kind(kind: &str, filter: &str) -> bool {
    let kind = kind.to_lowercase();
    if kind == filter {
        return true;
    }
    let kind = kind.as_str();
    match filter {
        "func" | "function" => {
            matches!(
                kind,
                "function" | "async_function" | "method" | "async_method"
            )
        }
        "method" => matches!(kind, "method" | "async_method"),
        "type" => matches!(
            kind,
            "type" | "struct" | "interface" | "class" | "enum" | "trait" | "record" | "protocol"
        ),
        "const" | "constant" => kind == "constant",
        "var" | "variable" => kind == "variable",
        _ => kind.contains(filter),
    }
}

/// The source lines of a symbol, at most `max_lines` of them (0 for all), and
/// whether that limit cut it.
pub fn extract_symbol_body(content: &str, symbol: &Symbol, max_lines: usize) -> (String, bool) {
    let content = content.replace("\r\n", "\n");
    let lines: Vec<&str> = content.split('\n').collect();
    let Some(start) = symbol.location.line.checked_sub(1) else {
        return Default::default();
    };
    if start >= lines.len() {
        return Default::default();
    }
    let mut end = symbol
        .location
        .end_line
        .saturating_sub(1)
        .clamp(start, lines.len() - 1);
    let truncated = max_lines > 0 && end - start + 1 > max_lines;
    if truncated {
        end = start + max_lines - 1;
    }
    (lines[start..=end].join("\n"), truncated)
}

/// The names of changed symbols, without those holding another of them: a
/// class is touched by every change to one of its methods.
pub fn innermost_names(touched: &[&Symbol]) -> Vec<String> {
    touched
        .iter()
        .filter(|outer| {
            let (start, end) = line_span(outer);
            !touched.iter().any(|inner| {
                let (from, to) = line_span(inner);
                start <= from && to <= end && (from, to) != (start, end)
            })
        })
        .map(|symbol| symbol.qualified_name())
        .collect()
}

/// The first and last line of a symbol.
fn line_span(symbol: &Symbol) -> (usize, usize) {
    let start = symbol.location.line;
    (start, symbol.location.end_line.max(start))
}

/// The tightest symbol containing a 1-based line, such as a method rather than
/// its class.
pub fn enclosing_symbol(file: &FileSnapshot, line: usize) -> Option<&Symbol> {
    file.tightest(Around::Any, line, |_| true)
}

/// Every symbol whose lines, with the decorators above them, overlap one of the
/// changed ranges, in file order. An empty range, where lines were removed,
/// only touches the symbols that contain the lines on both sides of it.
pub fn symbols_touching_lines<'a>(file: &'a FileSnapshot, ranges: &[LineRange]) -> Vec<&'a Symbol> {
    let text = CodeText::new(file);
    let code: Vec<&str> = text.code().split('\n').collect();
    file.symbols
        .iter()
        .filter(|s| {
            let (line, end) = line_span(s);
            let reached = |start| ranges.iter().any(|r| start <= r.end && end >= r.start);
            // Looked for only when a change is just above.
            let above =
                |r: &LineRange| r.start < line && r.end.saturating_add(MAX_DECORATOR_LINES) >= line;
            reached(line) || (ranges.iter().any(above) && reached(decorated_start(file, &code, s)))
        })
        .collect()
}

/// The first line of a symbol's decorators, annotations, attributes, template
/// header or separate C return type, or of the symbol itself.
fn decorated_start(file: &FileSnapshot, code: &[&str], symbol: &Symbol) -> usize {
    let language = file.language.as_str();
    let (mut first, mut open) = (symbol.location.line, 0_isize);
    let top = symbol
        .location
        .line
        .saturating_sub(MAX_DECORATOR_LINES)
        .max(1);
    for number in (top..symbol.location.line).rev() {
        let Some(&line) = code.get(number - 1) else {
            break;
        };
        // Lines of an unrelated symbol are its own. Symbols nest, so the
        // tightest one here tells whether any of them ends above this one.
        let above = |other: &Symbol| line_span(other).1 < symbol.location.line;
        if enclosing_symbol(file, number).is_some_and(above) {
            break;
        }
        let trimmed = line.trim();
        let count = |set: &str| line.chars().filter(|&c| set.contains(c)).count() as isize;
        open += count(")]}") - count("([{");
        // Inside a decorator that spans lines.
        if open > 0 {
            continue;
        }
        let decorates = match language {
            "c" | "cpp" => {
                trimmed.starts_with("template")
                    || (!trimmed.is_empty()
                        && trimmed
                            .chars()
                            .all(|c| c.is_alphanumeric() || " _*&:<>,".contains(c)))
            }
            "cs" => trimmed.starts_with('['),
            _ => trimmed.starts_with('@') || trimmed.starts_with("#["),
        };
        if open < 0 {
            break;
        }
        if decorates {
            first = number;
        } else if !trimmed.is_empty() {
            break;
        }
    }
    first
}

/// A file's text with CRLF endings normalized, and the same text with comments
/// and literals blanked. Without the parser's spans everything counts as code.
pub(super) struct CodeText<'a> {
    raw: Cow<'a, str>,
    blanked: Option<String>,
}

impl<'a> CodeText<'a> {
    pub(super) fn new(file: &'a FileSnapshot) -> Self {
        let raw = if file.content.contains("\r\n") {
            Cow::Owned(file.content.replace("\r\n", "\n"))
        } else {
            Cow::Borrowed(file.content.as_str())
        };
        let blanked = file.lexed.then(|| blank_spans(&raw, &file.non_code));
        CodeText { raw, blanked }
    }

    pub(super) fn raw(&self) -> &str {
        &self.raw
    }

    pub(super) fn code(&self) -> &str {
        self.blanked.as_deref().unwrap_or(&self.raw)
    }
}

/// How far a search goes.
struct Bounds<'a> {
    /// The most non-test usages it can be asked to list.
    limit: usize,
    /// Where more files than the number name the symbol, the only ones read.
    among: Option<(&'a HashSet<usize>, usize)>,
    /// The files holding the name as a word, ascending, where already known.
    naming: Option<&'a [usize]>,
}

impl Bounds<'_> {
    /// Those of [`Indexer::find_references`].
    const LISTED: Bounds<'static> = Bounds {
        limit: usize::MAX,
        among: None,
        naming: None,
    };
}

/// How many more hits of each sort a search can list. Hits matched by name
/// only have room of their own: confirmed ones are listed first.
#[derive(Clone, Copy)]
struct Room {
    definitions: usize,
    /// Confirmed and name-only.
    references: [usize; 2],
    tests: [usize; 2],
}

impl Room {
    const ALL: Room = Room {
        definitions: usize::MAX,
        references: [usize::MAX; 2],
        tests: [usize::MAX; 2],
    };

    /// What [`summarize`] lists under `limit`.
    fn listed(limit: usize) -> Room {
        // By default tests get less room than the code that runs; a caller who
        // asks for more gets it for both.
        let tests = if limit > DEFAULT_REFERENCE_LIMIT {
            limit
        } else {
            limit / 2 + 10
        };
        Room {
            definitions: limit.max(MIN_DEFINITION_LIMIT),
            references: [limit; 2],
            tests: [tests; 2],
        }
    }

    /// Cuts the next file's hits to what still fits and leaves the rest only
    /// counted.
    fn take(&mut self, hits: &mut FileHits) {
        if hits.defs.len() > self.definitions {
            hits.more_defs += hits.defs.len() - self.definitions;
            hits.defs.truncate(self.definitions);
            hits.defs.shrink_to_fit();
        }
        self.definitions -= hits.defs.len();
        let cut = |room: &mut [usize; 2], list: &mut Vec<ReferenceHit>, dropped: &mut usize| {
            let before = list.len();
            list.retain(|hit| {
                let room = &mut room[usize::from(hit.by_name)];
                let kept = *room > 0;
                *room = room.saturating_sub(1);
                kept
            });
            if list.len() < before {
                *dropped += before - list.len();
                list.shrink_to_fit();
            }
        };
        cut(&mut self.references, &mut hits.refs, &mut hits.more_refs);
        cut(&mut self.tests, &mut hits.tests, &mut hits.more_tests);
    }
}

/// The lines of one file that declare the name searched for.
#[derive(Default)]
struct Declared {
    /// Definitions of the symbol asked for.
    definitions: HashSet<usize>,
    /// Declarations of something else, such as another type's method, and
    /// whether each declares a constant or variable.
    others: HashMap<usize, bool>,
}

/// What a request's `file_path` says about the definitions searched for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// Nothing, or that one of them is in it or in what it imports.
    Defined,
    /// It is indexed and neither defines the name nor imports what does.
    Elsewhere,
    /// It is on disk and not indexed, as vendored code is: what is indexed
    /// under the name is something else.
    Unindexed,
}

/// The definitions named in the note about a shared name.
const DEFINITIONS_NAMED: usize = 5;

/// The note for a search that several definitions answer to.
fn shared_name(name: &str, named: &[String], definitions: usize) -> String {
    let more = definitions - named.len();
    let more = if more > 0 {
        format!(", +{more} more")
    } else {
        String::new()
    };
    format!(
        "{definitions} definitions share the name `{name}` ({}{more}). `-> definition` marks a use of that one, where the code shows it; the others may use any of them. Pass Type.name and file_path to ask about one.",
        named.join(", ")
    )
}

/// What one request looks for in each file.
struct Query<'a> {
    name: &'a str,
    /// The type of a `Type.name` query.
    member: Option<&'a Member<'a>>,
    visibility: &'a Visibility<'a>,
    targets: &'a Targets,
    asked: Asked,
}

/// The definitions asked for, as type inference sees them.
fn targets(
    files: &[Arc<FileSnapshot>],
    types: &TypeIndex,
    shared: &Shared,
    name: &str,
    def_file: &str,
    defines: &dyn Fn(&Symbol) -> bool,
) -> Targets {
    let mut found: Vec<(usize, &Symbol)> = types
        .files_declaring(name)
        .iter()
        .flat_map(|&pos| {
            let at = pos as usize;
            files[at].symbols.iter().map(move |s| (at, s))
        })
        .filter(|(_, s)| s.name == name && defines(s))
        .collect();
    if found.iter().any(|&(at, _)| files[at].path == def_file) {
        found.retain(|&(at, _)| files[at].path == def_file);
    }
    let evaluator = Evaluator::new(files, types, shared);
    Targets::new(&evaluator, name, found.into_iter())
}

/// Sorts the occurrences of the name in a file into definitions, usages, and
/// test usages. Declaring something else of that name is not a usage. With
/// type inference, or else the text of a `Type.name` query's receivers, uses of
/// something else are left out and doubtful ones are marked.
fn scan_lines(
    file: &FileSnapshot,
    query: &Query,
    types: Option<(&Evaluator, usize, Family)>,
    declared: &Declared,
    room: Room,
    hits: &mut FileHits,
) {
    let Query {
        name,
        member,
        visibility,
        targets,
        asked,
    } = *query;
    let is_test = is_test_path(&file.path);
    let text = CodeText::new(file);
    let code_lines: Vec<&str> = text.code().split('\n').collect();
    let lines = text.raw().split('\n').zip(&code_lines);
    let context = FileContext::new(file, &text, visibility);
    let mut offset = 0;
    // Confirmed and name-only hits kept so far, of references and of tests.
    let mut kept_count = [[0; 2]; 2];
    for (index, (raw, &code)) in lines.enumerate() {
        let line = index + 1;
        let start = offset;
        offset += code.len() + 1;
        if declared.definitions.contains(&line) {
            if hits.defs.len() >= room.definitions {
                hits.more_defs += 1;
                continue;
            }
            hits.defs.push(ReferenceHit {
                file_path: file.path.clone(),
                line,
                column: raw.find(name).map_or(0, |at| at + 1),
                kind: "definition",
                text: snippet(raw),
                is_test,
                ..ReferenceHit::default()
            });
            continue;
        }
        let Some(mut column) = find_identifier(code, name) else {
            continue;
        };
        let own = declared.others.get(&line).and_then(|&value| {
            if value {
                Some(column)
            } else {
                declared_column(code, name)
            }
        });
        let mut verdict = None;
        let mut ruled_out = false;
        let mut from = column;
        let occurrences = std::iter::from_fn(|| {
            let at = from + find_identifier(code.get(from..)?, name)?;
            from = at + name.len();
            Some(at)
        });
        for at in occurrences.take(MAX_OCCURRENCES_PER_LINE) {
            if Some(at) == own {
                continue;
            }
            if !visibility.allows(&context, &code_lines, index, at) {
                ruled_out = true;
                continue;
            }
            // In JavaScript `$` is part of a name.
            let dollar = matches!(file.language.as_str(), "js" | "ts")
                && (code[..at].ends_with('$') && !name.starts_with('$')
                    || code[at + name.len()..].starts_with('$') && !name.ends_with('$'));
            if dollar {
                continue;
            }
            let found = match types {
                Some((evaluator, position, family)) => {
                    let before = code_before(&code_lines, index, at);
                    let access = before.ends_with('.') && !before.ends_with("..")
                        || family == Family::Rust && before.ends_with("::");
                    let found = targets.judge(evaluator, position, start + at, access);
                    // A class body names its own members.
                    let body = family == Family::Python
                        && !access
                        && enclosing_symbol(file, line).is_some_and(|s| {
                            s.kind == "class" && member.is_some_and(|m| m.parent() == s.name)
                        });
                    if body && found == Receiver::Unknown {
                        Receiver::Target
                    } else {
                        found
                    }
                }
                None => member.map_or(Receiver::Target, |member| {
                    member.classify(file, &context, &code_lines, index, at)
                }),
            };
            // The line is listed for its most telling occurrence.
            if verdict.is_none_or(|best| found > best) {
                (column, verdict) = (at, Some(found));
            }
            if found == Receiver::Target {
                break;
            }
        }
        let enclosing = enclosing_symbol(file, line);
        let verdict = match (asked, verdict) {
            // What types show to be an indexed definition is not the one asked
            // for, which is not indexed.
            (Asked::Unindexed, Some(Receiver::Target)) if types.is_some() => Some(Receiver::Other),
            (Asked::Unindexed | Asked::Elsewhere, Some(Receiver::Target)) => {
                Some(Receiver::Unknown)
            }
            _ => verdict,
        };
        let by_name = match verdict {
            None | Some(Receiver::Other) => {
                hits.ruled_out += usize::from(ruled_out || verdict.is_some());
                continue;
            }
            Some(Receiver::Unknown) => {
                // `save(): void` inside another interface declares, not uses.
                let elsewhere = member.is_some_and(|_| {
                    enclosing.is_some_and(|s| declares_member(s, code, column, name))
                });
                if elsewhere {
                    continue;
                }
                true
            }
            Some(Receiver::Target) => false,
        };
        let (kept, more, room) = if is_test {
            (&mut hits.tests, &mut hits.more_tests, room.tests)
        } else {
            (&mut hits.refs, &mut hits.more_refs, room.references)
        };
        let doubt = usize::from(by_name);
        let count = &mut kept_count[usize::from(is_test)][doubt];
        if *count >= room[doubt] {
            *more += 1;
            continue;
        }
        *count += 1;
        let mut kind = classify_reference(code, column, name);
        let script = matches!(file.language.as_str(), "js" | "ts");
        if script && kind == "call" && declares_method(code, column, name) {
            kind = "reference";
        }
        if (script || file.language == "py") && is_decorator(code, column, name) {
            kind = "call";
        }
        let target = if asked == Asked::Defined {
            types
                .and_then(|(evaluator, position, _)| {
                    targets.attribute(evaluator, position, start + column)
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        kept.push(ReferenceHit {
            file_path: file.path.clone(),
            line,
            column: column + 1,
            kind,
            enclosing_symbol: enclosing.map(Symbol::qualified_name).unwrap_or_default(),
            text: snippet(raw),
            is_test,
            by_name,
            typed: types.is_some() && !by_name,
            target,
            ..ReferenceHit::default()
        });
    }
}

/// The other bindings of one symbol whose uses are looked up.
const MAX_VALUE_ALIASES: usize = 8;

/// Words an alias can be spelled as that no bare use of it can be.
fn is_reserved(language: &str, word: &str) -> bool {
    let words: &[&str] = match language {
        "js" | "ts" => &[
            // TypeScript's types of these names.
            "any",
            "bigint",
            "boolean",
            "never",
            "number",
            "object",
            "string",
            "symbol",
            "undefined",
            "unknown",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "default",
            "delete",
            "do",
            "else",
            "enum",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "function",
            "if",
            "import",
            "in",
            "instanceof",
            "new",
            "null",
            "return",
            "super",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "typeof",
            "var",
            "void",
            "while",
            "with",
        ],
        _ => &[],
    };
    words.contains(&word)
}

/// Adds the uses of a symbol under other names to a file's hits.
fn scan_aliases(
    file: &FileSnapshot,
    aliases: &BTreeSet<Alias>,
    judge: Option<(&Evaluator, usize, &Targets)>,
    hits: &mut FileHits,
) {
    // A file declaring the name itself means its own, unless the alias is
    // qualified as `module.name`. `const name = require(…)` imports it rather
    // than declaring it.
    let active: Vec<&Alias> = aliases
        .iter()
        .filter(|alias| {
            alias.text != alias.name
                || !file.symbols.iter().any(|s| {
                    s.name == alias.name
                        && s.parent.is_empty()
                        && !file.line(s.location.line).contains("require(")
                })
        })
        .collect();
    if active.is_empty() {
        return;
    }
    let is_test = is_test_path(&file.path);
    let text = CodeText::new(file);
    let mut listed: HashSet<usize> = hits
        .defs
        .iter()
        .chain(&hits.refs)
        .chain(&hits.tests)
        .map(|hit| hit.line)
        .collect();
    let code_lines: Vec<&str> = text.code().split('\n').collect();
    let lines = text.raw().split('\n').zip(&code_lines);
    let mut offset = 0;
    for (index, (raw, &code)) in lines.enumerate() {
        let line = index + 1;
        let start = offset;
        offset += code.len() + 1;
        for &alias in &active {
            let Some(at) = find_identifier(code, &alias.text) else {
                continue;
            };
            if listed.contains(&line) {
                continue;
            }
            // `export { f as function }` leaves the keyword a keyword: only
            // `module.function` can mean the alias.
            if is_reserved(&file.language, &alias.text)
                && !code_before(&code_lines, index, at).ends_with('.')
            {
                continue;
            }
            let column = at + alias.text.len() - alias.name.len();
            let mut found = judge.map_or(Receiver::Target, |(evaluator, position, targets)| {
                let access = code_before(&code_lines, index, column).ends_with('.');
                targets.judge_alias(evaluator, position, start + column, access, &alias.name)
            });
            if alias.imported && found == Receiver::Unknown {
                found = Receiver::Target;
            }
            if found == Receiver::Other {
                continue;
            }
            listed.insert(line);
            let hit = ReferenceHit {
                file_path: file.path.clone(),
                line,
                column: column + 1,
                kind: if alias.imported && code.contains("require(") {
                    "import"
                } else {
                    classify_reference(code, column, &alias.name)
                },
                enclosing_symbol: enclosing_symbol(file, line)
                    .map(Symbol::qualified_name)
                    .unwrap_or_default(),
                text: snippet(raw),
                is_test,
                by_name: found == Receiver::Unknown,
                typed: judge.is_some() && found == Receiver::Target,
                alias: alias.name.clone(),
                ..ReferenceHit::default()
            };
            if is_test {
                hits.tests.push(hit);
            } else {
                hits.refs.push(hit);
            }
        }
    }
    hits.refs.sort_by_key(|hit| hit.line);
    hits.tests.sort_by_key(|hit| hit.line);
}

/// The names past which they are looked up word by word rather than by one
/// pattern.
const MAX_PATTERN_NAMES: usize = 64;
/// The searches of a batch from which their names are looked up together.
const BATCH_NAMED: usize = 4;

/// For each name, the files holding it as a word, ascending: one reading of
/// the project for all the searches of a hop. `None` where the pattern for
/// them cannot be built, and each search reads for itself.
fn naming(
    files: &[Arc<FileSnapshot>],
    search_cache: Option<&SearchCache>,
    names: &[&str],
    cancel: &Cancel,
) -> Option<Vec<Vec<usize>>> {
    let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    let mut wanted: HashMap<&str, Vec<usize>> = HashMap::new();
    for (at, name) in names.iter().enumerate() {
        wanted.entry(name).or_default().push(at);
    }
    // A pattern of thousands of names is far slower than looking up each
    // word of the text, which finds those made of word bytes alone.
    let many = wanted.len() > MAX_PATTERN_NAMES;
    let by_word = |name: &str| many && !name.is_empty() && name.bytes().all(|b| is_word(&b));
    // Bounded at both ends, no name can hide another, such as `get` does
    // `getAll`. Where an end is not of word bytes, as in `$ref`, it stays
    // open.
    let bound = |byte: Option<u8>| match byte {
        Some(b) if is_word(&b) => "(?-u:\\b)",
        _ => "",
    };
    let pattern: Vec<String> = wanted
        .keys()
        .filter(|name| !by_word(name))
        .map(|name| {
            let (start, end) = (name.bytes().next(), name.bytes().next_back());
            format!("{}{}{}", bound(start), regex::escape(name), bound(end))
        })
        .collect();
    let pattern = match pattern.is_empty() {
        true => None,
        false => Some(Regex::new(&pattern.join("|")).ok()?),
    };
    let prepared = search_cache
        .map(SearchCache::files)
        .filter(|prepared| prepared.len() == files.len());
    let blooms: Option<Vec<BloomQuery>> =
        (prepared.is_some() && !many && wanted.len() <= 32).then(|| {
            wanted
                .keys()
                .map(|name| BloomQuery::for_exact(name))
                .collect()
        });
    let held: Vec<Vec<usize>> = files
        .par_iter()
        .enumerate()
        .map(|(file_at, file)| {
            let mut held: Vec<usize> = Vec::new();
            if cancel.requested() {
                return held;
            }
            if let (Some(prepared), Some(blooms)) = (prepared, &blooms) {
                let entry = &prepared[file_at];
                if !blooms.iter().any(|b| entry.matches_bloom(b)) {
                    return held;
                }
            }
            let mut seen: HashSet<usize> = HashSet::new();
            let mut hold = |at: &Vec<usize>| {
                if seen.insert(at[0]) {
                    held.extend(at);
                }
            };
            if many {
                let words = file.content.as_bytes().split(|b| !is_word(b));
                for word in words.filter(|word| !word.is_empty()) {
                    let word = std::str::from_utf8(word).unwrap_or_default();
                    if let Some(at) = wanted.get(word) {
                        hold(at);
                    }
                }
            }
            if let Some(pattern) = &pattern {
                for found in pattern.find_iter(&file.content) {
                    if let Some(at) = wanted.get(found.as_str()) {
                        hold(at);
                    }
                }
            }
            held
        })
        .collect();
    let mut naming = vec![Vec::new(); names.len()];
    for (file, held) in held.iter().enumerate() {
        for &name in held {
            naming[name].push(file);
        }
    }
    Some(naming)
}

/// Whether the line declares a member of an interface or object type.
fn declares_member(enclosing: &Symbol, code: &str, column: usize, name: &str) -> bool {
    matches!(enclosing.kind.as_str(), "interface" | "type")
        && code[..column].trim().is_empty()
        && code[column + name.len()..]
            .trim_start()
            .starts_with(['?', '(', ':', '<'])
}

/// The declared name on a definition line. In `func (e *Error) Error()` that is
/// the one followed by a parameter list, not the receiver type.
pub(super) fn declared_column(line: &str, name: &str) -> Option<usize> {
    let mut first = None;
    let mut generic = None;
    let mut from = 0;
    while from < line.len() {
        let Some(found) = find_identifier(&line[from..], name) else {
            break;
        };
        let at = from + found;
        from = at + name.len();
        first.get_or_insert(at);
        let rest = line[from..].trim_start_matches([' ', '\t']);
        if rest.starts_with('(') {
            return Some(at);
        }
        if generic.is_none() && rest.starts_with(['[', '<']) {
            generic = Some(at);
        }
    }
    generic.or(first)
}

/// Orders the files of a search and applies its limits.
fn summarize(search: NameSearch) -> ReferenceResult {
    let limit = search.limit;
    let kind_filter = search.kind;
    let listed = Room::listed(limit);
    let mut result = ReferenceResult {
        symbol: search.symbol,
        engines: search.engines,
        notes: search.notes,
        ..ReferenceResult::default()
    };
    let shared = search.shared;
    let mut buckets: Vec<FileHits> = search.buckets.into_values().collect();
    buckets.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.file_path.cmp(&b.file_path))
    });
    // Matched by name only, listed after the confirmed ones.
    let (mut named, mut named_tests) = (Vec::new(), Vec::new());
    // Those a server asked did not report, listed after those it did.
    let (mut missed, mut missed_tests) = (Vec::new(), Vec::new());
    for mut bucket in buckets {
        if !kind_filter.is_empty() {
            bucket.refs.retain(|h| h.kind == kind_filter);
            bucket.tests.retain(|h| h.kind == kind_filter);
            bucket.unconfirmed.retain(|h| h.kind == kind_filter);
        }
        result.ruled_out += bucket.ruled_out;
        let dropped = bucket.dropped();
        let uses = FileUses {
            references: bucket.refs.len() + bucket.more_refs,
            tests: bucket.tests.len() + bucket.more_tests,
            unconfirmed: bucket.unconfirmed.len(),
            path: bucket.file_path.clone(),
        };
        if uses.references + uses.tests + uses.unconfirmed > 0 {
            result.uses.push(uses);
        }
        result.unconfirmed_total += bucket.unconfirmed.len();
        let room = limit - result.unconfirmed.len();
        result
            .unconfirmed
            .extend(bucket.unconfirmed.into_iter().take(room));
        let hits = bucket.defs.len() + bucket.refs.len() + bucket.tests.len() + dropped;
        if hits == 0 {
            continue;
        }
        result.total_files += 1;
        result.total_hits += hits;
        result.definitions_total += bucket.defs.len() + bucket.more_defs;
        result.truncated |= bucket.more_refs + bucket.more_tests > 0;
        let room = listed.definitions - result.definitions.len();
        result
            .definitions
            .extend(bucket.defs.into_iter().take(room));
        for (hits, confirmed, unreported, doubtful, room) in [
            (
                bucket.refs,
                &mut result.references,
                &mut missed,
                &mut named,
                listed.references,
            ),
            (
                bucket.tests,
                &mut result.test_refs,
                &mut missed_tests,
                &mut named_tests,
                listed.tests,
            ),
        ] {
            for hit in hits {
                let by_name = hit.by_name;
                let list = if by_name {
                    &mut *doubtful
                } else if hit.unreported {
                    &mut *unreported
                } else {
                    &mut *confirmed
                };
                if list.len() < room[usize::from(by_name)] {
                    list.push(hit);
                } else {
                    result.truncated = true;
                }
            }
        }
    }
    // Servers tell definitions apart, or say that they were not asked to.
    let told = !result.engines.is_empty()
        || result
            .notes
            .iter()
            .any(|n| n.contains("definitions share this name"));
    let used = result.total_hits > result.definitions_total;
    result.shared_note = shared.filter(|_| used && !told);
    result.notes.extend(result.shared_note.clone());
    result.uses.sort_by(|a, b| a.path.cmp(&b.path));
    for (list, unreported, doubtful, room) in [
        (&mut result.references, missed, named, listed.references),
        (
            &mut result.test_refs,
            missed_tests,
            named_tests,
            listed.tests,
        ),
    ] {
        list.extend(unreported);
        list.extend(doubtful);
        if list.len() > room[0] {
            list.truncate(room[0]);
            result.truncated = true;
        }
    }
    result
}

/// Whether the receivers of uses in a language are read by their types.
pub(super) fn reads_types(language: &str) -> bool {
    Family::of(language).is_some()
}

/// The byte offset of the first whole-word occurrence of `name`.
pub(super) fn find_identifier(line: &str, name: &str) -> Option<usize> {
    // Bytes are classified one at a time, as they always have been.
    let word = |b: u8| is_letter_or_digit(char::from(b)) || b == b'_';
    let bytes = line.as_bytes();
    let step = name.chars().next()?.len_utf8();
    let mut offset = 0;
    loop {
        let at = offset + line.get(offset..)?.find(name)?;
        let left = at == 0 || !word(bytes[at - 1]);
        if left && bytes.get(at + name.len()).is_none_or(|&b| !word(b)) {
            return Some(at);
        }
        offset = at + step;
    }
}

/// Whether the name at byte `column` is what decorates the declaration below,
/// as in `@name` and `@app.name`: that calls it. In `@name.setter` it does not.
fn is_decorator(code: &str, column: usize, name: &str) -> bool {
    let after = code
        .get(column + name.len()..)
        .unwrap_or_default()
        .trim_start();
    if !(after.is_empty() || after.starts_with('(')) {
        return false;
    }
    let before = code.get(..column).unwrap_or_default().trim_start();
    before.strip_prefix('@').is_some_and(|path| {
        path.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))
    })
}

/// Whether an occurrence at byte `column` of a line of code is an import, a
/// call, or another reference.
pub(super) fn classify_reference(code: &str, column: usize, name: &str) -> &'static str {
    let trimmed = code.trim();
    let imports = ["import ", "from ", "use ", "using "];
    if imports.iter().any(|word| trimmed.starts_with(word)) {
        return "import";
    }
    // CommonJS `const { foo } = require(...)` or `const foo = require(...)`.
    if let Some(after_occ) = code.get(column + name.len()..) {
        if let Some((_, rhs)) = after_occ.split_once('=') {
            let rhs = rhs.trim_start();
            if !rhs.starts_with('=') && rhs.starts_with("require(") {
                return "import";
            }
        }
    }
    let after = code
        .as_bytes()
        .get(column + name.len()..)
        .unwrap_or_default();
    let spaces = after.iter().take_while(|&&b| matches!(b, b' ' | b'\t'));
    let rest = &after[spaces.count()..];
    // Unwrap TypeScript/JS optional chaining `fn?.(` and non-null `fn!(`.
    let call_rest = rest
        .strip_prefix(b"?.")
        .or_else(|| rest.strip_prefix(b"!"))
        .unwrap_or(rest);
    match call_rest.first() {
        Some(b'(') => return "call",
        // Tagged template literal: `` tag`...` ``.
        Some(b'`') if rest.starts_with(b"`") => return "call",
        // Generic call such as `foo<T>(x)`, `foo[T](x)`, or multi-line `foo<\n`.
        Some(b'[') if call_rest.contains(&b'(') => return "call",
        Some(b'<')
            if call_rest.contains(&b'(')
                || (call_rest.len() == 1
                    || call_rest[1..].iter().all(|b| {
                        b.is_ascii_alphanumeric()
                            || matches!(b, b' ' | b'\t' | b'_' | b',' | b'.' | b':' | b'&' | b'<')
                    })) =>
        {
            return "call";
        }
        _ => {}
    }
    // JSX component instantiation: `<Component ...` / `<Component/>` / `<Component>`.
    if name.starts_with(char::is_uppercase) {
        let before = code.get(..column).unwrap_or_default().trim_end();
        if before.ends_with('<')
            && !before.ends_with("<<")
            && !before.ends_with("</")
            && rest
                .first()
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'/' | b'>'))
        {
            return "call";
        }
    }
    "reference"
}
