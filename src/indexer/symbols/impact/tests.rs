use std::fs;

use tempfile::TempDir;

use super::*;
use crate::storage::MemoryStorage;

fn project(files: &[(&str, &str)]) -> (TempDir, Indexer) {
    let root = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        let full = root.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let index = Indexer::new(root.path(), 2, Box::new(MemoryStorage::default()));
    index.index("").unwrap();
    (root, index)
}

fn impact(index: &Indexer, file: &str, symbol: &str, depth: usize) -> ImpactReport {
    let options = ImpactOptions {
        file_path: file.to_string(),
        symbol: symbol.to_string(),
        depth,
        ..ImpactOptions::default()
    };
    index.analyze_impact(&options).unwrap()
}

/// Each call as `hop file:line caller`, `?` where matched by name.
fn calls(sites: &[CallSite]) -> Vec<String> {
    sites
        .iter()
        .map(|s| {
            let doubt = if s.by_name { "?" } else { "" };
            format!("{} {}:{} {}{doubt}", s.hop, s.file_path, s.line, s.caller)
        })
        .collect()
}

const GO_MOD: (&str, &str) = ("go.mod", "module ex.com/app\n\ngo 1.23\n");

fn chain() -> (TempDir, Indexer) {
    project(&[
        GO_MOD,
        ("store/store.go", "package store\n\nfunc Save() {}\n"),
        (
            "svc/svc.go",
            "package svc\n\nimport \"ex.com/app/store\"\n\nfunc Put() { store.Save() }\n",
        ),
        (
            "api/api.go",
            "package api\n\nimport \"ex.com/app/svc\"\n\nfunc Handle() { svc.Put() }\n",
        ),
        (
            "api/api_test.go",
            "package api\n\nimport \"testing\"\n\nfunc TestHandle(t *testing.T) { Handle() }\n",
        ),
        (
            "store/other_test.go",
            "package store\n\nimport \"testing\"\n\nfunc TestNothing(t *testing.T) {}\n",
        ),
    ])
}

#[test]
fn callers_are_walked_to_the_depth_asked() {
    let (_root, index) = chain();
    let report = impact(&index, "store/store.go", "Save", 1);
    assert_eq!(calls(&report.callers), ["1 svc/svc.go:5 Put"]);
    assert_eq!(report.affected_tests, Vec::<String>::new());

    // The default is two hops.
    let report = impact(&index, "store/store.go", "Save", 0);
    assert_eq!(report.depth, 2);
    assert_eq!(
        calls(&report.callers),
        ["1 svc/svc.go:5 Put", "2 api/api.go:5 Handle"]
    );

    let report = impact(&index, "store/store.go", "Save", 3);
    assert_eq!(report.affected_tests, ["api/api_test.go"]);
    assert_eq!(report.risk_level, "low");
    // A test of the package that calls nothing is not claimed to be affected,
    // and not lost either.
    assert_eq!(report.uncalled_tests, ["store/other_test.go"]);
    assert_eq!(report.direct_dependents, ["svc/svc.go"]);
}

#[test]
fn a_cycle_of_calls_ends() {
    let (_root, index) = project(&[
        ("a.py", "from b import g\n\ndef f(n):\n    g(n)\n    f(n)\n"),
        ("b.py", "from a import f\n\ndef g(n):\n    f(n)\n"),
        ("c.py", "from b import g\n\ndef h():\n    g(1)\n"),
    ]);
    let report = impact(&index, "a.py", "f", 6);
    assert_eq!(
        calls(&report.callers),
        ["1 b.py:4 g", "2 c.py:4 h"],
        "{report:?}"
    );
}

#[test]
fn calls_through_an_interface_reach_its_implementations() {
    let files = [
        GO_MOD,
        (
            "bind/bind.go",
            "package bind\n\ntype Binding interface {\n\tBind() error\n}\n\n\
             type JSON struct{}\n\nfunc (JSON) Bind() error { return nil }\n\n\
             func Use(b Binding) error { return b.Bind() }\n",
        ),
        (
            "bind/bind_test.go",
            "package bind\n\nimport \"testing\"\n\nfunc TestUse(t *testing.T) { Use(JSON{}) }\n",
        ),
    ];
    let (_root, index) = project(&files);
    let report = impact(&index, "bind/bind.go", "JSON.Bind", 2);
    let site = &report.callers[0];
    assert_eq!(
        (site.caller.as_str(), site.calls.as_str(), site.through),
        ("Use", "Binding.Bind", true),
        "{report:?}"
    );
    assert_eq!(report.affected_tests, ["bind/bind_test.go"]);

    // Changing the interface's method names what implements it.
    let report = impact(&index, "bind/bind.go", "Binding.Bind", 1);
    assert_eq!(report.implementations, ["JSON.Bind (bind/bind.go:9)"]);
}

#[test]
fn a_method_many_types_implement_is_not_counted_as_a_call_of_one() {
    let mut source = String::from("package s\n\ntype Shape interface {\n\tArea() int\n}\n\n");
    for name in ["A", "B", "C", "D", "E"] {
        source.push_str(&format!(
            "type {name} struct{{}}\n\nfunc ({name}) Area() int {{ return 1 }}\n\n"
        ));
    }
    source.push_str("func Total(s Shape) int { return s.Area() }\n");
    let (_root, index) = project(&[GO_MOD, ("s/s.go", &source)]);
    let report = impact(&index, "s/s.go", "C.Area", 2);
    assert_eq!(report.callers, [], "{report:?}");
    assert_eq!(report.dispatched.len(), 1);
    assert_eq!(report.dispatched[0].one_of, 5);
    // It may well be called, so it is not said to be safe.
    assert_eq!(report.risk_level, "unknown");
}

#[test]
fn name_matches_are_followed_only_where_names_point_at_the_type() {
    let (_root, index) = project(&[
        (
            "client.ts",
            "export class SocketClient {\n  close() {}\n}\n",
        ),
        (
            "use.ts",
            "export function stop(ctx: any) {\n  ctx.socketClient.close();\n}\n",
        ),
        (
            "other.ts",
            "export function end(server: any) {\n  server.close();\n}\n",
        ),
    ]);
    let report = impact(&index, "client.ts", "SocketClient.close", 2);
    assert_eq!(calls(&report.callers), ["1 use.ts:2 stop?"], "{report:?}");
    assert_eq!(report.unverified_total, 1);
    assert_eq!(report.unverified[0].file_path, "other.ts");
}

#[test]
fn unknown_callers_are_never_called_low_risk() {
    let (_root, index) = project(&[
        GO_MOD,
        (
            "a/a.go",
            "package a\n\ntype T struct{}\n\nfunc (T) Write() {}\n",
        ),
        (
            "b/b.go",
            "package b\n\nfunc use() {\n\tx := something()\n\tx.Write()\n}\n",
        ),
        ("c/schema.sql", "CREATE TABLE orders (id int);\n"),
        ("d/app.py", "@app.route('/')\ndef home():\n    pass\n"),
    ]);
    let report = impact(&index, "a/a.go", "T.Write", 2);
    assert_eq!(report.callers, []);
    assert_eq!(report.unverified_total, 1);
    assert_eq!(report.risk_level, "unknown", "{report:?}");
    // Kinds whose callers cannot be told, and what a framework calls.
    assert_eq!(impact(&index, "c/schema.sql", "", 2).risk_level, "unknown");
    let report = impact(&index, "d/app.py", "home", 2);
    assert_eq!(report.risk_level, "unknown", "{report:?}");
    assert!(report.unknown_reason.contains("decorated"), "{report:?}");
}

#[test]
fn a_files_symbols_are_followed_together() {
    let (_root, index) = project(&[
        GO_MOD,
        (
            "m/m.go",
            "package m\n\nfunc Add() {}\n\nfunc Sub() {}\n\nfunc helper() { Add() }\n",
        ),
        (
            "u/u.go",
            "package u\n\nimport \"ex.com/app/m\"\n\nfunc One() { m.Add() }\n\nfunc Two() { m.Sub() }\n",
        ),
        (
            "u/u_test.go",
            "package u\n\nimport \"testing\"\n\nfunc TestTwo(t *testing.T) { Two() }\n",
        ),
    ]);
    let report = impact(&index, "m/m.go", "", 2);
    assert_eq!(report.targets, ["Add", "Sub", "helper"]);
    assert_eq!(
        calls(&report.callers),
        [
            "1 u/u.go:5 One",
            "1 u/u.go:7 Two",
            "2 u/u_test.go:5 TestTwo"
        ]
    );
    assert_eq!(report.affected_tests, ["u/u_test.go"]);
}

#[test]
fn a_function_inside_another_is_reached_through_it() {
    let (_root, index) = project(&[
        (
            "a.py",
            "def outer():\n    def inner():\n        pass\n    return inner\n",
        ),
        ("b.py", "from a import outer\n\ndef main():\n    outer()\n"),
    ]);
    let report = impact(&index, "a.py", "inner", 2);
    let callers: Vec<(usize, &str)> = report
        .callers
        .iter()
        .map(|s| (s.hop, s.caller.as_str()))
        .collect();
    assert_eq!(callers, [(1, "outer"), (2, "main")], "{report:?}");
}

#[test]
fn calls_of_other_overloads_are_left_out() {
    let (_root, index) = project(&[
        (
            "A.java",
            "public class A {\n  static void low() {}\n  public static void save(int a) { low(); }\n  public static void save(int a, int b) {}\n}\n",
        ),
        (
            "B.java",
            "public class B {\n  void one() { A.save(1); }\n  void two() { A.save(1, 2); }\n}\n",
        ),
    ]);
    let report = impact(&index, "A.java", "A.low", 2);
    assert_eq!(
        calls(&report.callers),
        ["1 A.java:3 A.save", "2 B.java:2 B.one"],
        "{report:?}"
    );
}

#[test]
fn every_caller_of_a_hub_is_followed() {
    let mut files = vec![("hub.py".to_string(), "def hub():\n    pass\n".to_string())];
    for n in 0..60 {
        files.push((
            format!("m{n}.py"),
            format!("from hub import hub\n\ndef f{n}():\n    hub()\n"),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (_root, index) = project(&files);
    let report = impact(&index, "hub.py", "hub", 2);
    assert_eq!(report.callers.len(), 60);
    assert_eq!(report.risk_level, "critical");
    assert_eq!(report.cut_off, Vec::<String>::new());
}

#[test]
fn lines_that_only_declare_are_not_calls() {
    for (language, line, name) in [
        (
            "java",
            "      @Override public void write(JsonWriter out, T value) {",
            "write",
        ),
        (
            "java",
            "  public Object read(JsonReader in) throws IOException {",
            "read",
        ),
        ("ts", "  close() {", "close"),
        ("js", "  async load(id): Promise<void> {", "load"),
    ] {
        let column = line.find(&format!("{name}(")).unwrap();
        assert!(declares_unindexed(language, line, column), "{line}");
    }
    for (language, line, name) in [
        ("java", "    if (ready(x)) {", "ready"),
        ("java", "    return new Gson() {", "Gson"),
        ("java", "    out.write(value);", "write"),
        ("java", "    writer.write(x, () -> {", "write"),
        ("ts", "  it('works', () => {", "it"),
        ("ts", "  if (close()) {", "close"),
        ("ts", "  const x = load(1) || {", "load"),
    ] {
        let column = line.find(&format!("{name}(")).unwrap();
        assert!(!declares_unindexed(language, line, column), "{line}");
    }
}

#[test]
fn words_of_names() {
    assert_eq!(words("initTRPC"), ["init", "trpc"]);
    assert_eq!(words("WsClient"), ["client"]);
    assert_eq!(words("socket_client2"), ["socket", "client2"]);
    assert!(resembles("reply", "Reply"));
    assert!(resembles("wsClient", "WsClient"));
    assert!(!resembles("server", "WsClient"));
}

#[test]
fn tests_to_run_are_those_that_call_the_change() {
    let (_root, index) = project(&[
        GO_MOD,
        (
            "p/p.go",
            "package p\n\nfunc Changed() {}\n\nfunc Other() {}\n",
        ),
        (
            "p/changed_test.go",
            "package p\n\nimport \"testing\"\n\nfunc TestA(t *testing.T) { Changed() }\n",
        ),
        (
            "p/unrelated_test.go",
            "package p\n\nimport \"testing\"\n\nfunc TestB(t *testing.T) { Other() }\n",
        ),
    ]);
    let found = index.tests_to_run(&[("p/p.go".to_string(), vec!["Changed".to_string()])]);
    assert_eq!(Vec::from_iter(found.reached), ["p/changed_test.go"]);
    assert!(found.by_import.is_empty());
    // Where no call reaches a test, the package's tests are named apart.
    let found = index.tests_to_run(&[("p/p.go".to_string(), vec!["Missing".to_string()])]);
    assert!(found.reached.is_empty());
    assert_eq!(
        Vec::from_iter(found.by_import),
        ["p/changed_test.go", "p/unrelated_test.go"]
    );
}

#[test]
fn a_bare_name_means_the_top_level_definition() {
    let (_root, index) = project(&[
        GO_MOD,
        (
            "web/serve.go",
            "package web\n\ntype Server struct{}\n\nfunc Serve() {}\n\nfunc (s *Server) Serve() {}\n",
        ),
        (
            "web/use.go",
            "package web\n\nfunc Start() { Serve() }\n\nfunc Run(s *Server) { s.Serve() }\n",
        ),
    ]);
    let report = impact(&index, "web/serve.go", "Serve", 1);
    assert_eq!(calls(&report.callers), ["1 web/use.go:3 Start"]);
    let report = impact(&index, "web/serve.go", "Server.Serve", 1);
    assert_eq!(calls(&report.callers), ["1 web/use.go:5 Run"]);
}

#[test]
fn a_guess_is_not_chained_onto_another() {
    let (_root, index) = project(&[
        (
            "lib/store.js",
            "export class Store {\n  persist() {}\n}\n",
        ),
        (
            "lib/job.js",
            "import { Store } from './store.js'\n\nexport class Job {\n  run(thing) {\n    thing.persist()\n  }\n}\n",
        ),
        (
            "lib/task.js",
            "export class Task {\n  run() {}\n}\n",
        ),
        ("lib/main.js", "export function main(x) {\n  x.run()\n}\n"),
    ]);
    let report = impact(&index, "lib/store.js", "Store.persist", 2);
    // `Job.run` may call it. What calls some `run` is a second guess.
    assert_eq!(calls(&report.callers), ["1 lib/job.js:5 Job.run?"]);
}

#[test]
fn what_is_inside_a_function_is_told_as_by_looking_at_all_of_them() {
    let symbol = |kind: &str, line: usize, end_line: usize| Symbol {
        kind: kind.to_string(),
        location: crate::model::Location {
            line,
            end_line,
            ..Default::default()
        },
        ..Symbol::default()
    };
    // Nested, adjacent, sharing lines, and a class that is no function.
    let file = FileSnapshot {
        symbols: vec![
            symbol("class", 1, 40),
            symbol("function", 2, 10),
            symbol("function", 3, 4),
            symbol("variable", 5, 5),
            symbol("function", 10, 12),
            symbol("function", 13, 13),
            symbol("variable", 13, 13),
            symbol("method", 20, 30),
            symbol("variable", 25, 31),
            symbol("variable", 30, 30),
        ],
        ..FileSnapshot::default()
    };
    let nesting = Nesting::of(&file);
    for inner in &file.symbols {
        let (start, end) = (inner.location.line, inner.location.end_line);
        let naive = file.symbols.iter().any(|outer| {
            is_function(&outer.kind)
                && outer.location.line < start
                && end <= outer.location.end_line
        });
        assert_eq!(nesting.holds(inner), naive, "{start}-{end}");
    }
}

#[test]
fn callees_are_walked_to_the_depth_asked() {
    let (_root, index) = chain();
    let report = index
        .analyze_impact(&ImpactOptions {
            file_path: "api/api.go".to_string(),
            symbol: "Handle".to_string(),
            depth: 1,
            direction: ImpactDirection::Callees,
            ..ImpactOptions::default()
        })
        .unwrap();
    let list: Vec<String> = report
        .callees
        .iter()
        .map(|s| {
            format!(
                "{} {}:{} -> {}:{}",
                s.hop, s.from_symbol, s.line, s.target_file, s.target_symbol
            )
        })
        .collect();
    assert_eq!(list, ["1 Handle:5 -> svc/svc.go:Put"]);

    let deep = index
        .analyze_impact(&ImpactOptions {
            file_path: "api/api.go".to_string(),
            symbol: "Handle".to_string(),
            depth: 2,
            direction: ImpactDirection::Both,
            ..ImpactOptions::default()
        })
        .unwrap();
    let deep_list: Vec<String> = deep
        .callees
        .iter()
        .map(|s| {
            format!(
                "{} {} -> {}:{}",
                s.hop, s.from_symbol, s.target_file, s.target_symbol
            )
        })
        .collect();
    assert_eq!(
        deep_list,
        ["1 Handle -> svc/svc.go:Put", "2 Put -> store/store.go:Save"]
    );
    // Upstream callers are also populated when direction is Both.
    assert!(deep.callers.iter().any(|c| c.caller == "TestHandle"));
}

#[test]
fn callee_walk_terminates_on_cycles_and_skips_stdlib() {
    let (_root, index) = project(&[
        (
            "a.py",
            "import os\nfrom b import step_b\n\ndef step_a(x):\n    os.path.join('a', 'b')\n    step_b(x)\n",
        ),
        (
            "b.py",
            "from a import step_a\n\ndef step_b(x):\n    step_a(x)\n",
        ),
    ]);
    let report = index
        .analyze_impact(&ImpactOptions {
            file_path: "a.py".to_string(),
            symbol: "step_a".to_string(),
            depth: 5,
            direction: ImpactDirection::Callees,
            ..ImpactOptions::default()
        })
        .unwrap();
    let targets: Vec<(&str, usize)> = report
        .callees
        .iter()
        .map(|s| (s.target_symbol.as_str(), s.hop))
        .collect();
    assert_eq!(targets, [("step_b", 1), ("step_a", 2)]);
}

#[test]
fn callees_resolve_aliases_barrels_constructors_and_new_methods() {
    // TypeScript: import alias, barrel re-export, constructor, and chained call.
    let (_root, ts_index) = project(&[
        (
            "store.ts",
            "export class Store {\n  constructor(url: string) {}\n  save() {}\n}\nexport function makeStore(): Store { return new Store('db') }\nexport function flushAll() {}\n",
        ),
        ("index.ts", "export * from './store'\n"),
        (
            "app.ts",
            "import { flushAll as persist, Store, makeStore } from './index'\n\
             export function run() {\n\
               const s = new Store('x')\n\
               makeStore().save()\n\
               persist()\n\
             }\n",
        ),
    ]);
    let ts_report = ts_index
        .analyze_impact(&ImpactOptions {
            file_path: "app.ts".to_string(),
            symbol: "run".to_string(),
            depth: 1,
            direction: ImpactDirection::Callees,
            ..ImpactOptions::default()
        })
        .unwrap();
    let ts_targets: Vec<(&str, &str)> = ts_report
        .callees
        .iter()
        .map(|c| (c.target_file.as_str(), c.target_symbol.as_str()))
        .collect();
    assert!(
        ts_targets.contains(&("store.ts", "flushAll")),
        "expected aliased barrel callee flushAll: {ts_targets:?}"
    );
    assert!(
        ts_targets.contains(&("store.ts", "Store.constructor")),
        "expected constructor callee: {ts_targets:?}"
    );
    assert!(
        ts_targets.contains(&("store.ts", "Store.save")),
        "expected chained method callee Store.save: {ts_targets:?}"
    );

    // Rust: qualified Type::new() is no longer dropped as a call keyword, and `use ... as` alias resolves.
    let (_root, rs_index) = project(&[
        ("src/lib.rs", "pub mod store;\npub mod app;\n"),
        (
            "src/store.rs",
            "pub struct Store;\nimpl Store {\n    pub fn new() -> Self { Store }\n}\npub fn write_disk() {}\n",
        ),
        (
            "src/app.rs",
            "use crate::store::{Store, write_disk as persist};\n\
             pub fn start() {\n\
                 let _s = Store::new();\n\
                 persist();\n\
             }\n",
        ),
    ]);
    let rs_report = rs_index
        .analyze_impact(&ImpactOptions {
            file_path: "src/app.rs".to_string(),
            symbol: "start".to_string(),
            depth: 1,
            direction: ImpactDirection::Callees,
            ..ImpactOptions::default()
        })
        .unwrap();
    let rs_targets: Vec<(&str, &str)> = rs_report
        .callees
        .iter()
        .map(|c| (c.target_file.as_str(), c.target_symbol.as_str()))
        .collect();
    assert!(
        rs_targets.contains(&("src/store.rs", "Store.new")),
        "expected Store.new callee: {rs_targets:?}"
    );
    assert!(
        rs_targets.contains(&("src/store.rs", "write_disk")),
        "expected aliased Rust callee write_disk: {rs_targets:?}"
    );

    // Go: aliased package import `st "example.com/app/store"` resolves `st.Save()`.
    let (_root, go_index) = project(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        ("store/store.go", "package store\n\nfunc Save() {}\n"),
        (
            "app/app.go",
            "package app\n\nimport st \"example.com/app/store\"\n\nfunc Run() { st.Save() }\n",
        ),
    ]);
    let go_report = go_index
        .analyze_impact(&ImpactOptions {
            file_path: "app/app.go".to_string(),
            symbol: "Run".to_string(),
            depth: 1,
            direction: ImpactDirection::Callees,
            ..ImpactOptions::default()
        })
        .unwrap();
    let go_targets: Vec<(&str, &str)> = go_report
        .callees
        .iter()
        .map(|c| (c.target_file.as_str(), c.target_symbol.as_str()))
        .collect();
    assert_eq!(go_targets, [("store/store.go", "Save")]);
}
