package parser

import "testing"

func TestJSParserIgnoresBracesAndQuotesInRegexLiterals(t *testing.T) {
	source := `export class Esc {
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
`
	want := "Esc:1-11 Esc.quote:2-4 Esc.html:5-7 Esc.second:8-10 afterClass:12-14"
	if got := outline(t, NewJSParser(), "q.ts", source); got != want {
		t.Fatalf("got  %s\nwant %s", got, want)
	}
}

func TestRustParserHandlesLifetimesAndNestedGenerics(t *testing.T) {
	source := `impl<'a> Parser<'a> {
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
`
	want := "Parser.name:2-4 Parser.second:6-8 free_after:11-11 Wrapper.wrapped:14-14 Holder.fmt:18-19"
	if got := outline(t, NewRustParser(), "r.rs", source); got != want {
		t.Fatalf("got  %s\nwant %s", got, want)
	}
}
