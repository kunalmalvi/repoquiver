use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use tempfile::TempDir;

use super::*;
use crate::indexer::{ReferenceOptions, ReferenceResult};
use crate::storage::MemoryStorage;

/// Answers Go queries from a table keyed by the definition's file.
#[derive(Default)]
struct Fake {
    answers: HashMap<&'static str, Vec<Position>>,
    error: Option<&'static str>,
}

fn position(path: &str, line: usize, column: usize) -> Position {
    Position {
        path: path.to_string(),
        line,
        column,
        name: String::new(),
    }
}

impl ReferenceProvider for Fake {
    fn server(&self, language: &str) -> Result<Option<String>, String> {
        match language {
            "go" => Ok(Some("gopls".to_string())),
            "py" => Err("pyright is unavailable: not installed".to_string()),
            _ => Ok(None),
        }
    }

    fn references(
        &self,
        _: &str,
        at: &Position,
        _: &HashMap<String, String>,
        _: Instant,
    ) -> Result<Vec<Position>> {
        match self.error {
            Some(error) => Err(anyhow!(error)),
            None => Ok(self
                .answers
                .get(at.path.as_str())
                .cloned()
                .unwrap_or_default()),
        }
    }
}

fn project(files: &[(&str, &str)]) -> (TempDir, Indexer) {
    let root = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        fs::write(root.path().join(rel), content).unwrap();
    }
    let index = Indexer::new(root.path(), 2, Box::new(MemoryStorage::default()));
    index.index("").unwrap();
    (root, index)
}

fn precise_project() -> (TempDir, Indexer) {
    project(&[
        (
            "a.go",
            "package m\n\ntype A struct{}\n\nfunc (A) Close() {}\n",
        ),
        (
            "b.go",
            "package m\n\ntype B struct{}\n\nfunc (B) Close() {}\n",
        ),
        (
            // Receivers of unknown type: only a server can tell them apart.
            "use.go",
            "package m\n\nfunc use() {\n\ta.Close()\n\tb.Close()\n}\n",
        ),
        ("web.py", "def run(x):\n    x.Close()\n"),
    ])
}

fn places(hits: &[ReferenceHit]) -> String {
    let places: Vec<String> = hits
        .iter()
        .map(|h| match h.target.as_str() {
            "" => format!("{}:{}", h.file_path, h.line),
            target => format!("{}:{}={target}", h.file_path, h.line),
        })
        .collect();
    places.join(" ")
}

fn options(symbol: &str) -> ReferenceOptions {
    ReferenceOptions {
        symbol: symbol.to_string(),
        ..ReferenceOptions::default()
    }
}

fn find(index: &Indexer, symbol: &str) -> ReferenceResult {
    index.find_references(&options(symbol))
}

#[test]
fn type_aware_references_separate_same_named_methods() {
    let (_root, index) = precise_project();
    index.set_reference_provider(Arc::new(Fake {
        answers: HashMap::from([
            ("a.go", vec![position("use.go", 4, 3)]),
            ("b.go", vec![position("use.go", 5, 3)]),
        ]),
        error: None,
    }));

    let one = find(&index, "A.Close");
    // Python has no server here, so its name match stays.
    assert_eq!(places(&one.references), "use.go:4 web.py:2");
    assert_eq!(one.engines, ["gopls"]);
    let first = &one.references[0];
    assert_eq!(
        (first.kind, first.enclosing_symbol.as_str()),
        ("call", "use")
    );
    // The server's answer does not include b.Close(); it stays visible, apart.
    assert_eq!(places(&one.unconfirmed), "use.go:5");
    assert_eq!(one.unconfirmed_total, 1);
    assert_eq!(
        one.notes,
        ["pyright is unavailable: not installed; those files are matched by name."]
    );

    let both = find(&index, "Close");
    assert_eq!(
        places(&both.references),
        "use.go:4=A.Close use.go:5=B.Close web.py:2"
    );
}

#[test]
fn name_matches_stay_when_the_server_cannot_answer() {
    let (_root, index) = precise_project();
    for (note, error) in [
        (
            "gopls could not answer (boom); those files are matched by name.",
            Some("boom"),
        ),
        (
            "gopls found no usages; matches in its files are by name only.",
            None,
        ),
    ] {
        index.set_reference_provider(Arc::new(Fake {
            error,
            ..Fake::default()
        }));
        let result = find(&index, "A.Close");
        // By name alone, both calls show up, but not the definition of B.Close.
        assert_eq!(places(&result.references), "use.go:4 use.go:5 web.py:2");
        assert!(result.references.iter().all(|hit| hit.by_name));
        assert!(result.engines.is_empty());
        assert_eq!(result.notes, [note]);
    }
}

#[test]
fn nothing_is_asked_after_the_deadline_or_when_names_suffice() {
    let (_root, index) = precise_project();
    index.set_reference_provider(Arc::new(Fake {
        answers: HashMap::from([("a.go", vec![position("use.go", 4, 3)])]),
        error: None,
    }));
    let late = index.find_references(&ReferenceOptions {
        deadline: Some(Instant::now()),
        ..options("A.Close")
    });
    assert_eq!(places(&late.references), "use.go:4 use.go:5 web.py:2");
    assert_eq!(
        late.notes,
        ["gopls could not answer (context deadline exceeded); those files are matched by name."]
    );
    let names = index.find_references(&ReferenceOptions {
        names_only: true,
        ..options("A.Close")
    });
    assert!(names.notes.is_empty() && names.engines.is_empty());
}

#[test]
fn too_many_definitions_are_not_asked_about() {
    let definitions = "package m\n".to_string()
        + &(0..9)
            .map(|n| format!("\ntype T{n} struct{{}}\n\nfunc (T{n}) Run() {{}}\n"))
            .collect::<String>();
    let (_root, index) = project(&[("a.go", &definitions)]);
    index.set_reference_provider(Arc::new(Fake::default()));
    assert_eq!(
        find(&index, "Run").notes,
        ["9 definitions share this name; pass file_path or Type.name for type-aware results."]
    );
}

/// The first query to each server waits until all three servers have one in
/// flight, which only happens if they are asked at the same time.
#[derive(Default)]
struct Meeting {
    /// The language of every query, in order of arrival.
    asked: Mutex<Vec<String>>,
    arrived: Condvar,
}

impl ReferenceProvider for Meeting {
    fn server(&self, language: &str) -> Result<Option<String>, String> {
        Ok(Some(format!("{language}-server")))
    }

    fn references(
        &self,
        language: &str,
        at: &Position,
        _: &HashMap<String, String>,
        deadline: Instant,
    ) -> Result<Vec<Position>> {
        let mut asked = self.asked.lock().unwrap();
        asked.push(language.to_string());
        self.arrived.notify_all();
        let servers = |asked: &mut Vec<String>| asked.iter().collect::<HashSet<_>>().len() < 3;
        let (asked, waited) = self
            .arrived
            .wait_timeout_while(asked, Duration::from_secs(10), servers)
            .unwrap();
        drop(asked);
        assert!(!waited.timed_out(), "servers were asked one after another");
        assert!(deadline > Instant::now());
        Ok(vec![position(&at.path, at.line, at.column)])
    }
}

#[test]
fn different_servers_are_asked_in_parallel_under_one_deadline() {
    let (_root, index) = project(&[
        ("a.go", "package m\n\nfunc Run() {}\nfunc Other() {}\n"),
        ("b.py", "def Run():\n    pass\n"),
        ("c.rs", "pub fn Other() {}\n"),
    ]);
    let meeting = Arc::new(Meeting::default());
    index.set_reference_provider(meeting.clone());
    let deadline = Some(Instant::now() + Duration::from_secs(30));
    let requests: Vec<ReferenceOptions> = ["Run", "Other"]
        .iter()
        .map(|symbol| ReferenceOptions {
            deadline,
            ..options(symbol)
        })
        .collect();
    let results = index.find_references_batch(&requests);
    assert_eq!(results[0].engines, ["go-server", "py-server"]);
    assert_eq!(results[1].engines, ["go-server", "rs-server"]);
    assert_eq!(meeting.asked.lock().unwrap().len(), 4);
}

#[test]
fn declared_column_skips_the_receiver() {
    for (line, name, want) in [
        ("func (e *Error) Error() string", "Error", 16),
        ("func (s *Set[T]) Set(v T)", "Set", 17),
        ("func Map[T any](x T)", "Map", 5),
        ("class Error(Error):", "Error", 6),
        ("pub fn new<T>(value: T) -> new {", "new", 7),
    ] {
        assert_eq!(declared_column(line, name), Some(want), "{line}");
    }
    assert_eq!(declared_column("x := 1", "y"), None);
}

#[test]
fn uses_the_code_shows_stay_listed_where_the_server_reports_none() {
    let (_root, index) = project(&[
        (
            "a.go",
            "package m\n\ntype A struct{}\n\nfunc (A) Close() {}\n",
        ),
        ("use.go", "package m\n\nfunc use(a A) {\n\ta.Close()\n}\n"),
        (
            "use_test.go",
            "package m\n\nfunc helper(a A, x X) {\n\ta.Close()\n\tx.Close()\n}\n",
        ),
    ]);
    index.set_reference_provider(Arc::new(Fake {
        answers: HashMap::from([("a.go", vec![position("use.go", 4, 3)])]),
        error: None,
    }));
    let found = index.find_references(&ReferenceOptions {
        include_tests: true,
        ..options("A.Close")
    });
    assert_eq!(places(&found.references), "use.go:4");
    assert!(!found.references[0].unreported);
    // Left out by the server, as by a project that excludes its tests.
    assert_eq!(places(&found.test_refs), "use_test.go:4");
    assert!(found.test_refs[0].unreported && !found.test_refs[0].by_name);
    // Its receiver's type is unknown, so only the name says it is a use.
    assert_eq!(places(&found.unconfirmed), "use_test.go:5");
}
