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

fn sample() -> (TempDir, Indexer) {
    project(&[
        ("go.mod", "module example.com/app\n\ngo 1.23\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/app/lib\"\n\nfunc main() { println(lib.Add(1, 2)) }\n",
        ),
        (
            "lib/util.go",
            "package lib\n\n// Add returns the sum of two integers.\nfunc Add(a, b int) int { return a + b }\n",
        ),
        (
            "lib/util_test.go",
            "package lib\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) { if Add(1, 2) != 3 { t.Fail() } }\n",
        ),
        (
            "lib/comments.go",
            "package lib\n\n// Add is mentioned in a comment and \"Add\" in a string.\nfunc Noise() string { return \"Add\" }\n",
        ),
    ])
}

fn references(index: &Indexer, symbol: &str) -> ReferenceResult {
    index.find_references(&ReferenceOptions {
        symbol: symbol.to_string(),
        ..ReferenceOptions::default()
    })
}

fn lines(hits: &[ReferenceHit]) -> String {
    let places: Vec<String> = hits
        .iter()
        .map(|h| format!("{}:{}", h.file_path, h.line))
        .collect();
    places.join(" ")
}

#[test]
fn symbols_are_found_with_their_bodies() {
    let (_root, index) = sample();
    let found = index.find_symbols(&SymbolSearchOptions {
        query: "Add".to_string(),
        exported_only: true,
        include_body: true,
        ..SymbolSearchOptions::default()
    });
    assert_eq!(found[0].file_path, "lib/util.go", "{found:?}");
    assert_eq!(found[0].body, "func Add(a, b int) int { return a + b }");
    assert_eq!(found[0].score, 103.0);
}

#[test]
fn qualified_names_and_kinds_narrow_symbols() {
    let (_root, index) = project(&[(
        "a.ts",
        "export class Store {\n  save() {}\n}\nexport class Cache {\n  save() {}\n}\nfunction saveAll() {}\n",
    )]);
    let find = |query: &str, kind: &str| -> Vec<String> {
        let found = index.find_symbols(&SymbolSearchOptions {
            query: query.to_string(),
            kind: kind.to_string(),
            ..SymbolSearchOptions::default()
        });
        found.iter().map(|m| m.symbol.qualified_name()).collect()
    };
    assert_eq!(find("Store.save", ""), ["Store.save"]);
    assert_eq!(find("Cache::save", "method"), ["Cache.save"]);
    assert_eq!(find("save", "type"), Vec::<String>::new());
    assert_eq!(find("sa", "function").len(), 3);
    assert!(find("  ", "").is_empty());
}

#[test]
fn references_skip_comments_and_strings_and_name_the_caller() {
    let (_root, index) = sample();
    let found = index.find_references(&ReferenceOptions {
        symbol: "Add".to_string(),
        file_path: "lib/util.go".to_string(),
        include_tests: true,
        ..ReferenceOptions::default()
    });
    assert_eq!(found.definitions.len(), 1, "{found:?}");
    assert_eq!(lines(&found.references), "main.go:5");
    let call = &found.references[0];
    assert_eq!(
        (call.enclosing_symbol.as_str(), call.kind),
        ("main", "call")
    );
    assert_eq!(lines(&found.test_refs), "lib/util_test.go:5");
    assert_eq!((found.total_files, found.total_hits), (3, 3));
}

#[test]
fn references_see_interpolations_regexes_and_lifetimes() {
    let (_root, index) = project(&[
        ("a.ts", "export function formatName(u) { return u }\n"),
        (
            "b.ts",
            "import {formatName} from './a'\n\
             export const g = (u) => `hello ${formatName(u)}`\n\
             export const h = (s) => s.replace(/'/g, '') + formatName(s)\n\
             export const i = (u) => `a ${u ? `b ${formatName(u)}` : ''}\n  \
             formatName in template text\n  \
             ${ {k: formatName(u)}.k }`\n\
             export const j = 'formatName(1)' // formatName(2)\n",
        ),
        (
            "lib.rs",
            "pub struct Config;\npub fn take<'a>(c: &'a Config) -> u8 { 0 }\n\
             fn f(x: &'static str, c: Config) {}\nfn g() { let q = '\"'; let s = r#\"Config \"quoted\" \"#; Config; }\n",
        ),
        (
            "p.py",
            "def compute(x):\n    \"\"\"\n    compute the thing: compute(1)\n    \"\"\"\n    return x\n\
             print(f\"{compute(2)}\")\ns = '''\ncompute(3)\n'''\nprint(rf'{{compute}} {compute(4)!r}')\n",
        ),
    ]);
    for (symbol, want) in [
        ("formatName", "b.ts:1 b.ts:2 b.ts:3 b.ts:4 b.ts:6"),
        ("Config", "lib.rs:2 lib.rs:3 lib.rs:4"),
        ("compute", "p.py:6 p.py:10"),
    ] {
        assert_eq!(
            lines(&references(&index, symbol).references),
            want,
            "{symbol}"
        );
    }
}

#[test]
fn a_batch_answers_like_single_requests() {
    let (_root, index) = sample();
    let requests: Vec<ReferenceOptions> = ["Add", "", "Noise"]
        .iter()
        .map(|symbol| ReferenceOptions {
            symbol: symbol.to_string(),
            include_tests: true,
            ..ReferenceOptions::default()
        })
        .collect();
    let batch = index.find_references_batch(&requests);
    assert_eq!(batch.len(), 3);
    for (options, result) in requests.iter().zip(&batch) {
        let single = index.find_references(options);
        assert_eq!(result.references, single.references, "{}", options.symbol);
        assert_eq!(result.test_refs, single.test_refs, "{}", options.symbol);
        assert_eq!(result.total_hits, single.total_hits, "{}", options.symbol);
    }
    assert_eq!(batch[1].total_hits, 0);
}

#[test]
fn impact_of_a_symbol() {
    let (_root, index) = sample();
    let report = index
        .analyze_impact(&ImpactOptions {
            file_path: "lib/util.go".to_string(),
            symbol: "Add".to_string(),
            ..ImpactOptions::default()
        })
        .unwrap();
    assert_eq!(report.direct_dependents, ["main.go"]);
    assert_eq!(report.affected_tests, ["lib/util_test.go"]);
    // One function outside tests calls it.
    assert_eq!(report.risk_level, "low");
    assert_eq!(report.exported_symbols.len(), 1);
    assert_eq!(report.symbol_references.unwrap().references.len(), 1);
    let missing = ImpactOptions {
        file_path: "lib/none.go".to_string(),
        ..ImpactOptions::default()
    };
    assert!(index.analyze_impact(&missing).is_none());
}

#[test]
fn impact_without_known_dependents_is_unknown() {
    let (_root, index) = project(&[
        ("a.sql", "CREATE TABLE a (id int);\n"),
        ("a.go", "package a\n"),
        ("A.cs", "namespace N { public class A {} }\n"),
        (
            "Extra.swift",
            "extension String {\n    func shout() -> String { uppercased() }\n}\n",
        ),
    ]);
    let risk = |file: &str| {
        let options = ImpactOptions {
            file_path: file.to_string(),
            ..ImpactOptions::default()
        };
        index.analyze_impact(&options).unwrap().risk_level
    };
    assert_eq!(risk("a.sql"), "unknown");
    assert_eq!(risk("Extra.swift"), "unknown");
    assert_eq!(risk("a.go"), "low");
    assert_eq!(risk("A.cs"), "low");
}

#[test]
fn bodies_and_enclosing_symbols() {
    let (_root, index) = project(&[(
        "a.py",
        "class A:\r\n    def f(self):\r\n        return 1\r\n\r\n    def g(self):\r\n        return 2\r\n",
    )]);
    let file = index.get_file_info("a.py").unwrap();
    let inner = enclosing_symbol(&file, 3).unwrap();
    assert_eq!(inner.qualified_name(), "A.f");
    let (body, truncated) = extract_symbol_body(&file.content, inner, 1);
    assert_eq!((body.as_str(), truncated), ("    def f(self):", true));
    let ranges = [LineRange { start: 6, end: 6 }];
    let touched: Vec<String> = symbols_touching_lines(&file, &ranges)
        .iter()
        .map(|s| s.qualified_name())
        .collect();
    assert_eq!(touched, ["A", "A.g"]);
}

/// The shortcut that avoids splitting names must not lose a match on parts.
#[test]
fn parts_and_stems_still_match() {
    let (_root, index) = project(&[(
        "a.py",
        "def load_entries():\n    pass\ndef query_cache():\n    pass\n\
         class Parser:\n    def run(self):\n        pass\n",
    )]);
    let find = |query: &str| -> Vec<String> {
        let options = SymbolSearchOptions {
            query: query.to_string(),
            ..SymbolSearchOptions::default()
        };
        let found = index.find_symbols(&options);
        found.iter().map(|m| m.symbol.qualified_name()).collect()
    };
    // "entry" is the stem of "entries", which the name does not contain.
    assert_eq!(find("entry_load"), ["load_entries"]);
    assert_eq!(find("queries_cache"), ["query_cache"]);
    assert_eq!(find("run_parsers"), ["Parser.run"]);
}

/// `file:line` of the usages, with a `?` on those matched by name only.
fn marked(hits: &[ReferenceHit]) -> String {
    let places: Vec<String> = hits
        .iter()
        .map(|h| {
            let mark = if h.by_name { "?" } else { "" };
            format!("{}:{}{mark}", h.file_path, h.line)
        })
        .collect();
    places.join(" ")
}

fn with_tests(index: &Indexer, symbol: &str) -> ReferenceResult {
    index.find_references(&ReferenceOptions {
        symbol: symbol.to_string(),
        include_tests: true,
        ..ReferenceOptions::default()
    })
}

#[test]
fn another_types_definition_is_never_a_usage() {
    let (_root, index) = project(&[
        ("go.mod", "module ex.com/q\n\ngo 1.22\n"),
        (
            "cache/cache.go",
            "package cache\n\ntype Cache struct{}\n\nfunc (c *Cache) Save() {}\n\nfunc use(c *Cache) { c.Save() }\n",
        ),
        (
            "store/store.go",
            "package store\n\ntype Mem struct{}\n\nfunc (m *Mem) Save() {}\n",
        ),
        (
            "store/store_test.go",
            "package store\n\nimport \"testing\"\n\nfunc TestSave(t *testing.T) { (&Mem{}).Save() }\n",
        ),
    ]);
    let found = with_tests(&index, "Cache.Save");
    assert_eq!(lines(&found.definitions), "cache/cache.go:5");
    assert_eq!(marked(&found.references), "cache/cache.go:7");
    assert_eq!(marked(&found.test_refs), "");

    let found = with_tests(&index, "Mem.Save");
    assert_eq!(lines(&found.definitions), "store/store.go:5");
    assert_eq!(marked(&found.references), "");
    assert_eq!(marked(&found.test_refs), "store/store_test.go:5");

    let report = index
        .analyze_impact(&ImpactOptions {
            file_path: "cache/cache.go".to_string(),
            symbol: "Cache.Save".to_string(),
            ..ImpactOptions::default()
        })
        .unwrap();
    assert!(report.affected_tests.is_empty(), "{report:?}");

    // Without the qualifier every definition and use still counts.
    let found = with_tests(&index, "Save");
    assert_eq!(found.definitions.len(), 2);
    assert_eq!(marked(&found.references), "cache/cache.go:7");
    assert_eq!(marked(&found.test_refs), "store/store_test.go:5");
}

#[test]
fn receivers_are_told_apart_only_when_the_text_is_certain() {
    let (_root, index) = project(&[
        (
            "types.ts",
            "export class Cache {\n  save() {}\n  flush() { this.save() }\n}\nexport class Mem {\n  save() {}\n  flush() { this.save() }\n}\nexport interface Saver {\n  save(): void\n}\n",
        ),
        (
            "use.ts",
            "import { Cache, Mem, Saver } from './types'\n\
             export function a() { const c = new Cache(); c.save() }\n\
             export function b() { const m = new Mem(); m.save() }\n\
             export function c(x: Saver) { x.save() }\n\
             export function d(x) { x.save() }\n\
             export function e() { new Mem().save() }\n\
             export function f(x: Mem) { x.save() }\n\
             export function g() { Cache.save() }\n\
             export function h() { Mem.save() }\n\
             export function i(all) { const x = new Mem(); all.forEach(x => x.save()) }\n\
             export function j() { new Mem().save(); new Cache().save() }\n\
             export function k(y) { let x = new Mem(); x = y; x.save() }\n",
        ),
        (
            "go/a.go",
            "package a\n\ntype Cache struct{}\n\nfunc (c *Cache) Put() {}\n\ntype Mem struct{}\n\nfunc (m *Mem) Put() {}\n\nfunc typed(m *Mem) {\n\tm.Put()\n}\n\nfunc built() {\n\tm := &Mem{}\n\tm.Put()\n\tc := Cache{}\n\tc.Put()\n}\n\nfunc unknown() {\n\tm := open()\n\tm.Put()\n\tPut()\n}\n",
        ),
        (
            "p.py",
            "class Cache:\n    def load(self):\n        pass\n\n    def again(self):\n        self.load()\n\nclass Mem:\n    def load(self):\n        pass\n\n    def again(self):\n        self.load()\n\ndef run(c: Cache, other):\n    c.load()\n    other.load()\n    Mem().load()\n    m = Mem()\n    m.load()\n",
        ),
    ]);
    let found = with_tests(&index, "Cache.save");
    assert_eq!(lines(&found.definitions), "types.ts:2");
    assert_eq!(
        marked(&found.references),
        // The interface's `save(): void` is a declaration, and `this.save` in
        // Mem is Mem's own. A `Cache` has the shape of `Saver` and of `Mem`,
        // so values declared as either are kept, but doubtful, and listed last.
        "types.ts:3 use.ts:2 use.ts:8 use.ts:11 use.ts:4? use.ts:5? use.ts:7? use.ts:10? use.ts:12?"
    );

    let found = with_tests(&index, "Cache.Put");
    // Go never calls a method by its name alone, so the bare `Put()` is not one.
    assert_eq!(marked(&found.references), "go/a.go:19 go/a.go:24?");

    let found = with_tests(&index, "Cache.load");
    // `self.load` in Mem is Mem's own; so is `Mem().load()` and `m.load()`.
    assert_eq!(marked(&found.references), "p.py:6 p.py:16 p.py:17?");
}

#[test]
fn module_qualified_functions_keep_their_definition() {
    let (_root, index) = sample();
    let found = with_tests(&index, "lib.Add");
    assert_eq!(lines(&found.definitions), "lib/util.go:4");
    assert_eq!(marked(&found.references), "main.go:5");

    let (_root, index) = project(&[
        (
            "a.py",
            "def load():\n    pass\n\nclass Mem:\n    def load(self):\n        pass\n",
        ),
        ("b.py", "import a\nfrom a import load\na.load()\nload()\n"),
    ]);
    let found = with_tests(&index, "a.load");
    assert_eq!(lines(&found.definitions), "a.py:1");
    // All come from `a`, by import.
    assert_eq!(marked(&found.references), "b.py:2 b.py:3 b.py:4");
}

/// Odd receivers must not panic, whatever the bytes around them.
#[test]
fn no_receiver_panics() {
    let pieces = [
        "é", "日", ").", "}.", "(", ")", "{", "}", "[", "]", ".", "::", "->", "?.", "=", ":=", ":",
        "new ", "&", "*", "$", " ", "x", "T", "save", "def ", "for ", "|", "=>",
    ];
    let mut source = String::from("class T {\n  save() {}\n}\n");
    for a in pieces {
        for b in pieces {
            for c in pieces {
                source.push_str(&format!("{a}{b}{c}.save() x{c}{a} {b}x.save\n"));
            }
        }
    }
    let go = format!("package p\ntype T struct{{}}\nfunc (t T) save() {{}}\n{source}");
    let (_root, index) = project(&[("a.ts", &source), ("b.go", &go), ("c.py", &source)]);
    assert!(with_tests(&index, "T.save").total_hits > 0);
}

#[test]
fn impact_of_a_missing_symbol_is_unknown_and_suggests_names() {
    let (_root, index) = project(&[
        (
            "a.py",
            "def charge():\n    pass\n\nclass Cache:\n    def save(self):\n        pass\n",
        ),
        ("b.py", "from a import charge\ncharge()\nrequests.get()\n"),
    ]);
    let impact = |symbol: &str| {
        let options = ImpactOptions {
            file_path: "a.py".to_string(),
            symbol: symbol.to_string(),
            ..ImpactOptions::default()
        };
        index.analyze_impact(&options).unwrap()
    };
    for (symbol, want) in [
        ("chrage", "charge (a.py:1)"),
        ("Charge", "charge (a.py:1)"),
        ("Cache.sav", "Cache.save (a.py:5)"),
        ("charge_card_now", ""),
        ("zzzzzz", ""),
    ] {
        let report = impact(symbol);
        assert!(report.symbol_missing, "{symbol}");
        assert_eq!(report.risk_level, "unknown", "{symbol}");
        assert_eq!(report.similar_symbols.join(", "), want, "{symbol}");
    }
    let found = impact("charge");
    assert!(!found.symbol_missing && found.similar_symbols.is_empty());
    assert_eq!(found.risk_level, "low");
    // Used but defined elsewhere, as library functions are.
    let external = impact("requests.get");
    assert!(!external.symbol_missing);
    assert_eq!(external.symbol_references.unwrap().definitions, []);
}

/// `file:line` of the usages, with the alias each one goes by.
fn aliased(hits: &[ReferenceHit]) -> String {
    let places: Vec<String> = hits
        .iter()
        .map(|h| match h.alias.as_str() {
            "" => format!("{}:{}", h.file_path, h.line),
            alias => format!("{}:{}={alias}", h.file_path, h.line),
        })
        .collect();
    places.join(" ")
}

#[test]
fn typescript_aliases_are_followed() {
    let (_root, index) = project(&[
        ("svc.ts", "export class UserService {}\n"),
        (
            "index.ts",
            "export { UserService as Users } from './svc';\n",
        ),
        ("barrel.ts", "export * from './index';\n"),
        ("app.ts", "import { Users } from './index';\nnew Users();\n"),
        (
            "far.ts",
            "import { Users as People } from './barrel';\nnew People();\n",
        ),
        (
            "ns.ts",
            "import * as all from './index';\nnew all.Users();\nconst Users_ = 1;\n",
        ),
        (
            "local.ts",
            "import { UserService as Svc } from './svc';\nexport const make = () => new Svc();\n",
        ),
        // Unrelated: it imports nothing that leads to the definition.
        ("other.ts", "const Users = [];\nUsers.push(1);\n"),
        (
            "app.test.ts",
            "import { Users } from './index';\nit('x', () => new Users());\n",
        ),
    ]);
    let found = with_tests(&index, "UserService");
    assert_eq!(
        aliased(&found.references),
        "app.ts:1=Users app.ts:2=Users far.ts:1=People far.ts:2=People index.ts:1 local.ts:1 \
         local.ts:2=Svc ns.ts:2=Users"
    );
    assert_eq!(found.references[1].kind, "call");
    assert_eq!(
        aliased(&found.test_refs),
        "app.test.ts:1=Users app.test.ts:2=Users"
    );
}

#[test]
fn python_and_commonjs_aliases_are_followed() {
    let (_root, index) = project(&[
        ("m.py", "def charge():\n    pass\n"),
        (
            "a.py",
            "from m import charge as charge_order\ncharge_order()\n",
        ),
        (
            "b.py",
            "from m import (\n    charge as pay,\n)\n\ndef run():\n    pay()\n",
        ),
        ("c.py", "from a import charge_order\ncharge_order()\n"),
        ("d.py", "def pay():\n    pass\npay()\n"),
        (
            "u.js",
            "exports.total = function () {};\nfunction total() {}\n",
        ),
        ("v.js", "const { total: sum } = require('./u');\nsum();\n"),
    ]);
    let found = with_tests(&index, "charge");
    assert_eq!(
        aliased(&found.references),
        "a.py:1 a.py:2=charge_order b.py:2 b.py:6=pay c.py:1=charge_order c.py:2=charge_order"
    );
    let found = with_tests(&index, "total");
    assert_eq!(aliased(&found.references), "v.js:1 v.js:2=sum");
}

#[test]
fn vue_and_svelte_components_are_indexed() {
    let (_root, index) = project(&[
        ("fmt.ts", "export function fmt() {}\n"),
        (
            "App.vue",
            "<template>\n  <p>fmt</p>\n</template>\n<script setup lang=\"ts\">\nimport { fmt } from \"./fmt\";\nfmt()\n</script>\n",
        ),
        (
            "Page.svelte",
            "<script>\n  import App from './App.vue';\n  import { fmt as show } from './fmt';\n  show();\n</script>\n",
        ),
    ]);
    let report = index
        .analyze_impact(&ImpactOptions {
            file_path: "fmt.ts".to_string(),
            ..ImpactOptions::default()
        })
        .unwrap();
    assert_eq!(report.direct_dependents, ["App.vue", "Page.svelte"]);
    assert_eq!(report.transitive_dependents, []);
    let found = references(&index, "fmt");
    assert_eq!(
        aliased(&found.references),
        "App.vue:5 App.vue:6 Page.svelte:3 Page.svelte:4=show"
    );
    let app = index.get_file_info("App.vue").unwrap();
    assert_eq!(app.language, "ts");
    let used = index.get_related("App.vue", 1, "dependents");
    assert_eq!(used[0].file_path, "Page.svelte");

    // A change to a component updates it in place.
    fs::write(index.root().join("App.vue"), "<script>\n</script>\n").unwrap();
    index.update_files(&["App.vue"]).unwrap();
    assert_eq!(
        lines(&references(&index, "fmt").references),
        "Page.svelte:3 Page.svelte:4"
    );
}

#[test]
fn other_definitions_are_left_out_in_every_language() {
    for (file, source) in [
        (
            "a.py",
            "class A:\n    def save(self):\n        pass\nclass B:\n    def save(self):\n        pass\n",
        ),
        (
            "a.ts",
            "class A {\n  save() {}\n}\nclass B {\n  save() {}\n}\n",
        ),
        (
            "a.rs",
            "struct A;\nimpl A {\n    fn save(&self) {}\n}\nstruct B;\nimpl B {\n    fn save(&self) {}\n}\n",
        ),
        (
            "A.java",
            "class A {\n  void save() {}\n}\nclass B {\n  public void save() {}\n}\n",
        ),
        (
            "a.cs",
            "class A {\n  void save() {}\n}\nclass B {\n  public void save() {}\n}\n",
        ),
        (
            "a.cpp",
            "struct A {\n  void save() {}\n};\nstruct B {\n  void save() {}\n};\n",
        ),
        (
            "a.rb",
            "class A\n  def save\n  end\nend\nclass B\n  def save\n  end\nend\n",
        ),
        (
            "a.php",
            "<?php\nclass A {\n  function save() {}\n}\nclass B {\n  function save() {}\n}\n",
        ),
        (
            "a.kt",
            "class A {\n  fun save() {}\n}\nclass B {\n  fun save() {}\n}\n",
        ),
        (
            "a.swift",
            "class A {\n  func save() {}\n}\nclass B {\n  func save() {}\n}\n",
        ),
    ] {
        let (_root, index) = project(&[(file, source)]);
        let found = with_tests(&index, "A.save");
        assert_eq!(found.definitions.len(), 1, "{file}: {found:?}");
        assert_eq!(found.references, [], "{file}");
    }
}

#[test]
fn the_best_occurrence_on_a_line_counts() {
    let (_root, index) = project(&[(
        "a.ts",
        "class Cache {\n  save() {}\n}\nclass Mem {\n  save() {}\n}\nfunction f() { new Mem().save(); new Cache().save() }\nexport interface Store {\n  save?(): void\n}\n",
    )]);
    let found = with_tests(&index, "Cache.save");
    assert_eq!(marked(&found.references), "a.ts:7");
    assert_eq!(found.references[0].column, 46);
}

#[test]
fn hits_past_the_limit_are_counted_and_the_listed_ones_do_not_change() {
    // More definers than are read at once, a file with many calls, and a
    // renaming import among them.
    let module = "export function load() {}\n";
    let mut files: Vec<(String, String)> = (0..300)
        .map(|i| (format!("m{i:03}.js"), module.to_string()))
        .collect();
    let calls = "load();\n".repeat(200);
    files.push((
        "a.js".into(),
        format!(
            "import {{ load as fetch }} from './m000'; import {{ load }} from './m002';\n\
             fetch();\n{calls}"
        ),
    ));
    files.push((
        "z.js".into(),
        format!("import {{ load }} from './m001';\n{calls}"),
    ));
    files.push((
        "z.test.js".into(),
        format!("import {{ load }} from './m003';\n{calls}"),
    ));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, c)| (&**p, &**c)).collect();
    let (_root, index) = project(&files);
    let search = |limit| {
        index.find_references(&ReferenceOptions {
            symbol: "load".to_string(),
            include_tests: true,
            limit,
            ..ReferenceOptions::default()
        })
    };

    let (few, many) = (search(3), search(300));
    assert_eq!(few.definitions.len(), MIN_DEFINITION_LIMIT);
    assert_eq!(many.definitions.len(), 300);
    assert_eq!(
        few.definitions[..],
        many.definitions[..MIN_DEFINITION_LIMIT]
    );
    assert_eq!((few.definitions_total, many.definitions_total), (300, 300));
    assert_eq!(few.references[..], many.references[..3]);
    assert_eq!(few.test_refs[..], many.test_refs[..11]);
    // 300 definitions, 200 calls in each of three files, and the three import
    // lines and one call that name the alias or the symbol.
    assert_eq!((few.total_hits, many.total_hits), (904, 904));
    assert_eq!((few.total_files, many.total_files), (303, 303));
    assert!(few.truncated && many.truncated);
    // A limit over the default bounds the uses in tests as it does the others.
    assert_eq!(search(0).test_refs.len(), 40);
    assert_eq!(many.test_refs.len(), 201);
}

/// The usages of `symbol` defined in `file`, tests included.
fn used_from(index: &Indexer, symbol: &str, file: &str) -> String {
    let found = index.find_references(&ReferenceOptions {
        symbol: symbol.to_string(),
        file_path: file.to_string(),
        include_tests: true,
        ..ReferenceOptions::default()
    });
    let mut hits: Vec<ReferenceHit> = found.references;
    hits.extend(found.test_refs);
    hits.sort_by(|a, b| (&a.file_path, a.line).cmp(&(&b.file_path, b.line)));
    marked(&hits)
}

#[test]
fn a_module_name_reaches_only_what_imports_it() {
    let (_root, index) = project(&[
        ("a/app.js", "var app = {};\nmodule.exports = app;\n"),
        (
            "b/app.js",
            "var app = {};\nmodule.exports = app;\napp.go();\n",
        ),
        (
            "test/a.test.js",
            "const app = require('../a/app');\napp.listen();\nrun({ app: 1 });\nrun(this.app);\n",
        ),
        (
            "test/b.test.js",
            "const app = require('../b/app');\napp.listen();\n",
        ),
        (
            "test/local.test.js",
            "it(() => {\n  const app = make();\n  app.go();\n});\n",
        ),
    ]);
    // Line 1 of the test declares its own `app`, which is never a usage.
    assert_eq!(
        used_from(&index, "app", "a/app.js"),
        "a/app.js:2 test/a.test.js:2"
    );
    let found = index.find_references(&ReferenceOptions {
        symbol: "app".to_string(),
        file_path: "a/app.js".to_string(),
        include_tests: true,
        ..ReferenceOptions::default()
    });
    assert!(found.ruled_out >= 4, "{}", found.ruled_out);
}

#[test]
fn imports_and_namespaces_carry_a_name_to_other_files() {
    let (_root, index) = project(&[
        (
            "lib/text.ts",
            "export function pad(s: string) { return s }\n",
        ),
        ("lib/index.ts", "export * from './text'\n"),
        (
            "use.ts",
            "import * as lib from './lib'\nimport { pad } from './lib'\nimport {\n  other,\n} from './other'\n\
             pad('a'); lib.pad('b')\nconst text = lib\ntext.pad('c')\nconst { pad: fill } = lib\n\
             result.pad = 1\nconst o = { pad: 2 }\n",
        ),
        ("other.ts", "export const other = 1\nfunction f(pad: number) {}\n"),
    ]);
    assert_eq!(
        used_from(&index, "pad", "lib/text.ts"),
        "use.ts:2 use.ts:6 use.ts:8 use.ts:9"
    );
}

#[test]
fn python_names_cross_files_by_import_only() {
    let (_root, index) = project(&[
        ("app/__init__.py", ""),
        (
            "app/util.py",
            "def slug(text):\n    return text\n\nprint(slug('own'))\n",
        ),
        (
            "app/views.py",
            "from app.util import slug\nslug('a')\nrender(slug=1)\nself.slug\n",
        ),
        (
            "app/other.py",
            "from app import util\nutil.slug('b')\nitem.slug\n",
        ),
        (
            "app/models.py",
            "class Post:\n    def save(self):\n        slug = self.slug\n        return slug\n",
        ),
        ("app/conftest.py", "def client():\n    pass\n"),
        (
            "app/test_views.py",
            "def test_get(client):\n    client.get()\n",
        ),
    ]);
    assert_eq!(
        used_from(&index, "slug", "app/util.py"),
        "app/other.py:2 app/util.py:4 app/views.py:1 app/views.py:2"
    );
    // Fixtures are passed by name, without an import.
    assert_eq!(
        used_from(&index, "client", "app/conftest.py"),
        "app/test_views.py:1 app/test_views.py:2"
    );
}

#[test]
fn go_package_names_are_bare_inside_and_qualified_outside() {
    let (_root, index) = project(&[
        ("go.mod", "module example.com/m\n"),
        (
            "codec/json/json.go",
            "package json\n\nfunc Marshal() {}\n\nfunc use() {\n\tMarshal()\n\tother.Marshal()\n}\n",
        ),
        (
            "api/api.go",
            "package api\n\nimport \"example.com/m/codec/json\"\n\nfunc f() {\n\tjson.Marshal()\n\tc.json.Marshal()\n}\n",
        ),
        (
            "std/std.go",
            "package std\n\nimport \"encoding/json\"\n\nfunc f() {\n\tjson.Marshal(1)\n}\n",
        ),
        (
            "alias/alias.go",
            "package alias\n\nimport codec \"example.com/m/codec/json\"\n\nfunc f() {\n\tcodec.Marshal()\n}\n",
        ),
    ]);
    assert_eq!(
        used_from(&index, "Marshal", "codec/json/json.go"),
        "alias/alias.go:6 api/api.go:6 codec/json/json.go:6"
    );
}

#[test]
fn rust_paths_macros_and_fields_are_told_apart() {
    let (_root, index) = project(&[
        ("src/lib.rs", "mod doc;\nmod text;\nmod run;\n"),
        ("src/text.rs", "pub fn write() {}\n"),
        (
            "src/run.rs",
            "use crate::text::write;\nfn f(x: W) {\n    write();\n    write!(out, \"a\");\n    x.write();\n    Buffer::write();\n    crate::text::write();\n}\n",
        ),
        (
            "src/doc.rs",
            "macro_rules! render {\n    () => {};\n}\nfn g() {\n    render!();\n}\n",
        ),
        ("src/other.rs", "fn h() {\n    render!();\n}\n"),
    ]);
    assert_eq!(
        used_from(&index, "write", "src/text.rs"),
        "src/run.rs:1 src/run.rs:3 src/run.rs:7"
    );
    assert_eq!(used_from(&index, "render", "src/doc.rs"), "src/doc.rs:5");
}

#[test]
fn methods_are_not_named_bare_or_by_other_things() {
    let (_root, index) = project(&[
        (
            "cache.py",
            "import os\n\nclass Cache:\n    def join(self):\n        pass\n\n    alias = join\n\n\
             def run(c, join):\n    join()\n    os.path.join('a')\n    ''.join([])\n    c.join()\n",
        ),
        (
            "cache.ts",
            "export class Cache {\n  max() {}\n  default() {}\n}\nconst max = 1\nMath.max(max, 2)\nnew Cache().max()\n\
             export { default as th } from './th'\nclass Other {}\n",
        ),
        (
            "cache.rs",
            "pub struct Cache;\nimpl Cache {\n    pub fn len(&self) -> usize { 0 }\n}\nfn f(c: Cache, s: S) {\n    let len = s.len;\n    c.len();\n    String::len(\"\");\n    Cache::len(&c);\n}\n",
        ),
    ]);
    // The class body names its own method, and `''` is a `str`.
    assert_eq!(
        used_from(&index, "Cache.join", "cache.py"),
        "cache.py:7 cache.py:13?"
    );
    assert_eq!(used_from(&index, "Cache.max", "cache.ts"), "cache.ts:7");
    assert_eq!(used_from(&index, "Cache.default", "cache.ts"), "");
    assert_eq!(
        used_from(&index, "Cache.len", "cache.rs"),
        "cache.rs:7 cache.rs:9"
    );
}

#[test]
fn java_types_say_what_a_receiver_cannot_be() {
    let (_root, index) = project(&[
        (
            "a/Base.java",
            "package a;\nabstract class Base {\n  abstract void write();\n  void both() {\n    write();\n  }\n}\n",
        ),
        (
            "a/Out.java",
            "package a;\nclass Out extends Base {\n  @Override\n  void write() {}\n}\n",
        ),
        (
            "a/Use.java",
            "package a;\nimport java.io.StringWriter;\nimport java.util.List;\nclass Use {\n  private StringWriter field;\n  private Out out;\n  void f(Base base, Object any) {\n    StringWriter local = new StringWriter();\n    local.write();\n    field.write();\n    this.field.write();\n    out.write();\n    this.out.write();\n    base.write();\n    any.write();\n    System.write();\n    List<String> list = null;\n    list.write();\n  }\n  void write() {}\n}\n",
        ),
    ]);
    assert_eq!(
        used_from(&index, "Out.write", "a/Out.java"),
        "a/Base.java:5? a/Use.java:12 a/Use.java:13 a/Use.java:14? a/Use.java:15?"
    );
}

#[test]
fn a_module_qualified_alias_is_not_hidden_by_a_member() {
    let (_root, index) = project(&[
        (
            "api.ts",
            "export function _size() {}\nexport { _size as size }\n",
        ),
        (
            "use.ts",
            "import * as checks from './api'\ninterface Sized {\n  size(): number\n}\nchecks.size()\n",
        ),
    ]);
    let found = with_tests(&index, "_size");
    assert!(
        aliased(&found.references).contains("use.ts:5=size"),
        "{}",
        aliased(&found.references)
    );
}

#[test]
fn an_object_given_methods_does_not_claim_variables_of_its_name() {
    let (_root, index) = project(&[
        ("app.js", "var app = {};\napp.start = function () {};\n"),
        (
            "server.js",
            "class Server {\n  start() {}\n}\nvar app = new Server();\napp.start();\n",
        ),
    ]);
    let found = with_tests(&index, "Server.start");
    // `app` here holds a `Server`, whatever `app.js` calls `app`.
    assert_eq!(marked(&found.references), "server.js:5");
}

#[test]
fn exports_that_a_framework_imports_by_itself_are_matched_everywhere() {
    let (_root, index) = project(&[
        ("nuxt.config.ts", "export default {}\n"),
        ("composables/useCart.ts", "export function useCart() {}\n"),
        ("pages/cart.ts", "const cart = useCart()\n"),
        (
            "pages/other.ts",
            "import { useCart } from '../composables/useCart'\nuseCart()\n",
        ),
    ]);
    // The framework's auto-import is assumed, not proven.
    assert_eq!(
        used_from(&index, "useCart", "composables/useCart.ts"),
        "pages/cart.ts:1? pages/other.ts:1 pages/other.ts:2"
    );
}

#[test]
fn methods_destructured_over_lines_are_uses() {
    let (_root, index) = project(&[(
        "a.ts",
        "class Cache {\n  load() {}\n}\nconst {\n  load,\n} = new Cache()\n",
    )]);
    assert_eq!(used_from(&index, "Cache.load", "a.ts"), "a.ts:5?");
}

#[test]
fn functions_declared_inside_another_are_found_where_their_name_holds() {
    let (_root, index) = project(&[
        (
            "a.ts",
            "export function outer() {\n\
             \x20 const arrow = (x: number) => x;\n\
             \x20 function declared() { return arrow(1); }\n\
             \x20 const named = function () { return declared(); };\n\
             \x20 return [named(), later()];\n\
             \x20 function later() { return 2; }\n\
             }\n\
             export function other() { return arrow(2) + declared(); }\n",
        ),
        ("b.ts", "arrow(3);\n"),
        (
            "c.py",
            "def outer():\n\
             \x20   def rec(n):\n\
             \x20       return rec(n - 1) if n else 0\n\
             \x20   return rec(3)\n\
             \n\
             def shadow():\n\
             \x20   rec = 1\n\
             \x20   return rec\n\
             \n\
             def free():\n\
             \x20   return rec(1)\n",
        ),
        (
            "d.rs",
            "pub fn outer() -> u32 {\n    let a = inner();\n    fn inner() -> u32 { 1 }\n    a + inner()\n}\n\
             pub fn other() -> u32 { inner() }\n",
        ),
    ]);
    assert_eq!(used_from(&index, "arrow", "a.ts"), "a.ts:3");
    assert_eq!(used_from(&index, "declared", "a.ts"), "a.ts:4");
    assert_eq!(used_from(&index, "named", "a.ts"), "a.ts:5");
    assert_eq!(used_from(&index, "later", "a.ts"), "a.ts:5");
    assert_eq!(used_from(&index, "rec", "c.py"), "c.py:3 c.py:4");
    assert_eq!(used_from(&index, "inner", "d.rs"), "d.rs:2 d.rs:4");
}

#[test]
fn a_nested_and_a_module_function_of_one_name_keep_their_own_callers() {
    let (_root, index) = project(&[
        ("lib.py", "def parse(text):\n    return text\n"),
        (
            "use.py",
            "from lib import parse\n\
             \n\
             def outer():\n\
             \x20   def parse(t):\n\
             \x20       return t\n\
             \x20   return parse(1)\n\
             \n\
             def plain():\n\
             \x20   return parse(2)\n",
        ),
    ]);
    assert_eq!(used_from(&index, "parse", "lib.py"), "use.py:1 use.py:9");
    assert_eq!(used_from(&index, "parse", "use.py"), "use.py:6");
}

#[test]
fn a_parameter_named_like_its_function_leaves_the_function_to_the_module() {
    let (_root, index) = project(&[(
        "a.js",
        "export function wrap(wrap) { return wrap; }\nexport const two = () => wrap(2);\n",
    )]);
    assert_eq!(used_from(&index, "wrap", "a.js"), "a.js:2");
}

#[test]
fn calls_continued_on_another_line_are_uses() {
    let (_root, index) = project(&[
        ("go.mod", "module ex.com/q\n\ngo 1.22\n"),
        (
            "a.go",
            "package q\n\ntype H struct{}\n\nfunc New() H { return H{} }\n\nfunc (h H) Route(a string) H { return h }\n\nfunc use() {\n\th := New().\n\t\tRoute(\"a\"). // trailing\n\n\t\tRoute(\"b\")\n\t_ = h\n}\n",
        ),
        ("lib.ts", "export function strict(x: object) { return x; }\n"),
        (
            "use.ts",
            "import * as z from \"./lib\";\nexport const a = z\n  .strict({});\nexport const b = z.\n  strict({});\nexport const c = z\n  .make({\n    k: 1,\n  })\n  ?.strict({});\nconst d = [...\n  strict];\n",
        ),
        (
            "B.java",
            "class B {\n  B step() { return this; }\n  static void use() {\n    new B()\n        .step()\n        .step();\n    new B().\n        step();\n  }\n}\n",
        ),
    ]);
    assert_eq!(used_from(&index, "H.Route", "a.go"), "a.go:11 a.go:13");
    assert_eq!(used_from(&index, "strict", "lib.ts"), "use.ts:3 use.ts:5");
    assert_eq!(
        used_from(&index, "B.step", "B.java"),
        "B.java:5 B.java:6 B.java:8"
    );
}

#[test]
fn methods_of_anonymous_classes_are_declarations_and_call_each_other() {
    let (_root, index) = project(&[(
        "A.java",
        "class A {\n\
         \x20 interface Shape { int area(); }\n\
         \x20 static final Shape SQ = new Shape() {\n\
         \x20   int side() { return 2; }\n\
         \x20   public int area() { return side() * side(); }\n\
         \x20 };\n\
         \x20 int all(Shape s) { return s.area() + SQ.area(); }\n\
         }\n",
    )]);
    assert_eq!(used_from(&index, "Shape$L3.side", "A.java"), "A.java:5");
    // A value of the interface may be the anonymous one.
    assert_eq!(used_from(&index, "Shape$L3.area", "A.java"), "A.java:7?");
    assert_eq!(used_from(&index, "Shape.area", "A.java"), "A.java:7");
}

/// Usages as `file:line -> definition`, `?` marking those by name only.
fn attributed(found: &ReferenceResult) -> String {
    let places: Vec<String> = found
        .references
        .iter()
        .chain(&found.test_refs)
        .map(|h| {
            let mark = if h.by_name { "?" } else { "" };
            let target = if h.target.is_empty() {
                String::new()
            } else {
                format!(" -> {}", h.target)
            };
            format!("{}:{}{mark}{target}", h.file_path, h.line)
        })
        .collect();
    places.join(", ")
}

#[test]
fn a_shared_name_says_so_and_marks_whose_each_use_is() {
    let (_root, index) = project(&[
        (
            "a.ts",
            "export class Run {\n  go() {}\n}\nexport class Walk {\n  go() {}\n  stop() {}\n}\n",
        ),
        (
            "b.ts",
            "import { Run, Walk } from './a';\nnew Run().go();\nexport function f(w: Walk, x) {\n  w.go();\n  x.go();\n}\n",
        ),
    ]);
    let found = references(&index, "go");
    assert_eq!(
        attributed(&found),
        "b.ts:2 -> Run.go, b.ts:4 -> Walk.go, b.ts:5?"
    );
    assert!(
        found
            .notes
            .iter()
            .any(|n| n.starts_with("2 definitions share the name `go` (Run.go, Walk.go).")),
        "{:?}",
        found.notes
    );
    // One definition needs neither.
    let found = references(&index, "Run.go");
    // `w` holds a `Walk`, which is no `Run`: `Run` lacks `stop`.
    assert_eq!(attributed(&found), "b.ts:2, b.ts:5?");
    assert!(found.notes.is_empty(), "{:?}", found.notes);
}

#[test]
fn an_unindexed_files_function_does_not_claim_anothers_callers() {
    let (_root, index) = project(&[
        (
            "vendor/is.js",
            "export function isObject(v) { return v; }\n",
        ),
        (
            "lib/utils.js",
            "export function isObject(v) { return !!v; }\n",
        ),
        (
            "lib/a.js",
            "import { isObject } from './utils';\nisObject(1);\n",
        ),
        (
            "lib/b.js",
            "import { isObject } from '../vendor/is';\nisObject(2);\n",
        ),
    ]);
    let found = index.find_references(&ReferenceOptions {
        symbol: "isObject".to_string(),
        file_path: "vendor/is.js".to_string(),
        include_tests: true,
        ..ReferenceOptions::default()
    });
    assert_eq!(attributed(&found), "lib/b.js:1?, lib/b.js:2?");
    // A file that neither defines the name nor imports what does: nothing is
    // proven.
    let found = index.find_references(&ReferenceOptions {
        symbol: "isObject".to_string(),
        file_path: "lib/b.js".to_string(),
        ..ReferenceOptions::default()
    });
    assert!(
        found.references.iter().all(|h| h.by_name),
        "{}",
        attributed(&found)
    );
}

#[test]
fn a_java_call_is_of_the_method_where_a_field_has_its_name() {
    let (_root, index) = project(&[(
        "A.java",
        "class A {\n\
         \x20 static class Builder {\n\
         \x20   boolean nulls;\n\
         \x20   Builder nulls() { return this; }\n\
         \x20   Object create() { return null; }\n\
         \x20 }\n\
         \x20 static class Other {\n\
         \x20   Object create() { return null; }\n\
         \x20 }\n\
         \x20 void use() {\n\
         \x20   new Builder().nulls().create();\n\
         \x20 }\n\
         }\n",
    )]);
    assert_eq!(used_from(&index, "Other.create", "A.java"), "");
    assert_eq!(used_from(&index, "Builder.create", "A.java"), "A.java:11");
}

#[test]
fn standard_library_values_are_not_the_projects_types() {
    let (_root, index) = project(&[
        ("go.mod", "module ex.com/q\n\ngo 1.22\n"),
        (
            "a.go",
            "package q\n\ntype Ctx struct{}\n\nfunc (c *Ctx) Set() {}\nfunc (c *Ctx) Write(b []byte) {}\nfunc (c *Ctx) Close() {}\n",
        ),
        (
            "a_test.go",
            "package q\n\nimport (\n\t\"io\"\n\t\"net/http\"\n\t\"net/http/httptest\"\n\t\"sync\"\n\t\"testing\"\n)\n\n\
             func TestUse(t *testing.T) {\n\
             \treq := httptest.NewRequest(\"GET\", \"/\", nil)\n\
             \treq.Header.Set(\"a\", \"b\")\n\
             \tw := httptest.NewRecorder()\n\
             \tw.Body.Write(nil)\n\
             \tts := httptest.NewServer(nil)\n\
             \tdefer ts.Close()\n\
             \tvar once sync.Once\n\
             \tonce.Set()\n\
             }\n\n\
             func handle(w http.ResponseWriter, out io.Writer) {\n\
             \tw.Write(nil)\n\
             \tout.Write(nil)\n\
             }\n",
        ),
    ]);
    assert_eq!(used_from(&index, "Ctx.Set", "a.go"), "");
    assert_eq!(used_from(&index, "Ctx.Close", "a.go"), "");
    // `Ctx` lacks `Header` and `WriteHeader`, so it is no `ResponseWriter`,
    // but it may be the `io.Writer`.
    assert_eq!(used_from(&index, "Ctx.Write", "a.go"), "a_test.go:24?");
}

#[test]
fn a_jdk_value_is_a_project_type_only_where_the_project_says_so() {
    let (_root, index) = project(&[(
        "A.java",
        "import java.util.List;\n\
         class A {\n\
         \x20 static class Bag implements Iterable<String> {\n\
         \x20   public void add(String s) {}\n\
         \x20   public java.util.Iterator<String> iterator() { return null; }\n\
         \x20 }\n\
         \x20 void use(List<String> list, Iterable<String> any, Bag bag) {\n\
         \x20   list.add(\"a\");\n\
         \x20   any.add(\"b\");\n\
         \x20   bag.add(\"c\");\n\
         \x20 }\n\
         }\n",
    )]);
    assert_eq!(
        used_from(&index, "Bag.add", "A.java"),
        "A.java:9? A.java:10"
    );
}

#[test]
fn pythons_standard_library_is_not_the_packages_modules() {
    let (_root, index) = project(&[
        ("app/__init__.py", ""),
        (
            "app/json/__init__.py",
            "def dumps(value):\n    return value\n",
        ),
        (
            "app/json/provider.py",
            "import json\nimport socket\nfrom . import dumps\n\n\
             class Cache:\n\
             \x20   def close(self):\n\
             \x20       self.__dict__.close()\n\
             \x20       s = socket.socket()\n\
             \x20       s.close()\n\
             \x20       json.dumps(1)\n\
             \x20       dumps(2)\n",
        ),
    ]);
    assert_eq!(
        used_from(&index, "dumps", "app/json/__init__.py"),
        "app/json/provider.py:3 app/json/provider.py:11"
    );
    assert_eq!(used_from(&index, "Cache.close", "app/json/provider.py"), "");
}

#[test]
fn a_java_local_never_assigned_again_is_exactly_what_was_constructed() {
    let (_root, index) = project(&[(
        "A.java",
        "class A {\n\
         \x20 static class Writer {\n    void value(int v) {}\n  }\n\
         \x20 static class Tree extends Writer {\n    void value(int v) {}\n  }\n\
         \x20 void use(Writer given) {\n\
         \x20   Writer made = new Writer();\n\
         \x20   made.value(1);\n\
         \x20   given.value(2);\n\
         \x20   Writer later = new Writer();\n\
         \x20   later = given;\n\
         \x20   later.value(3);\n\
         \x20 }\n\
         }\n",
    )]);
    // Line 10 writes to a `Writer`, never a `Tree`.
    assert_eq!(
        used_from(&index, "Tree.value", "A.java"),
        "A.java:11? A.java:14?"
    );
    assert_eq!(
        used_from(&index, "Writer.value", "A.java"),
        "A.java:10 A.java:11 A.java:14"
    );
}

#[test]
fn a_workspace_package_imported_by_name_carries_its_types() {
    let (_root, index) = project(&[
        (
            "package.json",
            "{\"private\": true, \"workspaces\": [\"packages/*\"]}",
        ),
        (
            "packages/server/package.json",
            "{\"name\": \"@acme/server\"}",
        ),
        (
            "packages/server/src/index.ts",
            "export class Builder {\n  create() {}\n}\nexport const init = new Builder();\n",
        ),
        ("packages/app/package.json", "{\"name\": \"@acme/app\"}"),
        (
            "packages/app/src/main.ts",
            "import { init } from '@acme/server';\ninit.create();\n",
        ),
    ]);
    assert_eq!(
        used_from(&index, "Builder.create", "packages/server/src/index.ts"),
        "packages/app/src/main.ts:2"
    );
}

#[test]
fn a_method_written_in_an_object_is_no_call() {
    let (_root, index) = project(&[(
        "a.ts",
        "class Rule {\n  create() {}\n}\nexport const rule = {\n  create(context) {\n    return context;\n  },\n};\nnew Rule().create();\n",
    )]);
    let found = references(&index, "Rule.create");
    let kinds: Vec<(usize, &str)> = found.references.iter().map(|h| (h.line, h.kind)).collect();
    assert_eq!(kinds, [(9, "call"), (5, "reference")]);
}

#[test]
fn a_keyword_given_as_an_alias_stays_a_keyword() {
    let (_root, index) = project(&[
        (
            "z.ts",
            "export function _function() {}\nexport { _function as function };\n",
        ),
        (
            "use.ts",
            "import * as z from './z';\nexport function other() {}\nz.function();\n",
        ),
    ]);
    assert_eq!(used_from(&index, "_function", "z.ts"), "use.ts:3 z.ts:2");
}

#[test]
fn a_name_imported_from_a_package_is_no_method() {
    let (_root, index) = project(&[
        ("vitest.config.ts", "export default {}\n"),
        ("a.ts", "export class Type {\n  describe() {}\n}\n"),
        (
            "a.test.ts",
            "import { describe } from 'vitest';\nimport { Type } from './a';\ndescribe('x', () => {});\nnew Type().describe();\n",
        ),
    ]);
    assert_eq!(used_from(&index, "Type.describe", "a.ts"), "a.test.ts:4");
}

#[test]
fn one_applications_auto_imports_leave_the_others_to_their_imports() {
    let (_root, index) = project(&[
        ("examples/nuxt/nuxt.config.ts", "export default {}\n"),
        ("examples/nuxt/page.ts", "const a = check()\n"),
        ("lib/check.ts", "export function check() {}\n"),
        ("lib/use.ts", "import { check } from './check'\ncheck()\n"),
        ("lib/other.ts", "const b = check()\n"),
    ]);
    assert_eq!(
        used_from(&index, "check", "lib/check.ts"),
        "examples/nuxt/page.ts:1? lib/use.ts:1 lib/use.ts:2"
    );
}

#[test]
fn a_class_exported_by_module_exports_types_its_instances() {
    let (_root, index) = project(&[
        (
            "lib/base.js",
            "class Base {\n  run() {}\n}\nmodule.exports = Base\n",
        ),
        (
            "lib/other.js",
            "class Other {\n  run() {}\n}\nmodule.exports = Other\n",
        ),
        (
            "lib/use.js",
            "const Base = require('./base.js')\nconst Other = require('./other.js')\n\nfunction f() {\n  new Base().run()\n  new Other().run()\n  process.stdout.run()\n}\n",
        ),
    ]);
    let found = references(&index, "Base.run");
    assert_eq!(lines(&found.references), "lib/use.js:5");
    assert!(found.references.iter().all(|h| !h.by_name));
}

#[test]
fn a_literal_list_is_not_a_project_class_with_another_base() {
    let (_root, index) = project(&[
        (
            "pkg/compat.py",
            "class ListCompat(dict[str, str]):\n    def append(self, item):\n        pass\n\n\nclass Items(list):\n    def extend(self, item):\n        pass\n",
        ),
        (
            "pkg/use.py",
            "def run(anything, items: list):\n    commands = []\n    commands.append(1)\n    anything.append(2)\n    items.extend([])\n",
        ),
    ]);
    let found = references(&index, "ListCompat.append");
    assert_eq!(lines(&found.references), "pkg/use.py:4");
    // A value declared as a list may be of a class that extends it.
    let found = references(&index, "Items.extend");
    assert_eq!(lines(&found.references), "pkg/use.py:5");
}

#[test]
fn rust_binary_and_integration_test_resolve_own_library_crate() {
    let (_root, index) = project(&[
        ("Cargo.toml", "[package]\nname = \"my-tool\"\nversion = \"0.1.0\"\n"),
        ("src/lib.rs", "pub mod api;\n"),
        ("src/api.rs", "pub fn lookup_param(name: &str) -> bool { !name.is_empty() }\n"),
        (
            "src/cli.rs",
            "use my_tool::api;\npub fn run() -> bool { api::lookup_param(\"x\") }\n",
        ),
        (
            "src/main.rs",
            "mod cli;\nfn main() { let _ = cli::run(); }\n",
        ),
        (
            "tests/integration.rs",
            "use my_tool::api::lookup_param;\n#[test]\nfn calls_lib() { assert!(lookup_param(\"ok\")); }\n",
        ),
    ]);
    let found = index.find_references(&ReferenceOptions {
        symbol: "lookup_param".to_string(),
        include_tests: true,
        ..ReferenceOptions::default()
    });
    assert_eq!(lines(&found.references), "src/cli.rs:2");
    assert_eq!(
        lines(&found.test_refs),
        "tests/integration.rs:1 tests/integration.rs:3"
    );
    assert!(found.references.iter().all(|h| !h.by_name));
    assert!(found.test_refs.iter().all(|h| !h.by_name));
}
