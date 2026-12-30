//! One project per rule of receiver type inference: what is confirmed, what is
//! left out, and what stays matched by name only.

use std::fs;

use tempfile::TempDir;

use crate::indexer::{Indexer, ReferenceHit, ReferenceOptions, ReferenceResult};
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

fn search(index: &Indexer, symbol: &str, file: &str) -> ReferenceResult {
    index.find_references(&ReferenceOptions {
        symbol: symbol.to_string(),
        file_path: file.to_string(),
        include_tests: true,
        ..ReferenceOptions::default()
    })
}

/// `file:line` of the usages in file and line order, with a `?` on those
/// matched by name only.
fn uses(index: &Indexer, symbol: &str, file: &str) -> String {
    let found = search(index, symbol, file);
    let mut hits: Vec<ReferenceHit> = found.references;
    hits.extend(found.test_refs);
    hits.sort_by(|a, b| (&a.file_path, a.line).cmp(&(&b.file_path, b.line)));
    let places: Vec<String> = hits
        .iter()
        .map(|h| {
            let mark = if h.by_name { "?" } else { "" };
            format!("{}:{}{mark}", h.file_path, h.line)
        })
        .collect();
    places.join(" ")
}

const JAVA_STORE: &str = "package s;
public class Store {
  public void save() {}
  public static Store open() { return new Store(); }
  public Store self() { return this; }
}
";
const JAVA_CACHE: &str = "package s;
public class Cache {
  public void save() {}
}
";

#[test]
fn java_declarations_constructors_and_results_tell_the_receiver() {
    let (_root, index) = project(&[
        ("s/Store.java", JAVA_STORE),
        ("s/Cache.java", JAVA_CACHE),
        (
            "s/Use.java",
            "package s;
import java.util.List;
class Use {
  private Cache cache;
  void f(Store given, Object any, List<Store> all, List<Cache> others) {
    given.save();
    cache.save();
    this.cache.save();
    new Store().save();
    new Cache().save();
    Store.open().self().save();
    var local = Store.open();
    local.save();
    for (Store each : all) each.save();
    for (var each : others) each.save();
    any.save();
    Runnable r = given::save;
    make().save();
  }
}
",
        ),
    ]);
    assert_eq!(
        uses(&index, "Store.save", "s/Store.java"),
        "s/Use.java:6 s/Use.java:9 s/Use.java:11 s/Use.java:13 s/Use.java:14 \
         s/Use.java:16? s/Use.java:17 s/Use.java:18?"
    );
    let found = search(&index, "Store.save", "s/Store.java");
    assert_eq!(found.ruled_out, 4, "{found:?}");
}

#[test]
fn java_inheritance_and_anonymous_classes_tell_this() {
    let (_root, index) = project(&[
        (
            "a/Base.java",
            "package a;\npublic class Base {\n  public void close() {}\n}\n",
        ),
        (
            "a/Child.java",
            "package a;\npublic class Child extends Base {\n  void f() {\n    close();\n    super.close();\n    this.close();\n  }\n}\n",
        ),
        (
            "a/Other.java",
            "package a;\npublic class Other {\n  public void close() {}\n  void f(Runnable r) {\n    close();\n    Object o = new Base() {\n      void g() { close(); }\n    };\n  }\n}\n",
        ),
    ]);
    assert_eq!(
        uses(&index, "Base.close", "a/Base.java"),
        "a/Child.java:4 a/Child.java:5 a/Child.java:6 a/Other.java:7"
    );
}

#[test]
fn java_library_types_rule_out_only_what_cannot_be_the_type() {
    let (_root, index) = project(&[
        (
            "p/Name.java",
            "package p;\nimport java.lang.reflect.Type;\npublic class Name implements Type {\n  public String toString() { return \"\"; }\n}\n",
        ),
        (
            "p/Use.java",
            "package p;\nimport java.lang.reflect.Type;\nclass Use {\n  void f(Type type, String text, Name name) {\n    type.toString();\n    text.toString();\n    name.toString();\n    name.getClass().toString();\n  }\n}\n",
        ),
    ]);
    assert_eq!(
        uses(&index, "Name.toString", "p/Name.java"),
        "p/Use.java:5? p/Use.java:7"
    );
}

#[test]
fn java_types_of_the_same_name_are_told_apart_by_import() {
    let (_root, index) = project(&[
        (
            "x/a/Item.java",
            "package x.a;\npublic class Item {\n  public void use() {}\n}\n",
        ),
        (
            "x/b/Item.java",
            "package x.b;\npublic class Item {\n  public void use() {}\n}\n",
        ),
        (
            "x/c/Main.java",
            "package x.c;\nimport x.b.Item;\nclass Main {\n  void f(Item item) {\n    item.use();\n  }\n}\n",
        ),
    ]);
    assert_eq!(uses(&index, "Item.use", "x/a/Item.java"), "");
    assert_eq!(uses(&index, "Item.use", "x/b/Item.java"), "x/c/Main.java:5");
}

#[test]
fn go_values_fields_results_and_embedding_tell_the_receiver() {
    let (_root, index) = project(&[
        ("go.mod", "module ex.com/m\n\ngo 1.22\n"),
        (
            "db/db.go",
            "package db\n\ntype Conn struct{}\n\nfunc (c *Conn) Close() {}\n\nfunc Open() (*Conn, error) { return &Conn{}, nil }\n",
        ),
        (
            "file/file.go",
            "package file\n\ntype File struct{}\n\nfunc (f *File) Close() {}\n",
        ),
        (
            "app/app.go",
            "package app

import (
	\"os\"

	\"ex.com/m/db\"
	\"ex.com/m/file\"
)

type Pool struct {
	conns []*db.Conn
	log   *file.File
}

type Wrapped struct{ *db.Conn }

func f(p *Pool, w Wrapped) {
	conn, err := db.Open()
	conn.Close()
	for _, c := range p.conns {
		c.Close()
	}
	p.log.Close()
	w.Close()
	(&db.Conn{}).Close()
	x := &file.File{}
	x.Close()
	out, _ := os.Create(\"x\")
	out.Close()
	var y unknown
	y.Close()
	_ = err
}
",
        ),
    ]);
    assert_eq!(
        uses(&index, "Conn.Close", "db/db.go"),
        // Line 29 closes an `*os.File`, which is the standard library's.
        "app/app.go:19 app/app.go:21 app/app.go:24 app/app.go:25 app/app.go:31?"
    );
}

#[test]
fn go_interfaces_keep_what_may_implement_them() {
    let (_root, index) = project(&[
        ("go.mod", "module ex.com/m\n"),
        (
            "r.go",
            "package m

type Renderer interface {
	Render()
	Kind() string
}

type HTML struct{}

func (HTML) Render()      {}
func (HTML) Kind() string { return \"\" }

type Chart struct{}

func (Chart) Render() {}

func f(r Renderer, c Chart, h HTML) {
	r.Render()
	c.Render()
	h.Render()
	switch v := r.(type) {
	case Chart:
		v.Render()
	}
}
",
        ),
    ]);
    // `r` may hold an `HTML`, which has all of `Renderer`; a `Chart` cannot.
    assert_eq!(uses(&index, "HTML.Render", "r.go"), "r.go:18? r.go:20");
    assert_eq!(uses(&index, "Chart.Render", "r.go"), "r.go:19 r.go:23");
}

#[test]
fn go_standard_packages_are_not_the_module_root() {
    let (_root, index) = project(&[
        ("go.mod", "module github.com/o/m\n"),
        ("m.go", "package m\n\nfunc Run() {}\n"),
        (
            "sub/sub_test.go",
            "package sub\n\nimport (\n\t\"testing\"\n\n\t\"github.com/o/m\"\n)\n\nfunc TestRun(t *testing.T) {\n\tt.Run(\"x\", nil)\n\tm.Run()\n}\n",
        ),
    ]);
    assert_eq!(uses(&index, "Run", "m.go"), "sub/sub_test.go:11");
}

#[test]
fn rust_constructors_fields_and_wrappers_tell_the_receiver() {
    let (_root, index) = project(&[
        ("src/lib.rs", "pub mod walk;\npub mod use_it;\n"),
        (
            "src/walk.rs",
            "pub struct Walker;
impl Walker {
    pub fn new() -> Self { Walker }
    pub fn run(&self) {}
    pub fn child(&self) -> Option<Walker> { None }
}
pub struct Runner;
impl Runner {
    pub fn run(&self) {}
}
",
        ),
        (
            "src/use_it.rs",
            "use std::sync::Arc;

use crate::walk::{Runner, Walker};

pub struct Holder {
    walker: Arc<Walker>,
    other: Runner,
}

impl Holder {
    fn f(&self, w: &Walker, r: &mut Runner) -> Option<()> {
        w.run();
        r.run();
        self.walker.run();
        self.other.run();
        Walker::new().run();
        w.child()?.run();
        if let Some(c) = w.child() {
            c.run();
        }
        let made = Runner {};
        made.run();
        assert!(self.walker.run() == ());
        assert_eq!(r.run(), ());
        thing().run();
        let _x = Arc::new(1);
        let _s = String::new();
        None
    }
}
",
        ),
    ]);
    assert_eq!(
        uses(&index, "Walker.run", "src/walk.rs"),
        "src/use_it.rs:12 src/use_it.rs:14 src/use_it.rs:16 src/use_it.rs:17 src/use_it.rs:19 \
         src/use_it.rs:23 src/use_it.rs:25?"
    );
    // The library's `new`s are not the project's.
    assert_eq!(
        uses(&index, "Walker.new", "src/walk.rs"),
        "src/use_it.rs:16"
    );
}

#[test]
fn rust_traits_generics_and_test_modules() {
    let (_root, index) = project(&[
        ("Cargo.toml", "[package]\nname = \"m\"\n"),
        (
            "src/lib.rs",
            "pub trait Sink {
    fn put(&self);
}
pub struct Disk;
impl Sink for Disk {
    fn put(&self) {}
}
pub struct Log;
impl Log {
    pub fn put(&self) {}
}
pub fn run(s: &dyn Sink, d: Disk, l: Log) {
    s.put();
    d.put();
    l.put();
}
pub fn all<T: Sink>(t: T) {
    t.put();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t() {
        let v = Vec::new();
        Disk.put();
        v.put();
    }
}
",
        ),
    ]);
    assert_eq!(
        uses(&index, "Disk.put", "src/lib.rs"),
        "src/lib.rs:13? src/lib.rs:14 src/lib.rs:18? src/lib.rs:28 src/lib.rs:29?"
    );
}

#[test]
fn rust_crates_are_those_the_manifests_name() {
    let (_root, index) = project(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        (
            "crates/matcher/Cargo.toml",
            "[package]\nname = \"grep-matcher\"\n",
        ),
        (
            "crates/matcher/src/lib.rs",
            "pub struct Matcher;\nimpl Matcher {\n    pub fn new() -> Matcher { Matcher }\n}\n",
        ),
        (
            "crates/regex/Cargo.toml",
            "[package]\nname = \"grep-regex\"\n\n[dependencies]\ngrep-matcher = { path = \"../matcher\" }\nregex = \"1\"\n",
        ),
        (
            "crates/regex/src/lib.rs",
            "use grep_matcher::Matcher;\nuse regex::Regex;\n\nfn f() {\n    Matcher::new();\n    Regex::new(\"x\");\n}\n",
        ),
    ]);
    assert_eq!(
        uses(&index, "Matcher.new", "crates/matcher/src/lib.rs"),
        "crates/regex/src/lib.rs:5"
    );
}

#[test]
fn typescript_annotations_constructors_and_results_tell_the_receiver() {
    let (_root, index) = project(&[
        (
            "store.ts",
            "export class Store {
  save(): void {}
  static open(): Store { return new Store() }
}
export class Cache {
  save(): void {}
  clear(): void {}
}
",
        ),
        (
            "use.ts",
            "import { Store, Cache } from './store';
import * as path from 'node:path';
import express from 'express';

export class Service {
  private items: Store[] = [];
  constructor(private cache: Cache) {}
  run(given: Store, other: Cache, any) {
    given.save();
    other.save();
    this.cache.save();
    new Store().save();
    new Cache().save();
    Store.open().save();
    for (const item of this.items) item.save();
    any.save();
    path.save();
    new express.Router().save();
    const c = new Cache(); c.save();
  }
}
",
        ),
    ]);
    // A `Cache` has all of `Store`'s members, so TypeScript lets one stand
    // where a `Store` is declared, though not where one is constructed.
    assert_eq!(
        uses(&index, "Cache.save", "store.ts"),
        "use.ts:9? use.ts:10 use.ts:11 use.ts:13 use.ts:14? use.ts:15? use.ts:16? use.ts:19"
    );
    assert_eq!(
        uses(&index, "Store.save", "store.ts"),
        "use.ts:9 use.ts:12 use.ts:14 use.ts:15 use.ts:16?"
    );
}

#[test]
fn typescript_module_names_are_followed_and_others_left_out() {
    let (_root, index) = project(&[
        (
            "lib/schemas.ts",
            "function _enum(v: string[]) {}\nexport { _enum as enum };\nexport function never() {}\nexport function parse() {}\n",
        ),
        ("lib/index.ts", "export * from './schemas';\n"),
        (
            "other/schemas.ts",
            "function _enum(v: string[]) {}\nexport { _enum as enum };\nexport function parse() {}\n",
        ),
        (
            "a.ts",
            "import * as z from './lib';
import * as y from './other/schemas';
const x: never = null;
z.never();
z.enum(['a']);
y.enum(['a']);
z.parse();
y.parse();
function f(parse: any) { parse(); }
enum Kind { parse = 'parse' }
const core = { a: $never };
",
        ),
    ]);
    assert_eq!(uses(&index, "never", "lib/schemas.ts"), "a.ts:4");
    assert_eq!(
        uses(&index, "_enum", "lib/schemas.ts"),
        "a.ts:5 lib/schemas.ts:2"
    );
    assert_eq!(uses(&index, "parse", "lib/schemas.ts"), "a.ts:7");
}

#[test]
fn python_annotations_constructors_and_fields_tell_the_receiver() {
    let (_root, index) = project(&[
        (
            "app/store.py",
            "import typing as t

class Store:
    def save(self) -> None:
        pass

    def copy(self):
        return self

class Cache:
    def save(self) -> None:
        pass
",
        ),
        (
            "app/use.py",
            "from __future__ import annotations

import os
from .store import Cache, Store


class Service:
    cache: Cache

    def __init__(self, store: Store | None = None):
        self.store = store
        self.other = Cache()

    def run(self, any, given: \"t.Optional[Store]\" = None):
        self.store.save()
        self.other.save()
        self.cache.save()
        Store().save()
        Store().copy().save()
        s = Store()
        s.save()
        given.save()
        any.save()
        os.save()
        \"\".save()
",
        ),
    ]);
    assert_eq!(
        uses(&index, "Store.save", "app/store.py"),
        "app/use.py:15 app/use.py:18 app/use.py:19 app/use.py:21 app/use.py:22 app/use.py:23?"
    );
}

#[test]
fn python_fixtures_properties_and_mixins() {
    let (_root, index) = project(&[
        (
            "pkg/app.py",
            "class Client:
    def get(self):
        pass

class App:
    def test_client(self) -> Client:
        return Client()

    def get(self):
        pass

    @property
    def client(self) -> Client:
        return Client()

class Loads:
    def fetch(self):
        self.get()

class Both(Loads, Client):
    pass
",
        ),
        (
            "tests/conftest.py",
            "import pytest\nfrom pkg.app import App\n\n@pytest.fixture\ndef app():\n    app = App()\n    return app\n\n@pytest.fixture\ndef client(app):\n    return app.test_client()\n",
        ),
        (
            "tests/test_app.py",
            "def test_get(app, client):\n    app.get()\n    client.get()\n    app.client.get()\n    app.test_client().get()\n",
        ),
    ]);
    // `Loads` may be mixed into a `Client`, as `Both` does, and `Loads` has
    // no `get` of its own to rule anything out.
    assert_eq!(
        uses(&index, "Client.get", "pkg/app.py"),
        "pkg/app.py:18? tests/test_app.py:3 tests/test_app.py:4 tests/test_app.py:5"
    );
    assert_eq!(
        uses(&index, "App.get", "pkg/app.py"),
        "pkg/app.py:18? tests/test_app.py:2"
    );
}

#[test]
fn python_local_aliases_stay_local() {
    let (_root, index) = project(&[
        ("pkg/testing.py", "class FlaskClient:\n    pass\n"),
        (
            "pkg/app.py",
            "class App:
    def make(self):
        from .testing import FlaskClient as cls
        return cls()

    @classmethod
    def build(cls):
        return cls()
",
        ),
    ]);
    // `cls` in `build` is a parameter, not the alias of `make`.
    assert_eq!(
        uses(&index, "FlaskClient", "pkg/testing.py"),
        "pkg/app.py:3 pkg/app.py:4?"
    );
}

#[test]
fn confirmed_usages_are_listed_first_and_kept_under_a_limit() {
    let mut calls = String::from("from .m import Store\n\ndef f(a, b, c):\n");
    calls.push_str("    a.save()\n    b.save()\n    c.save()\n    Store().save()\n");
    let (_root, index) = project(&[
        (
            "p/m.py",
            "class Store:\n    def save(self):\n        pass\n",
        ),
        ("p/z.py", &calls),
    ]);
    let found = index.find_references(&ReferenceOptions {
        symbol: "Store.save".to_string(),
        limit: 2,
        ..ReferenceOptions::default()
    });
    let listed: Vec<(usize, bool)> = found
        .references
        .iter()
        .map(|h| (h.line, h.by_name))
        .collect();
    assert_eq!(listed, [(7, false), (4, true)]);
    assert!(found.truncated);
    assert_eq!(found.total_hits, 5);
}

#[test]
fn values_that_only_look_like_their_container_are_not_ruled_out() {
    let (_root, index) = project(&[
        ("go.mod", "module ex.com/m\n"),
        (
            "m.go",
            "package m

type Msg struct{}

func (Msg) Reply() {}

func f(ch chan Msg, all []Msg) {
	m := <-ch
	m.Reply()
	all[1:][0].Reply()
}
",
        ),
        (
            "m.py",
            "from contextlib import contextmanager

class Conn:
    def close(self):
        pass

@contextmanager
def session():
    yield Conn()

def use(conns: list[Conn], by_name: dict[str, Conn]):
    session().close()
    type(Conn()).close(Conn())
    for name in by_name:
        name.close()
    by_name.close()
    conns[1:].close()
",
        ),
        (
            "g.py",
            "class Memory:
    def save(self):
        pass

class Disk:
    def save(self):
        pass

store = Memory()

def switch():
    global store
    store = Disk()

def run():
    store.save()
",
        ),
        (
            "A.java",
            "package p;
import static q.Util.stop;
import java.util.Timer;

class A extends Timer {
    void cancelAll() {}
    void f() {
        cancelAll();
        stop();
    }
}
",
        ),
        (
            "q/Util.java",
            "package q;\npublic class Util {\n    public static void stop() {}\n}\n",
        ),
    ]);
    assert_eq!(uses(&index, "Msg.Reply", "m.go"), "m.go:9 m.go:10");
    // `session()` is a context manager and `type(x)` a class: neither is told.
    // A mapping is iterated by its keys; it and a slice of a list are not
    // `Conn`s.
    assert_eq!(
        uses(&index, "Conn.close", "m.py"),
        "m.py:12? m.py:13? m.py:15?"
    );
    assert_eq!(uses(&index, "Disk.save", "g.py"), "g.py:16?");
    assert_eq!(
        uses(&index, "Util.stop", "q/Util.java"),
        "A.java:2? A.java:9?"
    );
}
