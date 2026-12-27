package indexer

import (
	"fmt"
	"strings"
	"testing"
)

func TestFindReferencesSeesInterpolationsRegexesAndLifetimes(t *testing.T) {
	root := t.TempDir()
	writeFile(t, root, "a.ts", "export function formatName(u) { return u }\n")
	writeFile(t, root, "b.ts", "import {formatName} from './a'\n"+
		"export const g = (u) => `hello ${formatName(u)}`\n"+
		"export const h = (s) => s.replace(/'/g, '') + formatName(s)\n"+
		"export const i = (u) => `a ${u ? `b ${formatName(u)}` : ''}\n"+
		"  formatName in template text\n"+
		"  ${ {k: formatName(u)}.k }`\n"+
		"export const j = 'formatName(1)' // formatName(2)\n")
	writeFile(t, root, "lib.rs", "pub struct Config;\npub fn take<'a>(c: &'a Config) -> u8 { 0 }\n"+
		"fn f(x: &'static str, c: Config) {}\nfn g() { let q = '\"'; let s = r#\"Config \"quoted\" \"#; Config; }\n")
	writeFile(t, root, "p.py", "def compute(x):\n    \"\"\"\n    compute the thing: compute(1)\n    \"\"\"\n    return x\n"+
		"print(f\"{compute(2)}\")\ns = '''\ncompute(3)\n'''\nprint(rf'{{compute}} {compute(4)!r}')\n")
	idx := newTestIndexer(t, root)
	if _, err := idx.Index(""); err != nil {
		t.Fatal(err)
	}
	for symbol, want := range map[string]string{
		"formatName": "b.ts:1 b.ts:2 b.ts:3 b.ts:4 b.ts:6",
		"Config":     "lib.rs:2 lib.rs:3 lib.rs:4",
		"compute":    "p.py:6 p.py:10",
	} {
		lines := []string{}
		for _, hit := range idx.FindReferences(ReferenceOptions{Symbol: symbol}).References {
			lines = append(lines, fmt.Sprintf("%s:%d", hit.FilePath, hit.Line))
		}
		if got := strings.Join(lines, " "); got != want {
			t.Errorf("%s: references %q, want %q", symbol, got, want)
		}
	}
}
