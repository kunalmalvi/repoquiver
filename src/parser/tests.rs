//! Parser tests, ported from the previous release and extended to the other
//! languages.

use std::time::{Duration, Instant};

use super::*;
use crate::model::Symbol;

fn parse(path: &str, source: &str) -> ParseResult {
    parse_source(path, source.as_bytes()).expect("supported language")
}

/// A result that must be free of syntax errors.
fn clean(path: &str, source: &str) -> ParseResult {
    let result = parse(path, source);
    assert!(
        result.parse_error.is_empty(),
        "{path}: unexpected parse error"
    );
    result
}

/// Symbols as `kind:Parent.name` in source order.
fn describe(result: &ParseResult) -> String {
    let list: Vec<String> = result
        .symbols
        .iter()
        .map(|s| format!("{}:{}", s.kind, s.qualified_name()))
        .collect();
    list.join(" ")
}

/// Symbols as `Parent.name:start-end`.
fn outline(path: &str, source: &str) -> String {
    let list: Vec<String> = parse(path, source)
        .symbols
        .iter()
        .map(|s| {
            format!(
                "{}:{}-{}",
                s.qualified_name(),
                s.location.line,
                s.location.end_line
            )
        })
        .collect();
    list.join(" ")
}

fn symbol_named<'a>(result: &'a ParseResult, qualified: &str) -> &'a Symbol {
    result
        .symbols
        .iter()
        .find(|s| s.qualified_name() == qualified)
        .unwrap_or_else(|| panic!("no {qualified} in {}", describe(result)))
}

fn sorted(values: &[String]) -> Vec<&str> {
    let mut out: Vec<&str> = values.iter().map(String::as_str).collect();
    out.sort_unstable();
    out
}

fn exported(result: &ParseResult) -> Vec<String> {
    result
        .symbols
        .iter()
        .filter(|s| s.exported)
        .map(Symbol::qualified_name)
        .collect()
}

/// The source with comments and literals blanked.
fn code(source: &str, result: &ParseResult) -> String {
    assert!(result.lexed);
    let normalized = source.replace("\r\n", "\n");
    let blanked = blank_spans(&normalized, &result.non_code);
    assert_eq!(blanked.len(), normalized.len(), "positions moved");
    assert_eq!(
        blanked.matches('\n').count(),
        normalized.matches('\n').count()
    );
    blanked
}

/// Every comment and literal says `hidden`; only code says `used`.
fn assert_masks(path: &str, source: &str, used: usize) {
    let result = parse(path, source);
    let code = code(source, &result);
    assert!(!code.contains("hidden"), "{path}: {code}");
    assert_eq!(code.matches("used").count(), used, "{path}: {code}");
}

const PATHS: &[&str] = &[
    "a.go",
    "a.js",
    "a.jsx",
    "a.ts",
    "a.tsx",
    "a.py",
    "a.rs",
    "a.java",
    "a.c",
    "a.h",
    "a.cpp",
    "a.cs",
    "a.rb",
    "a.php",
    "a.kt",
    "a.swift",
    "a.proto",
    "a.graphql",
    "a.sql",
];

#[test]
fn every_grammar_loads() {
    for path in PATHS {
        let result = parse(path, "\n");
        assert!(result.lexed && !result.degraded, "{path}");
    }
}

#[test]
fn detects_languages() {
    for (path, want) in [
        ("test.go", "go"),
        ("test.js", "js"),
        ("test.ts", "ts"),
        ("test.tsx", "ts"),
        ("test.py", "py"),
        ("test.rs", "rs"),
        ("App.java", "java"),
        ("engine.cpp", "cpp"),
        ("header.h", "c"),
        ("Program.cs", "cs"),
        ("worker.rb", "rb"),
        ("index.php", "php"),
        ("Main.kt", "kt"),
        ("View.swift", "swift"),
        ("api.proto", "proto"),
        ("schema.gql", "graphql"),
        ("init.SQL", "sql"),
        ("test.unknown", ""),
        ("Makefile", ""),
    ] {
        assert_eq!(detect_language(path), want, "{path}");
    }
    assert!(parse_source("a.txt", b"x").is_none());
    for (path, want) in [
        ("a.py", "python"),
        ("a.rs", "rust"),
        ("a.mts", "ts"),
        ("a.cjs", "js"),
    ] {
        assert_eq!(parse(path, "").language, want);
    }
}

#[test]
fn test_paths() {
    for path in [
        "a_test.go",
        "pkg/test_api.py",
        "conftest.py",
        "tests/helpers.py",
        "test/util.js",
        "src/test/java/a/Fixtures.java",
        "a/SvcTest.java",
        "a/SvcTests.cs",
        "a/TestSvc.java",
        "web/__tests__/x.ts",
        "x.test.ts",
        "x.spec.js",
        "spec/a_spec.rb",
        "Tests/AppTests.swift",
        "src/git/tests.rs",
        "shop/tests.py",
    ] {
        assert!(is_test_path(path), "{path} should be a test");
    }
    for path in [
        "src/main/java/a/Latest.java",
        "Contest.java",
        "Testimonial.java",
        "latest_prices.py",
        "internal/contest/a.go",
        "testdata.go",
        "attest.py",
        "src/protest/x.ts",
        "src/contests.rs",
        "src/testsupport.rs",
    ] {
        assert!(!is_test_path(path), "{path} should not be a test");
    }
}

#[test]
fn go_declarations() {
    let source = r#"package store

import (
	"fmt"
	alias "os"
	. `strings`
)

// Store persists values.
//
// More detail.
type Store[K comparable] struct{ Name string }

type (
	// An alias.
	Id = int
	Reader interface{ Read() }
)

// Limits.
const (
	Max, min = 1, 2 // trailing
	Next
)

var Default, hidden = "a", 'b'

// Save writes one item.
//
//go:noinline
func (s *Store[K]) Save(id string) error {
	return nil
}

func helper(x int) (int, error)

/* Run does it
 * all.
 */
func Run() {}
"#;
    let result = clean("store.go", source);
    assert_eq!(result.language, "go");
    assert_eq!(result.imports, ["fmt", "os", "strings"]);
    assert_eq!(
        result.exports,
        ["Store", "Id", "Reader", "Max", "Next", "Default", "Run"]
    );
    assert_eq!(
        describe(&result),
        "struct:Store type:Id interface:Reader method:Reader.Read constant:Max constant:min \
         constant:Next variable:Default variable:hidden method:Store.Save function:helper \
         function:Run"
    );
    assert!(!symbol_named(&result, "hidden").exported);
    let store = symbol_named(&result, "Store");
    assert_eq!(store.signature, "type Store struct");
    assert_eq!(store.doc, "Store persists values.");
    assert_eq!(symbol_named(&result, "Id").signature, "type Id = int");
    assert_eq!(symbol_named(&result, "Id").doc, "An alias.");
    let max = symbol_named(&result, "Max");
    assert_eq!(
        (max.signature.as_str(), max.doc.as_str()),
        ("const Max, min = 1, 2", "Limits.")
    );
    assert_eq!(symbol_named(&result, "Next").doc, "Limits.");
    let save = symbol_named(&result, "Store.Save");
    assert_eq!(save.signature, "func (s *Store[K]) Save(id string) error");
    assert_eq!(save.doc, "Save writes one item.");
    assert_eq!((save.location.line, save.location.end_line), (31, 33));
    assert_eq!(symbol_named(&result, "Run").doc, "Run does it all.");
}

#[test]
fn go_without_a_package_clause_reports_nothing() {
    let result = parse("a.go", "func A() {}\n");
    assert!(result.symbols.is_empty() && !result.parse_error.is_empty());
}

#[test]
fn go_survives_an_unclosed_block() {
    let source = "package x\n\nfunc A() {\n\tif y {\n}\n\nfunc B(a int {\n}\n\ntype C struct{}\n";
    let result = parse("a.go", source);
    assert!(!result.parse_error.is_empty());
    for name in ["A", "B", "C"] {
        symbol_named(&result, name);
    }
    assert_eq!(result.exports, ["A", "B", "C"]);
}

#[test]
fn typescript_syntax() {
    let source = r##"import def, { a as b } from "./x";
export * from "./z";
export { q, r as s } from './q';
const fs = require("fs");
/** Doc for A. */
export default abstract class A<T extends Map<string, number>> {
  private cache = new Map();
  handle = async (e: Event): Promise<void> => { await import("./lazy"); };
  static #secret(): void {}
  abstract run(): void;
}
export interface I { m(): void }
export type U = "a" | "b";
export enum E { A, B }
export const fn = async <T,>(x: T): Promise<T> => x;
export namespace N { export function inner() {} }
module.exports.extra = 1;
const text = "function notReal() {}";
function outer() { const local = 1; const nested = () => local; }
"##;
    let result = clean("a.ts", source);
    assert_eq!(
        describe(&result),
        "variable:fs class:A method:A.handle method:A.#secret method:A.run interface:I \
         method:I.m type:U type:E function:fn function:inner export:extra variable:text \
         function:outer function:nested"
    );
    assert_eq!(
        sorted(&result.imports),
        ["./lazy", "./q", "./x", "./z", "fs"]
    );
    assert_eq!(
        sorted(&result.exports),
        ["A", "E", "I", "U", "extra", "fn", "inner", "q", "s"]
    );
    let class = &result.symbols[1];
    assert_eq!(class.doc, "Doc for A.");
    assert!(class.exported);
    assert_eq!((class.location.line, class.location.end_line), (6, 11));
    assert!(
        !result.symbols[3].exported,
        "a #private method is not exported"
    );
}

#[test]
fn tsx_syntax() {
    let source = "export function View({ items }: Props) {
  return <ul>{items.map(i => <li key={i}>it's {i}</li>)}</ul>;
}
export const Other = () => <View items={[]} />;
";
    assert_eq!(
        describe(&clean("v.tsx", source)),
        "function:View function:Other"
    );
}

#[test]
fn javascript_real_world_module() {
    let source = r#"import {
  useState,
  useEffect,
} from "react";
import "./styles.css";
const legacy = require('./legacy');

/* block comment
   function notReal() {}
*/
export interface User { id: string }
export type Role = "admin" | "user";
export const fetchUser = async (id: string): Promise<User> => {
  const local = 1;
  return api.get(id);
};
export default function App() {
  return null;
}
export abstract class Service {
  private cache = new Map();
  constructor(private http: Http) {}
  async load(id: string): Promise<User> {
    if (id) {
      return this.http.get(id);
    }
  }
  static create() {
    return new Service();
  }
  handleClick = async (event) => {
    this.load(event.id);
  };
}
function helper() {}
const lazy = () => import("./lazy");
export { helper, legacy as oldThing };
module.exports.extra = 1;
"#;
    let result = parse("app.ts", source);
    for imported in ["react", "./styles.css", "./legacy", "./lazy"] {
        assert!(
            result.imports.iter().any(|i| i == imported),
            "missing import {imported}"
        );
    }
    for (kind, name) in [
        ("interface", "User"),
        ("type", "Role"),
        ("function", "fetchUser"),
        ("function", "App"),
        ("class", "Service"),
        ("method", "Service.load"),
        ("method", "Service.create"),
        ("method", "Service.constructor"),
        ("method", "Service.handleClick"),
        ("function", "helper"),
        ("function", "lazy"),
    ] {
        assert_eq!(symbol_named(&result, name).kind, kind, "{name}");
    }
    for unwanted in ["notReal", "local", "if"] {
        assert!(
            result.symbols.iter().all(|s| s.name != unwanted),
            "{unwanted}"
        );
    }
    for name in [
        "User",
        "fetchUser",
        "App",
        "Service",
        "helper",
        "oldThing",
        "extra",
    ] {
        assert!(
            result.exports.iter().any(|e| e == name),
            "missing export {name}"
        );
    }
}

#[test]
fn javascript_braces_and_quotes_in_regex_literals() {
    let source = r#"export class Esc {
  quote(s: string) {
    return s.replace(/'/g, '{')
  }
  html(s: string) {
    return /[/{"]+/.test(s.replace(/>/g, '')) /* { */
  }
  second() {
    return 2
  }
}
export function afterClass() {
  return 1
}
"#;
    assert_eq!(
        outline("q.ts", source),
        "Esc:1-11 Esc.quote:2-4 Esc.html:5-7 Esc.second:8-10 afterClass:12-14"
    );
}

#[test]
fn javascript_broken_file_keeps_class_members() {
    let source = "export function a( {\n}\nexport function fine() {}\nclass K {\n  m( {}\n  other() { return 1 }\n}\nfunction z() {}\n";
    let result = parse("b.ts", source);
    assert!(!result.parse_error.is_empty() && result.lexed);
    for name in ["a", "fine", "K", "K.m", "K.other", "z"] {
        symbol_named(&result, name);
    }
    assert!(symbol_named(&result, "fine").exported);
    assert_eq!(result.exports, ["a", "fine"]);
}

#[test]
fn javascript_block_locals_and_minified_bundles() {
    let locals =
        "for (const x of list) { const inner = 1; }\nif (a) { let y = 2; function helper() {} }\n";
    assert_eq!(describe(&clean("a.ts", locals)), "function:helper");

    let minified = format!(
        "import a from './a';{}",
        "function x(){return 1};".repeat(400)
    );
    let result = parse("v.min.js", &minified);
    assert_eq!(describe(&result), "");
    assert_eq!(result.imports, ["./a"]);

    // One long literal does not make a module minified.
    let data = format!(
        "export const ICON = 'data:{}';\nexport function use() {{}}\n",
        "A".repeat(8000)
    );
    assert_eq!(
        describe(&clean("i.ts", &data)),
        "variable:ICON function:use"
    );
}

#[test]
fn javascript_imports_are_found_anywhere() {
    let source = "class A extends require('./base') {}\ntype T = import('./types').T;\nfunction f(x: import('./param').P) {}\n";
    let result = clean("a.ts", source);
    assert_eq!(sorted(&result.imports), ["./base", "./param", "./types"]);
}

#[test]
fn python_syntax() {
    let source = r#"import os, sys as system
from . import models
from ..pkg import a as b, c
MAX: int = 3

@decorator(1)
class Repo(Base):
    """Repo doc."""
    LIMIT = 2

    async def save(self, item) -> None:
        def inner():
            pass

    if True:
        def conditional(self): pass

try:
    def guarded():
        pass
except ImportError:
    pass
"#;
    let result = clean("m.py", source);
    assert_eq!(
        describe(&result),
        "constant:MAX class:Repo async_method:Repo.save function:inner method:Repo.conditional \
         function:guarded"
    );
    assert_eq!(
        sorted(&result.imports),
        [".", "..pkg", ".models", "os", "sys"]
    );
    assert_eq!(sorted(&result.sub_imports), ["..pkg.a", "..pkg.c"]);
    assert_eq!(sorted(&result.exports), ["MAX", "Repo", "guarded"]);
    let repo = &result.symbols[1];
    assert_eq!(repo.doc, "Repo doc.");
    assert_eq!((repo.location.line, repo.location.end_line), (7, 16));
}

#[test]
fn python_comments_stay_out_of_signatures() {
    let result = clean("m.py", "def f(a,  # first\n      b):  # done\n    pass\n");
    assert_eq!(result.symbols[0].signature, "def f(a, b)");
}

#[test]
fn python_syntax_errors_still_yield_symbols() {
    let result = parse("m.py", "def broken(:\n    pass\n\ndef fine():\n    pass\n");
    assert!(!result.parse_error.is_empty());
    symbol_named(&result, "broken");
    symbol_named(&result, "fine");
}

#[test]
fn python_tracks_strings_and_brackets() {
    let source = r#"class Repo:
    def save(
        self,
        item,
    ) -> None:
        self.validate(item)
        self.db.write(item)

    def query(self):
        sql = """
SELECT * FROM t
"""
        return sql

    def later(self):
        """Doc.

        def phantom_in_docstring():
        """
        return {
"a": "(",  # )
}
def broken(:
    x = (
def after():
    pass
"#;
    assert_eq!(
        outline("m.py", source),
        "Repo:1-22 Repo.save:2-7 Repo.query:9-13 Repo.later:15-22 broken:23-24 after:25-26"
    );
}

#[test]
fn python_recovers_methods_of_a_broken_class() {
    let source = "class A:\n    def one(self):\n        x = (\n\n    def two(self):\n        pass\n    async def three(self):\n        pass\n";
    let result = parse("m.py", source);
    assert_eq!(symbol_named(&result, "A.two").kind, "method");
    assert_eq!(symbol_named(&result, "A.three").kind, "async_method");
}

#[test]
fn rust_syntax() {
    let source = "use crate::a::{self, b::c, d as e};
mod other;
pub(crate) mod inline { use super::*; pub fn x() {} }
/// Doc.
#[derive(Debug)]
pub struct S<'a> { f: &'a str }
pub enum E { A }
pub trait T { fn req(&self); type Out; }
impl<'a> T for S<'a> { fn req(&self) {} }
impl S<'_> { pub const C: u8 = 1; pub async unsafe fn go() {} }
macro_rules! m { () => {} }
extern \"C\" { fn ext(); }
";
    let result = clean("l.rs", source);
    assert_eq!(
        describe(&result),
        "function:x struct:S enum:E trait:T method:T.req type:T.Out method:S.req constant:S.C \
         method:S.go macro:m function:ext"
    );
    assert_eq!(
        sorted(&result.imports),
        [
            "crate::a",
            "crate::a::b::c",
            "crate::a::d",
            "mod:other",
            "self::*"
        ]
    );
    let s = &result.symbols[1];
    assert_eq!(
        (s.doc.as_str(), s.exported, s.signature.as_str()),
        ("Doc.", true, "pub struct S<'a>")
    );
}

#[test]
fn rust_lifetimes_and_nested_generics() {
    let source = r#"impl<'a> Parser<'a> {
    pub fn name(&self) -> &'static str {
        let c = '{'; let q = '\''; "p"
    }

    pub fn second(&self) -> u8 {
        2
    }
}

pub fn free_after() -> u8 { 3 }

impl<T: Into<String>> Wrapper<T> {
    pub fn wrapped(&self) {}
}

impl<F: Fn() -> Vec<u8>> std::fmt::Display for types::Holder<F> {
    fn fmt(&self) {
    }
}
"#;
    assert_eq!(
        outline("r.rs", source),
        "Parser.name:2-4 Parser.second:6-8 free_after:11-11 Wrapper.wrapped:14-14 Holder.fmt:18-19"
    );
}

#[test]
fn rust_items_inside_macros() {
    let source = "cfg_rt! {
    /// Spawns.
    pub fn spawn() {}

    cfg_unix! {
        pub struct Stdin;
    }
}

impl Handle {
    cfg_metrics! {
        pub fn count(&self) -> u64 { 0 }
    }
}

fn body() {
    quote! { fn generated() {} };
}

select! { a = run() => {} }
";
    let result = clean("m.rs", source);
    assert_eq!(
        describe(&result),
        "function:spawn struct:Stdin method:Handle.count function:body"
    );
    let spawn = &result.symbols[0];
    assert_eq!(
        (spawn.location.line, spawn.doc.as_str(), spawn.exported),
        (3, "Spawns.", true)
    );
}

#[test]
fn rust_macro_bodies_that_are_not_plain_rust() {
    let source = "cfg_if::cfg_if! {
    if #[cfg(unix)] {
        mod unix;
    } else {
        mod windows;
    }
}

bitflags! {
    pub struct Flags: u32 {
        const A = 1;
    }
}
";
    let result = parse("l.rs", source);
    assert_eq!(sorted(&result.imports), ["mod:unix", "mod:windows"]);
    let flags = symbol_named(&result, "Flags");
    assert_eq!(
        (flags.location.line, flags.signature.as_str()),
        (10, "pub struct Flags: u32")
    );
}

#[test]
fn rust_broken_file_keeps_later_items() {
    let source =
        "fn broken( {\n    let x = (\npub fn fine() {}\nimpl X {\n    pub fn b(&self) {}\n}\n";
    let result = parse("b.rs", source);
    symbol_named(&result, "fine");
    assert_eq!(symbol_named(&result, "X.b").kind, "method");
}

#[test]
fn java_declarations() {
    let source = r#"package com.example;

import java.util.List;
import static java.util.Collections.emptyList;
import com.example.util.*;

/** Handles customer orders. */
public class OrderService {
    public OrderService() {}

    @Override public String toString() {
        return "x";
    }

    // Creates an order.
    @Deprecated
    public <T> List<T> create(String id,
                              int count) throws Exception {
        Runnable r = new Runnable() {
            public void run() {}
        };
        return emptyList();
    }

    private static class Nested {
        void inner() {}
    }
}

interface Repo { Object find(long id); }
enum Color { RED; public String lower() { return name(); } }
record Point(int x, int y) {}
"#;
    let result = clean("OrderService.java", source);
    assert_eq!(
        result.imports,
        [
            "java.util.List",
            "java.util.Collections.emptyList",
            "com.example.util.*"
        ]
    );
    assert_eq!(result.exports, ["OrderService"]);
    assert_eq!(
        describe(&result),
        "class:OrderService method:OrderService.OrderService method:OrderService.toString \
         method:OrderService.create method:Runnable$L19.run class:OrderService.Nested \
         method:Nested.inner \
         interface:Repo method:Repo.find enum:Color method:Color.lower record:Point"
    );
    let create = symbol_named(&result, "OrderService.create");
    assert_eq!(
        create.signature,
        "public <T> List<T> create(String id, int count) throws Exception"
    );
    assert_eq!(create.doc, "Creates an order.");
    assert_eq!((create.location.line, create.location.end_line), (17, 23));
    assert_eq!(
        symbol_named(&result, "OrderService").doc,
        "Handles customer orders."
    );
    assert_eq!(
        symbol_named(&result, "OrderService.toString").signature,
        "@Override public String toString()"
    );
    assert_eq!(
        symbol_named(&result, "Repo.find").signature,
        "Object find(long id)"
    );
}

#[test]
fn c_declarations() {
    let source = r#"#include <stdio.h>
#include "util/list.h"
static char *get_name(int id) {
    return 0;
}

struct node *make_node(int v) {
    return 0;
}

struct node {
    int v;
};
int proto(int a);
struct node head;
typedef struct { int x; } point_t;
static inline int
multi_line(int a)
{
    FOR_EACH(a) { }
    return a;
}
"#;
    let result = clean("s.c", source);
    assert_eq!(result.imports, ["stdio.h", "util/list.h"]);
    assert_eq!(
        outline("s.c", source),
        "get_name:3-5 make_node:7-9 node:11-13 point_t:16-16 multi_line:18-22"
    );
    assert_eq!(result.exports, ["make_node", "node", "point_t"]);
}

#[test]
fn c_header_guards_and_cpp_headers() {
    let source = "#ifndef X_H\n#define X_H\n#ifdef __cplusplus\nextern \"C\" {\n#endif\nstruct item { int a; };\nstatic int get(void) { return 1; }\n#ifdef __cplusplus\n}\n#endif\n#endif\n";
    let result = parse("x.h", source);
    assert_eq!(describe(&result), "struct:item function:get");
    assert_eq!(result.language, "c");

    let cpp = "namespace n {\nclass Widget {\npublic:\n    int size() const { return 1; }\n};\n}\n";
    assert_eq!(
        describe(&parse("w.h", cpp)),
        "class:Widget method:Widget.size"
    );
}

#[test]
fn c_conditionals_that_split_blocks() {
    let source = "int f(void) {\n#ifdef A\n    if (a) {\n#else\n    if (b) {\n#endif\n    }\n    return 0;\n}\n#if B\nint g(void) { return 1; }\n#else\nint h(void) { return 2; }\n#endif\n";
    assert_eq!(
        describe(&parse("a.c", source)),
        "function:f function:g function:h"
    );
}

#[test]
fn cpp_declarations() {
    let source = r#"#include <vector>
namespace app {
void Widget::render(int x) {
    draw(x);
}
int Widget::size() const {
    return 1;
}
Widget::Widget(int n = 0) {
}
class API_EXPORT Foo : public Bar {
    Foo() = default;
    ~Foo() {}
    void declared();
    int get() const { return 1; }
};
template <typename T> T maximum(T a, T b) { return a; }
enum class Mode { A };
}
"#;
    let result = clean("w.cpp", source);
    assert_eq!(result.imports, ["vector"]);
    assert_eq!(
        describe(&result),
        "method:Widget.render method:Widget.size method:Widget.Widget class:Foo method:Foo.~Foo \
         method:Foo.get function:maximum enum:Mode"
    );
    assert_eq!(
        symbol_named(&result, "Foo").signature,
        "class API_EXPORT Foo : public Bar"
    );
    assert_eq!(result.exports, ["Foo", "maximum", "Mode"]);
}

#[test]
fn csharp_declarations() {
    let source = r#"using System;
using static System.Math;
using Alias = System.Text.StringBuilder;

namespace Acme.Billing
{
    /// <summary>Handles invoices.</summary>
    [Serializable]
    public class Invoice : IDisposable
    {
        public Invoice() {}
        [Obsolete]
        public void Dispose() {}
        private int Load(string path) => 1;
    }
    public record struct Pair(int A, int B);
    interface IStore { int Get(int id); }
}
"#;
    let result = clean("Program.cs", source);
    assert_eq!(
        result.imports,
        ["System", "System.Math", "System.Text.StringBuilder"]
    );
    assert_eq!(result.exports, ["Invoice", "Pair"]);
    assert_eq!(
        describe(&result),
        "class:Invoice method:Invoice.Invoice method:Invoice.Dispose method:Invoice.Load \
         record:Pair interface:IStore method:IStore.Get"
    );
    assert_eq!(
        symbol_named(&result, "Invoice").doc,
        "<summary>Handles invoices.</summary>"
    );
    assert_eq!(
        symbol_named(&result, "Invoice.Load").signature,
        "private int Load(string path)"
    );
}

#[test]
fn ruby_declarations() {
    let source = r#"require 'json'
require_relative "lib/helper"

# Does work.
module Acme
  class Worker < Base
    def run(x, y = 2)
      puts "hello #{x}"
    end

    def self.build
    end

    def valid?
    end

    def ==(other)
    end
  end
end

def top_level(a)
end
"#;
    let result = clean("worker.rb", source);
    assert_eq!(result.imports, ["json", "lib/helper"]);
    assert_eq!(result.exports, ["Acme", "Worker", "top_level"]);
    assert_eq!(
        describe(&result),
        "module:Acme class:Acme.Worker method:Worker.run method:Worker.build \
         method:Worker.valid? function:top_level"
    );
    assert_eq!(
        symbol_named(&result, "Worker.run").signature,
        "def run(x, y = 2)"
    );
    assert_eq!(symbol_named(&result, "Acme").doc, "Does work.");
    assert_eq!(symbol_named(&result, "Acme.Worker").location.end_line, 19);
}

#[test]
fn php_declarations() {
    let source = r#"<?php
namespace App\Http;

use App\Models\User;
use App\Support\Str as S;
use Foo\{Bar, Baz as Qux};
require_once 'vendor/autoload.php';

/**
 * Controls users.
 */
class UserController
{
    use HasFactory;
    public function index() { return "hi"; }
    private function secret(): void {}
}

function helper($a) {
    return $a;
}
"#;
    let result = clean("index.php", source);
    assert_eq!(
        result.imports,
        [
            "App\\Models\\User",
            "App\\Support\\Str",
            "Foo\\Bar",
            "Foo\\Baz",
            "vendor/autoload.php",
            "HasFactory"
        ]
    );
    assert_eq!(
        describe(&result),
        "class:UserController method:UserController.index method:UserController.secret \
         function:helper"
    );
    assert_eq!(
        exported(&result),
        ["UserController", "UserController.index", "helper"]
    );
    assert_eq!(result.exports, ["UserController", "helper"]);
    assert_eq!(result.symbols[0].doc, "Controls users.");
}

#[test]
fn kotlin_declarations() {
    let source = r#"package a

import kotlinx.coroutines.launch
import java.util.List as JList
import a.util.*

/** Registry of things. */
object Registry {
    fun register(x: Int) {}
    private fun hidden() {}
}

interface Repo {
    fun find(id: Long): Int
}

class Service(private val repo: Repo) {
    companion object {
        fun create() = Service(TODO())
    }

    @JvmStatic
    suspend fun load(id: Long): Int {
        return 1
    }
}

fun String.shout(): String = uppercase()
"#;
    let result = clean("Main.kt", source);
    assert_eq!(
        result.imports,
        ["kotlinx.coroutines.launch", "java.util.List", "a.util.*"]
    );
    assert_eq!(result.exports, ["Registry", "Repo", "Service", "shout"]);
    assert_eq!(
        describe(&result),
        "object:Registry method:Registry.register method:Registry.hidden interface:Repo \
         method:Repo.find class:Service method:Service.create method:Service.load function:shout"
    );
    assert_eq!(
        symbol_named(&result, "Service.create").signature,
        "fun create() = Service(TODO())"
    );
    assert_eq!(
        symbol_named(&result, "Service.load").signature,
        "suspend fun load(id: Long): Int"
    );
    assert_eq!(symbol_named(&result, "Registry").doc, "Registry of things.");
}

#[test]
fn swift_declarations() {
    let source = r#"import Foundation
@testable import App

/// A view.
public struct ContentView: View {
    func load() async throws {}
    private func secret() {}
}

protocol Loading {
    func load()
}

class Model {
    class func shared() -> Model { Model() }
}

extension String {
    func shout() -> String { return self }
}
"#;
    let result = clean("View.swift", source);
    assert_eq!(result.imports, ["Foundation", "App"]);
    assert_eq!(result.exports, ["ContentView", "Loading", "Model"]);
    assert_eq!(
        describe(&result),
        "struct:ContentView method:ContentView.load method:ContentView.secret protocol:Loading \
         method:Loading.load class:Model method:Model.shared extension:String method:String.shout"
    );
    assert!(!symbol_named(&result, "ContentView.secret").exported);
    assert_eq!(result.symbols[0].doc, "A view.");
}

#[test]
fn proto_declarations() {
    let source = r#"syntax = "proto3";
import "common/types.proto";
import public "other.proto";

// Users.
service UserService {
  rpc GetUser(GetUserRequest) returns (User);
}

message User {
  string id = 1;
  enum Kind { UNKNOWN = 0; }
}
"#;
    let result = clean("user.proto", source);
    assert_eq!(result.imports, ["common/types.proto", "other.proto"]);
    assert_eq!(result.exports, ["UserService", "User", "Kind"]);
    assert_eq!(
        describe(&result),
        "service:UserService rpc:UserService.GetUser message:User enum:User.Kind"
    );
    assert_eq!(result.symbols[0].doc, "Users.");
    assert_eq!(
        (
            result.symbols[0].location.line,
            result.symbols[0].location.end_line
        ),
        (6, 8)
    );
    assert_eq!(
        result.symbols[1].signature,
        "rpc GetUser(GetUserRequest) returns (User);"
    );
}

#[test]
fn proto2_groups_do_not_hide_later_messages() {
    let source = "syntax = \"proto2\";\nmessage M {\n  optional group G = 1 {\n  }\n}\nmessage After {\n  optional int32 a = 1;\n}\n";
    let result = parse("p.proto", source);
    symbol_named(&result, "M");
    symbol_named(&result, "After");
}

#[test]
fn graphql_declarations() {
    let source = r#"# The user.
type User implements Node {
  id: ID!
}

"""
type Fake { x: Int }
"""
interface Node { id: ID! }
input UserInput { name: String = "type Nope" }
enum Role { ADMIN USER }
union Search = User | Post
scalar DateTime
extend type Query { me: User }
query Q { me { id } }
"#;
    let result = clean("schema.graphql", source);
    assert_eq!(
        describe(&result),
        "type:User interface:Node input:UserInput enum:Role union:Search scalar:DateTime type:Query"
    );
    assert_eq!(
        result.exports,
        [
            "User",
            "Node",
            "UserInput",
            "Role",
            "Search",
            "DateTime",
            "Query"
        ]
    );
    assert_eq!(result.symbols[0].doc, "The user.");
    assert_eq!(result.symbols[0].signature, "type User implements Node");
}

#[test]
fn sql_declarations() {
    let source = r#"-- Users table.
CREATE TABLE IF NOT EXISTS public.users (
  name text DEFAULT 'create table fake;'
);
/*
CREATE TABLE commented (a int);
*/
create or replace view active AS SELECT 1;
CREATE UNIQUE INDEX idx ON users (name);
CREATE OR REPLACE FUNCTION add_one(i int) RETURNS int AS $$
BEGIN
  RETURN i + 1;
END;
$$ LANGUAGE plpgsql;
CREATE OR ALTER PROCEDURE [dbo].[GetUser] AS SELECT 1
GO
"#;
    let result = clean("init.sql", source);
    assert_eq!(
        describe(&result),
        "table:users view:active index:idx function:add_one procedure:GetUser"
    );
    assert_eq!(
        result.exports,
        ["users", "active", "idx", "add_one", "GetUser"]
    );
    assert_eq!(result.symbols[0].doc, "-- Users table.");
    assert_eq!(
        (
            result.symbols[0].location.line,
            result.symbols[0].location.end_line
        ),
        (2, 4)
    );
    assert_eq!(result.symbols[3].location.end_line, 14);
}

#[test]
fn sql_declarations_over_several_lines_and_dialects() {
    let source = r#"CREATE TABLE
    IF NOT EXISTS
    "Order Details" (id int);
CREATE DEFINER=`root`@`localhost` SQL SECURITY INVOKER VIEW v AS SELECT 1;
CREATE DEFINER='root'@'%' PROCEDURE p()
BEGIN
  DECLARE x int;
  IF x THEN SET x = CASE WHEN 1 THEN 2 END; END IF;
END;
CREATE SEQUENCE ${schema}.order_ids; CREATE TYPE mood AS ENUM ('a');
CREATE UNLOGGED TABLE {{ schema }}.events (at int);
CREATE INDEX ON events (at);
CREATE TABLE #scratch (id int);
CREATE PACKAGE BODY billing AS
  PROCEDURE charge IS BEGIN NULL; END;
END billing;
/
CREATE OR REPLACE FUNCTION total RETURN NUMBER IS
  amount NUMBER;
BEGIN
  RETURN amount;
END total;
/
CREATE TRIGGER touch ON t AFTER INSERT AS
BEGIN TRY
  SELECT 1;
END TRY
BEGIN CATCH
  SELECT 2;
END CATCH
GO
GRANT CREATE TABLE TO someone;
CREATE TABLE db..last (id int)
"#;
    let result = clean("a.sql", source);
    let found: Vec<(&str, u32, u32)> = result
        .symbols
        .iter()
        .map(|s| {
            (
                s.name.as_str(),
                s.location.line as u32,
                s.location.end_line as u32,
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("Order Details", 1, 3),
            ("v", 4, 4),
            ("p", 5, 9),
            ("order_ids", 10, 10),
            ("mood", 10, 10),
            ("events", 11, 11),
            ("billing", 14, 16),
            ("total", 18, 22),
            ("touch", 24, 30),
            ("last", 33, 33),
        ]
    );
    assert_eq!(
        result.symbols[0].signature,
        "CREATE TABLE IF NOT EXISTS \"Order Details\" (id int);"
    );
}

#[test]
fn sql_truncated_input_is_harmless() {
    for source in [
        "CREATE",
        "CREATE TABLE",
        "CREATE TABLE a.",
        "CREATE TABLE ${",
        "CREATE DEFINER=",
        "CREATE TABLE \"",
        "CREATE TABLE [",
        "x $",
        "CREATE VIEW \"\"",
    ] {
        assert_eq!(describe(&parse("a.sql", source)), "", "{source}");
    }
}

#[test]
fn sql_stray_quotes_hide_nothing() {
    let source = "# it's MySQL\n-- don't\nSELECT 'C:\\');\nSELECT 'it\\'s';\nCREATE TABLE a (x int);\nSELECT 'open\nCREATE TABLE b (x int);\n";
    assert_eq!(describe(&parse("a.sql", source)), "table:a table:b");
}

#[test]
fn headers_list_prototypes() {
    let source = r#"G_BEGIN_DECLS
GLIB_AVAILABLE_IN_ALL
GList     *g_lookup        (GResolver    *resolver,
                            GError      **error);
GType      g_get_type      (void) G_GNUC_CONST;
extern int remove (const char *path) __THROW;
typedef int (*handler_t)(int);
extern int (*hook)(int);
G_END_DECLS
"#;
    assert_eq!(
        describe(&parse("a.h", source)),
        "function:g_lookup function:g_get_type function:remove"
    );
    // In a source file a declaration only announces a definition.
    assert_eq!(
        describe(&parse("a.c", "int f(int a);\nint f(int a) { return a; }\n")),
        "function:f"
    );

    let cpp = "class Widget {\npublic:\n    Widget();\n    virtual void draw() const = 0;\n    int size() const;\n};\n";
    let result = parse("w.hpp", cpp);
    assert_eq!(
        describe(&result),
        "class:Widget method:Widget.Widget method:Widget.draw method:Widget.size"
    );
    assert_eq!(
        symbol_named(&result, "Widget.size").signature,
        "int size() const"
    );
}

#[test]
fn rust_extern_types_are_recovered() {
    let source = "extern \"C\" {\n    pub type Opaque;\n}\npub fn after() {}\n";
    let result = parse("e.rs", source);
    assert_eq!(describe(&result), "type:Opaque function:after");
    assert_eq!(result.exports, ["Opaque", "after"]);
}

#[test]
fn non_code_spans_keep_only_code() {
    let cases = [
        ("a.go", "package a // hidden\nvar v = used(\"hidden\\n\", `hidden`) /* hidden */\n", 1),
        ("a.ts", "const a = `hidden ${used(1)} hidden`; // hidden\nconst b = 'hidden'; const r = /hidden/;\n", 1),
        ("a.py", "a = f\"hidden {used(1)} hidden\"  # hidden\nb = \"\"\"\nhidden\n\"\"\"\n", 1),
        ("a.rs", "fn f<'hidden>() { let a = \"hidden\"; /* hidden */ used(1); let c = r#\"hidden\"#; }\n", 1),
        ("A.java", "// hidden\n/* hidden */\nclass A { String s = \"hidden\\n\" + used(); char c = 'h'; String t = \"\"\"\n  hidden\n  \"\"\"; }\n", 1),
        ("a.c", "#include <hidden.h>\n// hidden\nchar *s = \"hidden\"; int x = used('h'); /* hidden */\n", 1),
        ("a.cpp", "auto r = R\"d(hidden)d\"; int x = used(L\"hidden\"); // hidden\n", 1),
        ("a.cs", "class A { string a = @\"hidden\"; string b = $\"hidden {used()} hidden\"; string c = \"hidden\"; /* hidden */ }\n", 1),
        ("a.rb", "a = \"hidden #{used(1)} hidden\" # hidden\nb = <<~SQL\n  hidden #{used(2)}\nSQL\n=begin\nhidden\n=end\n", 2),
        ("a.php", "<p>hidden</p>\n<?php\n$a = \"hidden {$used} hidden\"; // hidden\n$b = 'hidden'; # hidden\n$c = <<<'E'\nhidden\nE;\n", 1),
        ("a.kt", "// hidden\nval a = \"hidden $used hidden ${used(1)}\"\nval b = \"\"\"hidden ${used(2)}\"\"\"\n", 3),
        ("a.swift", "// hidden\n/* hidden */\nlet a = \"hidden \\(used(1)) hidden\"\nlet b = \"\"\"\n  hidden \\(used(2))\n  \"\"\"\n", 2),
        ("a.proto", "// hidden\nimport \"hidden.proto\";\nmessage used { string a = 1 [default = \"hidden\"]; }\n", 1),
        ("a.graphql", "# hidden\n\"\"\"hidden\"\"\"\ntype used { a: String = \"hidden\" }\n", 1),
        ("a.sql", "-- hidden\nSELECT 'hidden', \"used\" FROM t /* hidden */;\n", 1),
    ];
    for (path, source, used) in cases {
        assert_masks(path, source, used);
    }
}

#[test]
fn files_with_errors_are_still_masked() {
    for (path, source) in [
        (
            "a.py",
            "def broken(:\n    pass\nx = 'hidden'  # hidden\nused()\n",
        ),
        (
            "a.ts",
            "function a( {\n}\n// hidden\nconst x = 'hidden'; used();\n",
        ),
        (
            "a.go",
            "package a\nfunc A( {\n}\n// hidden\nvar x = \"hidden\" + used()\n",
        ),
        (
            "a.java",
            "class A {{\n// hidden\nString x = \"hidden\" + used();\n",
        ),
    ] {
        assert!(!parse(path, source).parse_error.is_empty(), "{path}");
        assert_masks(path, source, 1);
    }
}

#[test]
fn decorated_symbols_point_at_their_name() {
    for (path, source) in [
        (
            "a.ts",
            "@Component({\n  selector: 'x',\n})\nexport class Widget {}\n",
        ),
        (
            "a.py",
            "@register(\n    name='x',\n)\nclass Widget:\n    pass\n",
        ),
        ("a.rs", "#[derive(\n    Debug,\n)]\nstruct Widget;\n\n"),
        (
            "a.java",
            "@Component(\n    name = \"x\",\n    on = true)\nclass Widget {}\n",
        ),
    ] {
        let result = clean(path, source);
        assert_eq!(result.symbols.len(), 1, "{path}");
        assert_eq!(result.symbols[0].location.line, 4, "{path}");
    }
}

#[test]
fn windows_line_endings_and_byte_order_mark() {
    let source = "\u{feff}export function first() {\r\n  return 'first'; // first\r\n}\r\n";
    let result = clean("a.ts", source);
    let symbol = &result.symbols[0];
    assert_eq!((symbol.location.line, symbol.location.end_line), (1, 3));
    assert!(!symbol.signature.contains('\u{feff}'));
    assert_eq!(code(source, &result).matches("first").count(), 1);
}

#[test]
fn invalid_utf8_does_not_panic() {
    for path in PATHS {
        parse_source(path, b"\xff\xfe class \x80 def fn(\n \"\xc3\n'\xe2\x82").expect("supported");
    }
}

/// Hostile or broken input must never crash or stall the indexer.
#[test]
fn hostile_input_is_survived() {
    let inputs = [
        "(".repeat(10_000),
        format!("{}{}", "{[(".repeat(2_000), ")]}".repeat(2_000)),
        "a.".repeat(5_000),
        "\u{0} class \u{80} def fn(".to_string(),
        "`${`${`${".to_string(),
        "\"\"\"".to_string(),
        "/*".to_string(),
        "r#\"".to_string(),
        "function f(){".repeat(2_000),
        format!(
            "package a\nvar x = {}1{}\n",
            "[]int{".repeat(2_000),
            "}".repeat(2_000)
        ),
        format!("use a::{}x{};\n", "{".repeat(3_000), "}".repeat(3_000)),
        "class A {\n".repeat(1_500),
        "def f(\n".repeat(1_500),
        "@x\n".repeat(5_000),
    ];
    for path in PATHS {
        for input in &inputs {
            let started = Instant::now();
            parse(path, input);
            let took = started.elapsed();
            assert!(
                took < Duration::from_secs(20),
                "{path} took {took:?} on {:.20}",
                input
            );
        }
    }
}

/// Wide files must take linear time.
#[test]
fn wide_files_parse_quickly() {
    for (path, source) in [
        (
            "a.js",
            format!("export const list = [{}];\n", "1,".repeat(60_000)),
        ),
        (
            "b.ts",
            format!("const {}z = 2;\n", "a = 1, ".repeat(20_000)),
        ),
        ("c.py", format!("VALUES = [{}]\n", "1,".repeat(60_000))),
        ("d.rs", "m! { fn f() {} }\n".repeat(3_000)),
        (
            "e.go",
            format!("package e\n{}", "// F.\nfunc F() {}\n".repeat(20_000)),
        ),
        ("f.js", "function f(){};".repeat(20_000)),
        ("h.rb", "def a;end;".repeat(20_000)),
        ("i.graphql", "type T { a: Int } ".repeat(20_000)),
        ("j.proto", "message M {} ".repeat(20_000)),
        (
            "g.java",
            format!("class G {{\n{}}}\n", "@A void f() {}\n".repeat(10_000)),
        ),
    ] {
        let started = Instant::now();
        parse(path, &source);
        let took = started.elapsed();
        assert!(took < Duration::from_secs(8), "{path} took {took:?}");
    }
}

#[test]
fn parses_on_many_threads() {
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..20 {
                    assert_eq!(
                        describe(&parse("a.py", "def f():\n    pass\n")),
                        "function:f"
                    );
                    assert_eq!(
                        describe(&parse("a.go", "package a\nfunc F() {}\n")),
                        "function:F"
                    );
                }
            });
        }
    });
}

#[test]
fn c_annotation_macros_after_parameters() {
    let source = "__BEGIN_DECLS

extern ssize_t process_vm_readv (pid_t __pid, const struct iovec *__lvec,
\t\t\t\t unsigned long int __flags)
  __THROW;
extern int ttyname_r (int __fd, char *__buf)
     __THROW __nonnull ((2)) __wur
     __attr_access ((__write_only__, 2, 3));
extern void longjmp (int __env[1], int __val)
     __THROWNL __attribute__ ((__noreturn__));
lzma_bool lzma_check (lzma_check_t check) lzma_nothrow lzma_attr_const;

__END_DECLS
";
    let result = clean("a.h", source);
    assert_eq!(
        describe(&result),
        "function:process_vm_readv function:ttyname_r function:longjmp function:lzma_check"
    );
    let first = symbol_named(&result, "process_vm_readv");
    assert_eq!((first.location.line, first.location.end_line), (3, 5));
    assert!(first.signature.ends_with("__THROW"), "{}", first.signature);
}

#[test]
fn c_export_and_visibility_macros() {
    let source = "G_BEGIN_DECLS

GIO_AVAILABLE_IN_2_44
G_DECLARE_INTERFACE(GListModel, g_list_model, G, LIST_MODEL, GObject)

struct _GListModelInterface
{
  int size;
};

/* Counts. */
GLIB_AVAILABLE_IN_ALL
guint  g_list_model_get_n_items (GListModel *list);
MODULE_SCOPE const\tTkIndex *TkGetIndex(Tcl_Interp *interp);
extern LZMA_API(lzma_ret) lzma_block_decode(lzma_block *block)
\t\tlzma_nothrow lzma_attr_warn_unused_result;
U_CAPI int32_t U_EXPORT2
uloc_getName(const char *id, char *name);
static inline void * G_GNUC_MALLOC g_alloc (gsize n) { return 0; }
extern __inline __m128d __attribute__((__gnu_inline__, __always_inline__))
_mm_cmp_pd (__m128d __A, __m128d __B)
{
  return __A;
}

G_END_DECLS
";
    let result = clean("a.h", source);
    assert_eq!(
        describe(&result),
        "struct:_GListModelInterface function:g_list_model_get_n_items function:TkGetIndex \
         function:lzma_block_decode function:uloc_getName function:g_alloc function:_mm_cmp_pd"
    );
    let index = symbol_named(&result, "TkGetIndex");
    assert_eq!(
        index.signature,
        "MODULE_SCOPE const TkIndex *TkGetIndex(Tcl_Interp *interp)"
    );
    let decode = symbol_named(&result, "lzma_block_decode");
    assert!(
        decode
            .signature
            .starts_with("extern LZMA_API(lzma_ret) lzma_block_decode("),
        "{}",
        decode.signature
    );
    assert!(!symbol_named(&result, "g_alloc").exported);
}

#[test]
fn c_redirects_declare_the_redirected_name() {
    let source = "extern int __REDIRECT (nftw, (const char *__dir, int __flag),
\t\t\t      nftw64) __nonnull ((1));
extern int __REDIRECT_NTH (getrlimit, (struct rlimit *__r), getrlimit64)
     __nonnull ((1));
";
    let result = clean("a.h", source);
    assert_eq!(describe(&result), "function:nftw function:getrlimit");
}

#[test]
fn cpp_type_head_macros_and_function_type_typedefs() {
    let source = "U_NAMESPACE_BEGIN
class U_COMMON_API UnicodeSet U_FINAL : public UnicodeFilter {
public:
    UnicodeSet();
    static RegexPattern * U_EXPORT2 compile(UText *regex, uint32_t flags);
    void _S_free(__GC_CONST char* p) const U_NOEXCEPT;
};
U_NAMESPACE_END
";
    assert_eq!(
        describe(&clean("a.hpp", source)),
        "class:UnicodeSet method:UnicodeSet.UnicodeSet method:UnicodeSet.compile \
         method:UnicodeSet._S_free"
    );
    let types = "typedef int handler_t(int fd);
typedef char *getter_t(void);
typedef int (*pointer_t)(int);
";
    assert_eq!(
        describe(&clean("a.h", types)),
        "function:handler_t function:getter_t"
    );
}

#[test]
fn c_includes_anywhere_outside_comments() {
    let source = "#include <a.h>
/* #include <hidden.h> */
struct stat {
# include <bits/helper.h>
};
static const char *names[] = {
#include \"./symbols.txt\"
};
#include <b.h>
";
    assert_eq!(
        parse("a.c", source).imports,
        ["a.h", "bits/helper.h", "./symbols.txt", "b.h"]
    );
}

#[test]
fn c_masked_literals_stay_non_code() {
    let source = "extern int f(void) __asm__ (\"hidden\") __THROW;\nint used;\n";
    assert_masks("a.h", source, 1);
}

#[test]
fn c_prototype_wrappers_and_calling_conventions() {
    let source = "ZEXTERN int ZEXPORT deflate OF((z_streamp strm, int flush));
extern DWORD WINAPI GetThing (void);
extern NCURSES_EXPORT(int) NCURSES_SP_NAME(start_color) (SCREEN*);
";
    // A prototype whose name a macro builds is not guessed.
    assert_eq!(
        describe(&parse("a.h", source)),
        "function:deflate function:GetThing"
    );
    let built = "inline int UNDEF(addch)(chtype ch) { return 0; }\n";
    assert_eq!(describe(&parse("a.hpp", built)), "function:addch");
}

#[test]
fn go_unfinished_header_does_not_take_the_next_declaration() {
    let source = "package a

func Broken(
func Next(a int) error {
\treturn nil
}
";
    let result = parse("a.go", source);
    let broken = symbol_named(&result, "Broken");
    assert_eq!(broken.signature, "func Broken(");
    assert_eq!((broken.location.line, broken.location.end_line), (3, 3));
    let next = symbol_named(&result, "Next");
    assert_eq!((next.location.line, next.location.end_line), (4, 6));
}

#[test]
fn java_members_keep_their_class_in_broken_files() {
    let source = "public class Pool {
    String x = \"abc
    public Pool(String name) {
        this.name = name;
    }

    int size() {
        return 0;
    }
}
";
    let result = parse("Pool.java", source);
    assert_eq!(
        describe(&result),
        "class:Pool method:Pool.Pool method:Pool.size"
    );
    assert_eq!(symbol_named(&result, "Pool").location.end_line, 10);
    assert!(symbol_named(&result, "Pool.Pool").exported);
}

#[test]
fn javascript_declarations_survive_a_missing_brace() {
    let source = "function first(a) {
  if (a) {
    return 1
  }
  return 2


function second(b) {
  return b
}
";
    let result = parse("a.js", source);
    assert_eq!(describe(&result), "function:first function:second");
}

#[test]
fn python_nested_functions_in_broken_files_are_not_methods() {
    let source = "def broken(
class Case:
    def test(self):
        \"\"\"
SELECT 1
\"\"\"
        def helper():
            pass

    def other(self):
        pass
";
    let result = parse("a.py", source);
    let described = describe(&result);
    assert!(
        described.ends_with("class:Case method:Case.test function:helper method:Case.other"),
        "{described}"
    );
}

#[test]
fn rust_broken_files_list_items_inside_macros() {
    let source = "extern_protocol!(
    pub unsafe trait Token: NSObjectProtocol {}
);

fn broken( {
    ??? (

extern_methods!(
    pub fn location(&self) -> usize;
);
";
    let result = parse("a.rs", source);
    symbol_named(&result, "Token");
    symbol_named(&result, "location");
}

#[test]
fn rust_conditional_macro_bodies_read_as_before() {
    let source = "cfg_if! {
    if #[cfg(unix)] {
        pub const A: u32 = 1; // one
    } else {
        pub fn b() {}
    }
}
";
    let result = clean("a.rs", source);
    assert_eq!(describe(&result), "constant:A function:b");
    assert_eq!(result.symbols[0].signature, "pub const A: u32 = 1; // one");
    assert_eq!(result.exports, ["A", "b"]);
}

#[test]
fn ruby_block_comments_and_interpolated_requires() {
    let source = "class A
  def f(x)
    if x
    else
=begin # not imported
      y
=end
    end
  end
  require \"gems/#{name}_plugin\"
  require \"x.#{CONFIG[\"EXT\"]}\"
end

def g
end
";
    let result = parse("a.rb", source);
    assert_eq!(describe(&result), "class:A method:A.f function:g");
    assert_eq!(result.imports, ["gems/#{name}_plugin", "x.#{CONFIG["]);
}

#[test]
fn php_concatenated_includes_list_their_prefix() {
    let source = "<?php
require_once 'PEAR/REST/' . $version . '.php';
require __DIR__ . '/helpers.php';
";
    assert_eq!(parse("a.php", source).imports, ["PEAR/REST/"]);
}

#[test]
fn swift_module_selectors() {
    let source = "extension RegexBuilder::TryCapture {
  public func f(x: Swift::Int) -> Swift::Bool { true }
}
";
    let result = clean("a.swift", source);
    assert_eq!(
        describe(&result),
        "extension:TryCapture method:TryCapture.f"
    );
}

/// These once aborted the process or took gigabytes.
#[test]
fn inputs_the_grammars_cannot_take() {
    let long = "a".repeat(5_000);
    for (path, source) in [
        // The Ruby scanner asserts on a terminator over 255 bytes.
        ("a.rb", format!("x = <<'{long}\n")),
        ("b.rb", format!("x = <<~{long}\n  body\n{long}\n")),
        ("c.java", "(?>A_B".repeat(20_000)),
        ("d.c", "(a, b) => ".repeat(20_000)),
        ("e.java", "a => ".repeat(20_000)),
        ("f.java", "a<".repeat(20_000)),
    ] {
        let started = Instant::now();
        parse(path, &source);
        let took = started.elapsed();
        assert!(took < Duration::from_secs(10), "{path} took {took:?}");
    }
    // Ordinary heredocs are still literals.
    assert_masks("a.rb", "x = <<~SQL\n  hidden\nSQL\nused\n", 1);
}

#[test]
fn deeply_nested_c_conditionals_do_not_copy_the_brace_stack_forever() {
    // Every open `#if` kept a copy of the brace stack: 7.7 GB for 512 KB.
    let source = "{\n".repeat(131_072) + &"#if\n".repeat(65_536);
    let started = Instant::now();
    parse("a.c", &source);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(8), "took {took:?}");

    // Masking stops at that depth, and works short of it.
    let masked = |depth: usize| {
        let source = "#if X\n".repeat(depth) + "__BEGIN_DECLS\nvoid f(void);\n";
        !cmacros::mask(&source).text.contains("__BEGIN_DECLS")
    };
    assert!(masked(1_000));
    assert!(!masked(1_001));
}

/// One long name is not copied in full into every result that refers to it.
#[test]
fn long_names_are_not_multiplied() {
    let long = "A".repeat(100_000);
    let many = |line: &str| line.repeat(2_000);
    for (path, source) in [
        (
            "a.java",
            format!("class {long} {{\n{}}}\n", many("void f(){}\n")),
        ),
        ("a.js", format!("class {long} {{\n{}}}\n", many("f(){}\n"))),
        ("a.py", format!("class {long}:\n{}", many(" def f():0\n"))),
        (
            "a.rs",
            format!("impl {long} {{\n{}}}\n", many("fn f(){}\n")),
        ),
    ] {
        let result = parse(path, &source);
        let methods: Vec<&Symbol> = result.symbols.iter().filter(|s| s.name == "f").collect();
        assert_eq!(methods.len(), 2_000, "{path}");
        assert!(methods.iter().all(|s| s.parent.len() == 512), "{path}");
    }

    let names: String = (0..2_000).map(|i| format!("b{i},\n")).collect();
    for (path, source) in [
        ("a.py", format!("from {long} import (\n{names})\n")),
        ("a.rs", format!("use {long}::{{\n{names}}};\n")),
        ("a.php", format!("<?php\nuse {long}\\{{\n{names}z}};\n")),
    ] {
        let result = parse(path, &source);
        let copied = result.imports.iter().chain(&result.sub_imports);
        let copied: usize = copied.map(String::len).sum();
        assert!(copied <= long.len(), "{path}: {copied}");
    }
}

/// Many declarations on one long line, or below one, read it only once.
#[test]
fn long_lines_are_not_reread_per_declaration() {
    let blank = " ".repeat(200_000);
    let short = "//\n".repeat(10_000);
    for (path, source) in [
        (
            "a.c",
            format!("{blank}{}\n{short}", "int f(){} ".repeat(10_000)),
        ),
        (
            "a.js",
            format!("{blank}\n{}\n{short}", "function f(){} ".repeat(10_000)),
        ),
        (
            "a.py",
            format!("{}\n{short}", "class A: pass;".repeat(10_000)),
        ),
    ] {
        let started = Instant::now();
        parse(path, &source);
        let took = started.elapsed();
        assert!(took < Duration::from_secs(8), "{path} took {took:?}");
    }
}

#[test]
fn go_interface_methods_are_symbols() {
    let source = "package s\n\ntype Store interface {\n\t// Save writes.\n\tSave(id string) error\n\tio.Closer\n}\n\ntype hidden interface{ load() }\n";
    let result = clean("s.go", source);
    assert_eq!(
        describe(&result),
        "interface:Store method:Store.Save interface:hidden method:hidden.load"
    );
    let save = symbol_named(&result, "Store.Save");
    assert_eq!(save.signature, "Save(id string) error");
    assert_eq!(save.doc, "Save writes.");
    assert_eq!(save.location.line, 5);
    assert!(save.exported && !symbol_named(&result, "hidden.load").exported);
    assert_eq!(result.exports, ["Store"]);
}

#[test]
fn c_typedef_names_and_macros_are_symbols() {
    let source = "#ifndef LIST_H\n#define LIST_H\n\n// The list capacity.\n#define LIMIT 10\n#define MAX(a, b) \\\n    ((a) > (b) ? (a) : (b))\n\ntypedef struct node {\n    int v;\n} node_t, *node_p;\ntypedef struct node alias_t;\ntypedef struct same { int v; } same;\ntypedef struct opaque opaque;\ntypedef enum color { RED } color_t;\ntypedef union { int i; float f; } number_t;\ntypedef unsigned long word_t;\ntypedef struct { int x; } point_t;\n#endif\n";
    let result = clean("list.h", source);
    assert_eq!(
        describe(&result),
        "constant:LIMIT macro:MAX struct:node struct:node_t struct:node_p type:alias_t \
         struct:same type:opaque enum:color enum:color_t type:number_t type:word_t \
         struct:point_t"
    );
    let limit = symbol_named(&result, "LIMIT");
    assert_eq!(limit.signature, "#define LIMIT 10");
    assert_eq!(limit.doc, "The list capacity.");
    assert_eq!((limit.location.line, limit.location.end_line), (5, 5));
    assert!(limit.exported);
    let max = symbol_named(&result, "MAX");
    assert_eq!(max.signature, "#define MAX(a, b)");
    assert_eq!((max.location.line, max.location.end_line), (6, 7));
    assert_eq!(
        symbol_named(&result, "node_t").signature,
        "typedef struct node node_t"
    );
    assert_eq!(symbol_named(&result, "node_t").location.line, 11);
    assert_eq!(
        symbol_named(&result, "word_t").signature,
        "typedef unsigned long word_t"
    );
    for name in ["LIMIT", "MAX", "node_t", "color_t", "word_t"] {
        assert!(result.exports.iter().any(|e| e == name), "{name}");
    }
    let local = parse("a.c", "#define SIZE 4\n");
    assert!(!symbol_named(&local, "SIZE").exported && local.exports.is_empty());
}

#[test]
fn vue_and_svelte_scripts_are_parsed_in_place() {
    let source = "<!-- <script> in a comment -->\n<template>\n  <button @click=\"save\">Save {{ \"é\" }}</button>\n</template>\n\n<script setup lang=\"ts\" generic=\"T extends Record<string, T>\">\nimport { fmt } from \"./fmt\";\n// fmt in a comment\nconst save = (x: T) => fmt(x);\n</script>\n\n<style scoped>\n.a::after { content: \"<script>\"; }\n</style>\n";
    let result = clean("App.vue", source);
    assert_eq!(result.language, "ts");
    assert_eq!(result.imports, ["./fmt"]);
    let save = symbol_named(&result, "save");
    assert_eq!(
        (save.location.line, save.signature.as_str()),
        (9, "const save = (x: T)")
    );
    let code = code(source, &result);
    let kept: Vec<usize> = code
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(at, _)| at + 1)
        .collect();
    assert_eq!(kept, [7, 9], "{code}");

    let both = "<script>\nimport a from './a';\nexport default { name: 'x' };\n</script>\n<script setup>\nimport b from './b';\nfunction run() {}\n</script>\n";
    let result = clean("Two.vue", both);
    assert_eq!(result.language, "js");
    assert_eq!(result.imports, ["./a", "./b"]);
    assert_eq!(outline("Two.vue", both), "run:7-7");

    let svelte = "<script context=\"module\" lang=ts>export const A = 1;</script>\r\n<script src=\"./other.ts\" />\r\n<script type=\"application/ld+json\">{\"a\": 1}</script>\r\n<script src=./kept.js></script>\r\n<h1>{A}</h1>\r\n";
    let result = clean("C.svelte", svelte);
    assert_eq!(result.language, "ts");
    assert_eq!(result.imports, ["./kept.js"]);
    assert_eq!(describe(&result), "variable:A");

    for broken in [
        "<script",
        "<script ",
        "<script a=\"",
        "<script>",
        "<script>let é = 1",
        "<!--",
        "<",
        "<script é='é'>é</script>",
        "</script><style>",
        "<script/",
        "<scripté>",
    ] {
        parse("x.vue", broken);
    }
}

/// Long comment runs are partly blanked before parsing; what is read from the
/// file must be what an unblanked parse reads.
#[test]
fn python_comment_runs_read_as_before_when_blanked() {
    let run = |indent: usize| format!("{}# x = old(a)\n", " ".repeat(indent)).repeat(100);
    let blank = "\n".repeat(3);
    let (deep, mid, top) = (run(8), run(4), run(0));
    let sources = [
        // Trailing comments of a method, then of its class, then of the module.
        format!("class A:\n    def f(self):\n        pass\n{deep}{blank}{mid}{top}def g():\n    pass\n"),
        format!("class A:\n    def f(self):\n        pass\n{deep}{mid}    def h(self):\n        pass\n{top}"),
        // Comments that outdent and come back, before the block goes on.
        format!("def f():\n    a = 1\n{mid}{top}{deep}    return a\n\nX = 1\n"),
        format!("def f():\n{top}{mid}    return 1\n{mid}# tail\n{mid}"),
        // Comments lead a block, sit in brackets, and look like strings.
        format!("class B:\n{mid}    \"\"\"Doc.\"\"\"\n{mid}    Y = [\n{deep}        1,\n    ]\n"),
        format!("def f():\n    s = \"\"\"\n{top}\"\"\"\n{mid}    return s\n# end\ndef g():\n    pass\n"),
        format!("if x:\n\tdef f():\n\t\tpass\n{deep}{top}def g():\n    pass\n"),
    ];
    for text in &sources {
        let (masked, blanked) = super::python::mask_comment_runs(text);
        assert_eq!(masked.len(), text.len());
        assert!(!blanked.is_empty(), "{text}");
        let source = super::tree::Source::new(super::Lang::Python, text);
        let deadline = Instant::now() + Duration::from_secs(60);
        let tree = super::tree::parse(super::Lang::Python, text, &[], deadline).unwrap();
        let mut plain = super::tree::Builder::new("a.py", "python");
        super::extract(&source, tree.root_node(), &mut plain);
        let spans = super::tree::non_code_spans(&source, tree.root_node(), &mut Vec::new());

        let result = parse("a.py", text);
        assert_eq!(result.symbols, plain.result.symbols, "{text}");
        assert_eq!(result.non_code, spans, "{text}");
    }
}

#[test]
fn thousands_of_python_comment_lines_parse_quickly() {
    for indent in ["", "    "] {
        let comments = format!("{indent}# x = old_call(a, b, c)\n").repeat(8_000);
        let source = format!("def first():\n    pass\n{comments}\ndef tail():\n    return 1\n");
        let result = parse("big.py", &source);
        assert!(!result.degraded && result.parse_error.is_empty());
        assert_eq!(describe(&result), "function:first function:tail");
    }
}

#[test]
fn long_signatures_are_cut_as_if_read_whole() {
    let whole = |raw: &str| {
        let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let cut: String = joined.chars().take(179).collect();
        format!("{cut}…")
    };
    // Openers, which are dropped from the end, around the cut.
    for filler in 150..230 {
        for tail in ["{", ": {", "=> :  {", "é é é"] {
            let raw = format!("function f({}) {tail}", "a ".repeat(filler / 2));
            let kept = super::text::normalize_signature(&raw);
            let trimmed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut trimmed = trimmed.as_str();
            for opener in ["{", ":", "=>"] {
                trimmed = trimmed.strip_suffix(opener).unwrap_or(trimmed).trim();
            }
            if trimmed.chars().count() > 180 {
                assert_eq!(kept, whole(trimmed), "{raw}");
            } else {
                assert_eq!(kept, trimmed, "{raw}");
            }
        }
    }
    let long = format!("fn f() {}", "x ".repeat(5_000));
    assert_eq!(super::text::normalize_signature(&long), whole(&long));
}

#[test]
fn methods_assigned_to_objects_and_prototypes_are_definitions() {
    let source = "var app = exports = module.exports = {};\n\
        var res = Object.create(http.ServerResponse.prototype);\n\
        app.use = function use(fn) {};\n\
        res.set =\nres.header = function header(field) {};\n\
        View.prototype.render = (options) => {};\n\
        app.locals.title = function () {};\n\
        res.limit = 3;\n\
        res._hidden = function () {};\n\
        exports.named = function () {};\n\
        function local() { this.done = function () {}; res.inner = () => {}; }\n";
    let result = clean("lib.js", source);
    assert_eq!(
        describe(&result),
        "variable:app variable:res method:app.use method:res.set method:res.header \
         method:View.render method:res._hidden export:named function:local"
    );
    let header = symbol_named(&result, "res.header");
    assert_eq!((header.location.line, header.location.end_line), (5, 5));
    assert!(header.exported);
    assert!(!symbol_named(&result, "res._hidden").exported);
}

#[test]
fn interface_members_are_definitions() {
    let source = "export interface Schema<T> extends Base {\n  parse(data: unknown): T;\n  \
        optional(): this;\n  readonly def: T;\n}\n";
    let result = clean("schema.ts", source);
    assert_eq!(
        describe(&result),
        "interface:Schema method:Schema.parse method:Schema.optional"
    );
    assert_eq!(symbol_named(&result, "Schema.parse").location.line, 2);
}

#[test]
fn python_module_globals_are_definitions() {
    let source = "from x import y\n\nLIMIT = 2\napp = make(__name__)\ncurrent: Proxy = proxy()\n\
        _cache = {}\na, b = 1, 2\nlater: int\n__all__ = ['app']\n\n\
        def f():\n    inner = 1\n\nclass C:\n    attribute = 1\n";
    let result = clean("m.py", source);
    assert_eq!(
        describe(&result),
        "constant:LIMIT variable:app variable:current variable:_cache function:f class:C"
    );
    assert!(symbol_named(&result, "current").exported);
    assert!(!symbol_named(&result, "_cache").exported);
}

#[test]
fn java_constants_and_annotation_elements_are_definitions() {
    let source = "class C {\n  public static final int MAX = 1, MIN = 0;\n  \
        private final int field = 2;\n  static int counter;\n  \
        static final Runnable TASK = new Runnable() {\n    public void run() {}\n  };\n}\n\
        interface I {\n  String NAME = \"n\";\n}\n\
        @interface Since {\n  double value();\n}\n";
    let result = clean("C.java", source);
    assert_eq!(
        describe(&result),
        "class:C constant:C.MAX constant:C.MIN constant:C.TASK method:Runnable$L5.run \
         interface:I constant:I.NAME interface:Since method:Since.value"
    );
    assert!(symbol_named(&result, "C.MAX").exported);
    assert!(symbol_named(&result, "I.NAME").exported);
}

#[test]
fn java_anonymous_classes_and_enum_constants_declare_methods() {
    let code = "class A {\n\
                \x20 static final Runnable R = new Runnable() {\n\
                \x20   public void run() {}\n\
                \x20 };\n\
                \x20 enum K {\n\
                \x20   ONE {\n\
                \x20     @Override int code() { return 1; }\n\
                \x20   };\n\
                \x20   abstract int code();\n\
                \x20 }\n\
                \x20 Object make() {\n\
                \x20   return new java.util.Comparator<String>() {\n\
                \x20     static final int LIMIT = 1;\n\
                \x20     public int compare(String a, String b) { return 0; }\n\
                \x20   };\n\
                \x20 }\n\
                }\n";
    let result = clean("A.java", code);
    assert_eq!(
        describe(&result),
        "class:A constant:A.R method:Runnable$L2.run enum:A.K method:K.code method:K.code \
         method:A.make method:Comparator$L12.compare"
    );
    assert!(!symbol_named(&result, "Runnable$L2.run").exported);
}
