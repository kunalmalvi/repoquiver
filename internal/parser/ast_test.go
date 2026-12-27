package parser

import (
	"reflect"
	"sort"
	"strings"
	"testing"
	"time"
)

// describe renders symbols as kind:Parent.name:start-end in source order.
func describe(t *testing.T, path, source string) (string, *ParseResult) {
	t.Helper()
	result, err := ForLanguage(DetectLanguage(path)).ParseSource(path, []byte(source))
	if err != nil {
		t.Fatal(err)
	}
	if result.ParseError != "" {
		t.Fatalf("unexpected parse error: %s", result.ParseError)
	}
	out := []string{}
	for _, s := range result.Symbols {
		name := s.Name
		if s.Parent != "" {
			name = s.Parent + "." + name
		}
		out = append(out, s.Type+":"+name)
	}
	return strings.Join(out, " "), result
}

func sorted(values []string) []string {
	out := append([]string(nil), values...)
	sort.Strings(out)
	return out
}

func TestSyntaxTreeIsUsedForEveryGrammar(t *testing.T) {
	for _, path := range []string{"a.js", "a.jsx", "a.ts", "a.tsx", "a.py", "a.rs"} {
		parsed := parseSyntax(path, []byte("\n"))
		if parsed == nil {
			t.Fatalf("%s: no syntax tree", path)
		}
		parsed.release()
	}
}

func TestTypeScriptSyntax(t *testing.T) {
	source := `import def, { a as b } from "./x";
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
`
	got, result := describe(t, "a.ts", source)
	want := "variable:fs class:A method:A.handle method:A.#secret method:A.run interface:I type:U type:E " +
		"function:fn function:inner export:extra variable:text function:outer function:nested"
	if got != want {
		t.Fatalf("symbols\ngot  %s\nwant %s", got, want)
	}
	if imports := sorted(result.Imports); !reflect.DeepEqual(imports, []string{"./lazy", "./q", "./x", "./z", "fs"}) {
		t.Fatalf("imports %v", imports)
	}
	if exports := sorted(result.Exports); !reflect.DeepEqual(exports, []string{"A", "E", "I", "U", "extra", "fn", "inner", "q", "s"}) {
		t.Fatalf("exports %v", exports)
	}
	class := result.Symbols[1]
	if class.Doc != "Doc for A." || !class.Exported || class.Location.Line != 6 || class.Location.EndLine != 11 {
		t.Fatalf("class metadata %+v", class)
	}
	if result.Symbols[3].Exported {
		t.Fatal("a #private method must not be exported")
	}
}

func TestTSXSyntax(t *testing.T) {
	source := `export function View({ items }: Props) {
  return <ul>{items.map(i => <li key={i}>it's {i}</li>)}</ul>;
}
export const Other = () => <View items={[]} />;
`
	got, _ := describe(t, "v.tsx", source)
	if want := "function:View function:Other"; got != want {
		t.Fatalf("got %s want %s", got, want)
	}
}

func TestPythonSyntax(t *testing.T) {
	source := `import os, sys as system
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
`
	got, result := describe(t, "m.py", source)
	want := "constant:MAX class:Repo async_method:Repo.save function:inner method:Repo.conditional function:guarded"
	if got != want {
		t.Fatalf("symbols\ngot  %s\nwant %s", got, want)
	}
	if imports := sorted(result.Imports); !reflect.DeepEqual(imports, []string{".", "..pkg", ".models", "os", "sys"}) {
		t.Fatalf("imports %v", imports)
	}
	if subs := sorted(result.SubImports); !reflect.DeepEqual(subs, []string{"..pkg.a", "..pkg.c"}) {
		t.Fatalf("sub imports %v", subs)
	}
	if exports := sorted(result.Exports); !reflect.DeepEqual(exports, []string{"MAX", "Repo", "guarded"}) {
		t.Fatalf("exports %v", exports)
	}
	if repo := result.Symbols[1]; repo.Doc != "Repo doc." || repo.Location.Line != 7 || repo.Location.EndLine != 16 {
		t.Fatalf("class metadata %+v", repo)
	}
}

func TestRustSyntax(t *testing.T) {
	source := `use crate::a::{self, b::c, d as e};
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
extern "C" { fn ext(); }
`
	got, result := describe(t, "l.rs", source)
	want := "function:x struct:S enum:E trait:T method:T.req type:T.Out method:S.req constant:S.C method:S.go macro:m function:ext"
	if got != want {
		t.Fatalf("symbols\ngot  %s\nwant %s", got, want)
	}
	if imports := sorted(result.Imports); !reflect.DeepEqual(imports, []string{"crate::a", "crate::a::b::c", "crate::a::d", "mod:other", "self::*"}) {
		t.Fatalf("imports %v", imports)
	}
	if s := result.Symbols[1]; s.Doc != "Doc." || !s.Exported || s.Signature != "pub struct S<'a>" {
		t.Fatalf("struct metadata %+v", s)
	}
}

func TestSyntaxErrorsStillYieldSymbols(t *testing.T) {
	result, err := NewPythonParser().ParseSource("m.py", []byte("def broken(:\n    pass\n\ndef fine():\n    pass\n"))
	if err != nil {
		t.Fatal(err)
	}
	if result.ParseError == "" {
		t.Fatal("expected the syntax error to be reported")
	}
	if !strings.Contains(symbolNames(result), "fine") {
		t.Fatalf("symbols %v", result.Symbols)
	}
}

func TestNonCodeSpansKeepOnlyCode(t *testing.T) {
	cases := map[string]string{
		"a.ts": "const a = `x ${used(1)} y`; // used\nconst b = 'used'; const r = /used/;\n",
		"a.py": "a = f\"x {used(1)} y\"  # used\nb = \"\"\"\nused\n\"\"\"\n",
		"a.rs": "fn f<'used>() { let a = \"used\"; /* used */ used(1); let c = r#\"used\"#; }\n",
	}
	for path, source := range cases {
		_, result := describe(t, path, source)
		if !result.Lexed {
			t.Fatalf("%s: not lexed", path)
		}
		code := BlankSpans(source, result.NonCode)
		if len(code) != len(source) || strings.Count(code, "\n") != strings.Count(source, "\n") {
			t.Fatalf("%s: positions moved", path)
		}
		if got := strings.Count(code, "used"); got != 1 {
			t.Fatalf("%s: %d occurrences left in %q", path, got, code)
		}
	}
}

func TestDecoratedSymbolsPointAtTheirName(t *testing.T) {
	cases := map[string]string{
		"a.ts": "@Component({\n  selector: 'x',\n})\nexport class Widget {}\n",
		"a.py": "@register(\n    name='x',\n)\nclass Widget:\n    pass\n",
		"a.rs": "#[derive(\n    Debug,\n)]\nstruct Widget;\n\n",
	}
	for path, source := range cases {
		_, result := describe(t, path, source)
		if len(result.Symbols) != 1 || result.Symbols[0].Location.Line != 4 {
			t.Fatalf("%s: %+v", path, result.Symbols)
		}
	}
}

// Hostile or broken input must never crash or stall the indexer.
func TestParsersSurviveHostileInput(t *testing.T) {
	inputs := []string{
		strings.Repeat("(", 20_000),
		strings.Repeat("{[(", 5_000) + strings.Repeat(")]}", 5_000),
		strings.Repeat("a.", 10_000),
		"\x00\xff\xfe class \x80 def fn(",
		"`${`${`${", "\"\"\"", "/*", "r#\"",
		strings.Repeat("function f(){", 3_000),
	}
	for _, path := range []string{"a.ts", "a.tsx", "a.js", "a.py", "a.rs"} {
		for _, input := range inputs {
			if _, err := ForLanguage(DetectLanguage(path)).ParseSource(path, []byte(input)); err != nil {
				t.Fatalf("%s: %v", path, err)
			}
		}
	}
}

func TestRustItemsInsideMacros(t *testing.T) {
	source := `cfg_rt! {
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
`
	got, result := describe(t, "m.rs", source)
	if want := "function:spawn struct:Stdin method:Handle.count function:body"; got != want {
		t.Fatalf("got  %s\nwant %s", got, want)
	}
	if s := result.Symbols[0]; s.Location.Line != 3 || s.Doc != "Spawns." || !s.Exported {
		t.Fatalf("metadata %+v", s)
	}
}

func TestJSBlockLocalsAndMinifiedBundles(t *testing.T) {
	got, _ := describe(t, "a.ts", "for (const x of list) { const inner = 1; }\nif (a) { let y = 2; function helper() {} }\n")
	if want := "function:helper"; got != want {
		t.Fatalf("got %s want %s", got, want)
	}
	minified := "import a from './a';" + strings.Repeat("function x(){return 1};", 400)
	got, result := describe(t, "v.min.js", minified)
	if got != "" || len(result.Imports) != 1 {
		t.Fatalf("minified: %d symbols, imports %v", len(result.Symbols), result.Imports)
	}
	// One long literal does not make a module minified.
	withData := "export const ICON = 'data:" + strings.Repeat("A", 8000) + "';\nexport function use() {}\n"
	got, _ = describe(t, "i.ts", withData)
	if want := "variable:ICON function:use"; got != want {
		t.Fatalf("got %s want %s", got, want)
	}
}

func TestImportsAreFoundAnywhere(t *testing.T) {
	source := "class A extends require('./base') {}\ntype T = import('./types').T;\nfunction f(x: import('./param').P) {}\n"
	_, result := describe(t, "a.ts", source)
	if imports := sorted(result.Imports); !reflect.DeepEqual(imports, []string{"./base", "./param", "./types"}) {
		t.Fatalf("imports %v", imports)
	}
}

func TestRustMacroBodiesThatAreNotPlainRust(t *testing.T) {
	source := `cfg_if::cfg_if! {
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
`
	_, result := describe(t, "l.rs", source)
	if imports := sorted(result.Imports); !reflect.DeepEqual(imports, []string{"mod:unix", "mod:windows"}) {
		t.Fatalf("imports %v", imports)
	}
	if !strings.Contains(symbolNames(result), "Flags") {
		t.Fatalf("symbols %v", result.Symbols)
	}
	for _, s := range result.Symbols {
		if s.Name == "Flags" && s.Location.Line != 10 {
			t.Fatalf("line %d", s.Location.Line)
		}
	}
}

func TestCommentsStayOutOfPythonSignatures(t *testing.T) {
	_, result := describe(t, "m.py", "def f(a,  # first\n      b):  # done\n    pass\n")
	if got := result.Symbols[0].Signature; strings.Contains(got, "#") {
		t.Fatalf("signature %q", got)
	}
}

func TestWindowsLineEndingsAndByteOrderMark(t *testing.T) {
	source := "\ufeffexport function first() {\r\n  return 'first'; // first\r\n}\r\n"
	_, result := describe(t, "a.ts", source)
	s := result.Symbols[0]
	if s.Location.Line != 1 || s.Location.EndLine != 3 || strings.Contains(s.Signature, "\ufeff") {
		t.Fatalf("symbol %+v", s)
	}
	code := BlankSpans(strings.ReplaceAll(source, "\r\n", "\n"), result.NonCode)
	if strings.Count(code, "first") != 1 {
		t.Fatalf("code %q", code)
	}
}

// Wide files must take linear time: these took over ten seconds when child
// lookup or signatures were quadratic.
func TestWideFilesParseQuickly(t *testing.T) {
	cases := map[string]string{
		"a.js": "export const list = [" + strings.Repeat("1,", 60_000) + "];\n",
		"b.ts": "const " + strings.Repeat("a = 1, ", 20_000) + "z = 2;\n",
		"c.py": "VALUES = [" + strings.Repeat("1,", 60_000) + "]\n",
		"d.rs": strings.Repeat("m! { fn f() {} }\n", 10_000),
	}
	for path, source := range cases {
		start := time.Now()
		if _, err := ForLanguage(DetectLanguage(path)).ParseSource(path, []byte(source)); err != nil {
			t.Fatal(err)
		}
		if took := time.Since(start); took > 8*time.Second {
			t.Errorf("%s took %s", path, took)
		}
	}
}

func symbolNames(result *ParseResult) string {
	names := []string{}
	for _, s := range result.Symbols {
		names = append(names, s.Name)
	}
	return strings.Join(names, " ")
}
