//! Replaces name matches with type-aware usages from language servers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::search::snippet;
use super::symbols::{
    classify_reference, declared_column, enclosing_symbol, reads_types, CodeText,
};
use super::{in_scope, Indexer, ReferenceHit};
use crate::cancel::Cancel;
use crate::lsp::{Position, ReferenceProvider};
use crate::model::{FileSnapshot, Symbol};
use crate::parser::{is_component, is_test_path};
use crate::util;

/// Covers a server loading a project for the first time.
const PRECISE_TIMEOUT: Duration = Duration::from_secs(60);
/// Bounds the queries for a common name.
const MAX_PRECISE_DEFINITIONS: usize = 8;
const DEADLINE_EXCEEDED: &str = "context deadline exceeded";

/// The matches in one file.
#[derive(Default)]
pub(super) struct FileHits {
    /// Empty for a file that was not searched.
    pub file_path: String,
    pub priority: u8,
    pub defs: Vec<ReferenceHit>,
    pub refs: Vec<ReferenceHit>,
    pub tests: Vec<ReferenceHit>,
    /// Name matches that a server did not report.
    pub unconfirmed: Vec<ReferenceHit>,
    /// Hits of each sort beyond those kept above, which are only counted.
    pub more_defs: usize,
    pub more_refs: usize,
    pub more_tests: usize,
    /// Lines naming the symbol that were found to mean something else.
    pub ruled_out: usize,
}

impl FileHits {
    pub(super) fn dropped(&self) -> usize {
        self.more_defs + self.more_refs + self.more_tests
    }

    pub(super) fn total(&self) -> usize {
        self.defs.len() + self.refs.len() + self.tests.len() + self.dropped()
    }
}

/// One reference request and what has been found for it.
#[derive(Default)]
pub(super) struct NameSearch {
    /// How many files were read for it.
    pub files_read: usize,
    /// The symbol as asked for.
    pub symbol: String,
    /// The bare name, empty when there is nothing to search for.
    pub name: String,
    pub parent: String,
    pub def_file: String,
    /// The note that several definitions answer to the name.
    pub shared: Option<String>,
    pub scope: String,
    /// Optional usage-kind filter ("call", "import", "reference"), empty for all.
    pub kind: String,
    pub include_tests: bool,
    pub limit: usize,
    pub deadline: Option<Instant>,
    pub names_only: bool,
    /// Not every file naming the symbol was read.
    pub narrowed: bool,
    /// The files with hits (all those searched when a server is to be asked),
    /// by position in the index.
    pub buckets: BTreeMap<usize, FileHits>,
    pub engines: Vec<String>,
    pub notes: Vec<String>,
}

struct Definition<'a> {
    file: &'a FileSnapshot,
    line: usize,
    label: String,
}

struct Query {
    /// The index of the search it belongs to.
    search: usize,
    language: String,
    at: Position,
    label: String,
    deadline: Instant,
}

/// The usages a server reported, each with the label of its definition.
type Usages = Vec<(Position, String)>;
/// What one server answered, by search.
type Answers = HashMap<usize, Result<Usages, String>>;

/// Which server answers for each language, asked once.
struct Servers {
    provider: Arc<dyn ReferenceProvider>,
    by_language: HashMap<String, Result<Option<String>, String>>,
}

impl Servers {
    /// The server for a language, noting why a supported one cannot be used.
    fn name(&mut self, language: &str, notes: &mut Vec<String>) -> Option<String> {
        let provider = &self.provider;
        let known = self
            .by_language
            .entry(language.to_string())
            .or_insert_with(|| provider.server(language));
        match known {
            Ok(name) => name.clone().filter(|name| !name.is_empty()),
            Err(why) => {
                let note = format!("{why}; those files are matched by name.");
                if !notes.contains(&note) {
                    notes.push(note);
                }
                None
            }
        }
    }
}

impl Indexer {
    /// Replaces the name matches of each search with type-aware usages, for
    /// every language whose server can answer. Where one cannot, the name
    /// matches stay and a note says why. Different servers are queried in
    /// parallel; `files` are those the buckets were built from.
    pub(super) fn refine(
        &self,
        provider: Arc<dyn ReferenceProvider>,
        files: &[Arc<FileSnapshot>],
        searches: &mut [NameSearch],
        cancel: &Cancel,
    ) {
        let mut servers = Servers {
            provider,
            by_language: HashMap::new(),
        };
        let limit = Instant::now() + PRECISE_TIMEOUT;

        // What each server is to be asked, and for each search the servers
        // asked (in order) and how many definitions it has.
        let mut work: BTreeMap<String, Vec<Query>> = BTreeMap::new();
        let mut asked: Vec<(Vec<String>, usize)> = Vec::with_capacity(searches.len());
        for (index, search) in searches.iter_mut().enumerate() {
            let definitions = if search.name.is_empty() || search.names_only {
                Vec::new()
            } else {
                definitions_of(files, search)
            };
            let mut names: Vec<String> = Vec::new();
            if definitions.len() > MAX_PRECISE_DEFINITIONS {
                search.notes.push(format!(
                    "{} definitions share this name; pass file_path or Type.name for type-aware results.",
                    definitions.len()
                ));
                asked.push((names, 0));
                continue;
            }
            let deadline = search.deadline.map_or(limit, |d| d.min(limit));
            for definition in &definitions {
                // No server reads Vue or Svelte files.
                if is_component(&definition.file.path) {
                    continue;
                }
                let language = &definition.file.language;
                let Some(server) = servers.name(language, &mut search.notes) else {
                    continue;
                };
                let text = CodeText::new(definition.file);
                let line = definition.line.checked_sub(1);
                let Some(column) = line
                    .and_then(|n| text.code().split('\n').nth(n))
                    .and_then(|line| declared_column(line, &search.name))
                else {
                    continue;
                };
                if !names.contains(&server) {
                    names.push(server.clone());
                }
                work.entry(server).or_default().push(Query {
                    search: index,
                    language: language.clone(),
                    at: Position {
                        path: definition.file.path.clone(),
                        line: definition.line,
                        column,
                        name: search.name.clone(),
                    },
                    label: definition.label.clone(),
                    deadline,
                });
            }
            asked.push((names, definitions.len()));
        }
        if work.is_empty() {
            return;
        }

        let hashes: HashMap<String, String> = files
            .iter()
            .map(|f| (f.path.clone(), f.hash.clone()))
            .collect();
        let mut answers = ask_servers(servers.provider.as_ref(), &work, &hashes, cancel);
        let positions: HashMap<&str, usize> = files
            .iter()
            .enumerate()
            .map(|(n, f)| (f.path.as_str(), n))
            .collect();

        for (index, (search, (names, definitions))) in searches.iter_mut().zip(asked).enumerate() {
            let mut usages = Vec::new();
            for name in names {
                let answer = answers
                    .get_mut(&name)
                    .and_then(|by_search| by_search.remove(&index));
                match answer {
                    Some(Err(why)) => search.notes.push(format!(
                        "{name} could not answer ({why}); those files are matched by name."
                    )),
                    Some(Ok(found)) if !found.is_empty() => {
                        search.engines.push(name);
                        usages.extend(found);
                    }
                    _ => search.notes.push(format!(
                        "{name} found no usages; matches in its files are by name only."
                    )),
                }
            }
            if !search.engines.is_empty() {
                apply(search, files, &positions, usages, definitions, &mut servers);
            }
        }
    }
}

/// Runs each server's queries on a thread of its own.
fn ask_servers(
    provider: &dyn ReferenceProvider,
    work: &BTreeMap<String, Vec<Query>>,
    hashes: &HashMap<String, String>,
    cancel: &Cancel,
) -> HashMap<String, Answers> {
    thread::scope(|scope| {
        let running: Vec<_> = work
            .iter()
            .map(|(server, queries)| {
                (
                    server,
                    scope.spawn(move || ask(provider, queries, hashes, cancel)),
                )
            })
            .collect();
        running
            .into_iter()
            .map(|(server, thread)| {
                let answers = thread.join().unwrap_or_else(|p| panic::resume_unwind(p));
                (server.clone(), answers)
            })
            .collect()
    })
}

/// Asks one server its queries in turn. After a failure the rest of that
/// search's queries are skipped, and none is started past its deadline (which
/// would make the server look hung) or once the call is cancelled.
fn ask(
    provider: &dyn ReferenceProvider,
    queries: &[Query],
    hashes: &HashMap<String, String>,
    cancel: &Cancel,
) -> Answers {
    let mut answers = Answers::new();
    for query in queries {
        if cancel.requested() {
            break;
        }
        let answer = answers
            .entry(query.search)
            .or_insert_with(|| Ok(Vec::new()));
        let Ok(found) = answer else { continue };
        let reply = if Instant::now() >= query.deadline {
            Err(DEADLINE_EXCEEDED.to_string())
        } else {
            provider
                .references(&query.language, &query.at, hashes, query.deadline)
                .map_err(|e| format!("{e:#}"))
        };
        match reply {
            Ok(positions) => {
                found.extend(positions.into_iter().map(|at| (at, query.label.clone())));
            }
            Err(why) => *answer = Err(why),
        }
    }
    answers
}

/// Rebuilds a search's buckets around the usages its servers reported. A server
/// only sees what its project settings include, so what it did not report is
/// never dropped: uses that reading the code shows stay among the others,
/// marked, and name matches are kept apart. Declarations of the name are not
/// usages.
fn apply(
    search: &mut NameSearch,
    files: &[Arc<FileSnapshot>],
    positions: &HashMap<&str, usize>,
    usages: Usages,
    definitions: usize,
    servers: &mut Servers,
) {
    let confirmed: HashSet<(&str, usize)> = usages
        .iter()
        .map(|(at, _)| (at.path.as_str(), at.line))
        .collect();
    for (&at, bucket) in &mut search.buckets {
        let file = &files[at];
        let server = servers.name(&file.language, &mut search.notes);
        if !server.is_some_and(|name| search.engines.contains(&name)) {
            continue;
        }
        let declared: HashSet<usize> = file
            .symbols
            .iter()
            .filter(|s| s.name == search.name)
            .map(|s| s.location.line)
            .collect();
        // Only types show a use; in other languages a name is all there is.
        let typed = reads_types(&file.language);
        let unreported = |hit: &ReferenceHit| {
            !declared.contains(&hit.line)
                && !confirmed.contains(&(hit.file_path.as_str(), hit.line))
        };
        for list in [&mut bucket.refs, &mut bucket.tests] {
            for mut hit in std::mem::take(list) {
                if !unreported(&hit) {
                    continue;
                }
                if typed && !hit.by_name {
                    hit.unreported = true;
                    list.push(hit);
                } else {
                    bucket.unconfirmed.push(hit);
                }
            }
        }
    }

    let mut seen = HashSet::new();
    let mut texts: HashMap<usize, CodeText> = HashMap::new();
    for (at, label) in &usages {
        let Some(&index) = positions.get(at.path.as_str()) else {
            continue;
        };
        if !seen.insert(at) {
            continue;
        }
        let file = &files[index];
        let is_test = is_test_path(&file.path);
        if (is_test && !search.include_tests) || !in_scope(&file.path, &search.scope) {
            continue;
        }
        let text = texts.entry(index).or_insert_with(|| CodeText::new(file));
        let Some(number) = at.line.checked_sub(1) else {
            continue;
        };
        let (Some(raw), Some(code)) = (
            text.raw().split('\n').nth(number),
            text.code().split('\n').nth(number),
        ) else {
            continue;
        };
        if at.column > code.len() {
            continue;
        }
        let hit = ReferenceHit {
            file_path: file.path.clone(),
            line: at.line,
            column: at.column + 1,
            kind: classify_reference(code, at.column, &search.name),
            enclosing_symbol: enclosing_symbol(file, at.line)
                .map(Symbol::qualified_name)
                .unwrap_or_default(),
            text: snippet(raw),
            is_test,
            target: if definitions > 1 {
                label.clone()
            } else {
                String::new()
            },
            by_name: false,
            typed: true,
            alias: String::new(),
            unreported: false,
        };
        let bucket = search.buckets.entry(index).or_insert_with(|| FileHits {
            file_path: file.path.clone(),
            priority: 2,
            ..FileHits::default()
        });
        if is_test {
            bucket.tests.push(hit);
        } else {
            bucket.refs.push(hit);
        }
    }
}

/// Whether [`Indexer::refine`] would ask a server about a search: it has
/// definitions, and not too many.
pub(super) fn may_be_asked(files: &[Arc<FileSnapshot>], search: &NameSearch) -> bool {
    let definitions = files
        .iter()
        .filter(|file| search.def_file.is_empty() || file.path == search.def_file)
        .flat_map(|file| &file.symbols)
        .filter(|symbol| names(search, symbol))
        .take(MAX_PRECISE_DEFINITIONS + 1)
        .count();
    (1..=MAX_PRECISE_DEFINITIONS).contains(&definitions)
}

fn names(search: &NameSearch, symbol: &Symbol) -> bool {
    symbol.name == search.name && (search.parent.is_empty() || symbol.parent == search.parent)
}

/// The definitions a search names; same-named ones are told apart by file.
fn definitions_of<'a>(files: &'a [Arc<FileSnapshot>], search: &NameSearch) -> Vec<Definition<'a>> {
    let mut found: Vec<Definition> = Vec::new();
    let mut labels: HashMap<String, usize> = HashMap::new();
    for file in files {
        if !search.def_file.is_empty() && file.path != search.def_file {
            continue;
        }
        for symbol in &file.symbols {
            if !names(search, symbol) {
                continue;
            }
            let label = symbol.qualified_name();
            *labels.entry(label.clone()).or_default() += 1;
            found.push(Definition {
                file,
                line: symbol.location.line,
                label,
            });
        }
    }
    for definition in &mut found {
        if labels.get(&definition.label).is_some_and(|&n| n > 1) {
            let file = util::base(&definition.file.path);
            definition.label.push_str(&format!(" ({file})"));
        }
    }
    found
}

#[cfg(test)]
mod tests;
