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
    assert_eq!(report.risk_level, "medium");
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
        // The interface's `save(): void` is a declaration; `this.save` in Mem,
        // a subclass of which could override it, is kept but doubtful.
        "types.ts:3 types.ts:7? use.ts:2 use.ts:4? use.ts:5? use.ts:7? use.ts:8 use.ts:10? use.ts:11 use.ts:12?"
    );

    let found = with_tests(&index, "Cache.Put");
    assert_eq!(
        marked(&found.references),
        "go/a.go:19 go/a.go:24? go/a.go:25?"
    );

    let found = with_tests(&index, "Cache.load");
    assert_eq!(
        marked(&found.references),
        "p.py:6 p.py:13? p.py:16 p.py:17?"
    );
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
    assert_eq!(marked(&found.references), "b.py:2? b.py:3 b.py:4?");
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
    assert_eq!(found.risk_level, "medium");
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
        format!("import {{ load as fetch }} from './m000';\nfetch();\n{calls}"),
    ));
    files.push((
        "z.js".into(),
        format!("import {{ load }} from './m001';\n{calls}"),
    ));
    files.push(("z.test.js".into(), calls.clone()));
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
    // 300 definitions, 200 calls in each of three files, and the two imports
    // and one call that name the alias or the symbol.
    assert_eq!((few.total_hits, many.total_hits), (903, 903));
    assert_eq!((few.total_files, many.total_files), (303, 303));
    assert!(few.truncated && many.truncated);
}
