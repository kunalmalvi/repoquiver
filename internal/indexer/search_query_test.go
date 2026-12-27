package indexer

import (
	"strings"
	"testing"
)

func TestSearchIgnoresPunctuationAndFallsBackFromGlobs(t *testing.T) {
	root := t.TempDir()
	writeFile(t, root, "limiter.go", "package x\n\n// Limiter throttles.\ntype Limiter struct{}\n")
	writeFile(t, root, "idx.go", "package x\n\nfunc get(m map[string]int, items []int) int { return m[\"a\"] + items[0] }\n")
	idx := newTestIndexer(t, root)
	if _, err := idx.Index(""); err != nil {
		t.Fatal(err)
	}
	for query, want := range map[string]string{
		"limiter.": "limiter.go", "Limiter.": "limiter.go", "-limiter-": "limiter.go",
		"map[string]": "idx.go", "items[0]": "idx.go",
	} {
		results := idx.Search(SearchOptions{Query: query})
		if len(results) == 0 || results[0].FilePath != want {
			t.Errorf("Search(%q) = %+v, want %s first", query, results, want)
		}
	}
	if results := idx.Search(SearchOptions{Query: "*.go"}); len(results) != 2 || results[0].Match != "file pattern match" {
		t.Fatalf("a glob that matches files must stay a glob: %+v", results)
	}
}

func TestSearchListsExactQueryLinesFirst(t *testing.T) {
	root := t.TempDir()
	filler := strings.Repeat("// check the request\n", 5)
	writeFile(t, root, "guard.go", "package x\n\n"+filler+"func f() { checkRequest() }\n")
	idx := newTestIndexer(t, root)
	if _, err := idx.Index(""); err != nil {
		t.Fatal(err)
	}
	results := idx.Search(SearchOptions{Query: "checkRequest"})
	if len(results) != 1 || len(results[0].Lines) == 0 || !strings.Contains(results[0].Lines[0].Text, "checkRequest()") {
		t.Fatalf("expected the checkRequest line first, got %+v", results)
	}
}
