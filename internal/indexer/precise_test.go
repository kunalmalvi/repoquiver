package indexer

import (
	"context"
	"errors"
	"strconv"
	"strings"
	"testing"

	"github.com/kunalmalvi/repoquiver/internal/lsp"
)

// fakeProvider answers Go queries from a table keyed by the definition's file.
type fakeProvider struct {
	answers map[string][]lsp.Position
	err     error
}

func (f fakeProvider) Server(language string) (string, error) {
	switch language {
	case "go":
		return "gopls", nil
	case "py":
		return "", errors.New("pyright is unavailable: not installed")
	}
	return "", nil
}

func (f fakeProvider) References(_ context.Context, _ string, at lsp.Position, _ map[string]string) ([]lsp.Position, error) {
	return f.answers[at.Path], f.err
}

func preciseProject(t *testing.T) *Indexer {
	t.Helper()
	root := t.TempDir()
	for name, content := range map[string]string{
		"a.go":   "package m\n\ntype A struct{}\n\nfunc (A) Close() {}\n",
		"b.go":   "package m\n\ntype B struct{}\n\nfunc (B) Close() {}\n",
		"use.go": "package m\n\nfunc use(a A, b B) {\n\ta.Close()\n\tb.Close()\n}\n",
		"web.py": "def run(x):\n    x.Close()\n",
	} {
		writeFile(t, root, name, content)
	}
	index := newTestIndexer(t, root)
	if _, err := index.Index(""); err != nil {
		t.Fatal(err)
	}
	return index
}

func places(hits []ReferenceHit) string {
	out := []string{}
	for _, h := range hits {
		entry := h.FilePath + ":" + strconv.Itoa(h.Line)
		if h.Target != "" {
			entry += "=" + h.Target
		}
		out = append(out, entry)
	}
	return strings.Join(out, " ")
}

func TestTypeAwareReferencesSeparateSameNamedMethods(t *testing.T) {
	index := preciseProject(t)
	index.SetReferenceProvider(fakeProvider{answers: map[string][]lsp.Position{
		"a.go": {{Path: "use.go", Line: 4, Column: 3}},
		"b.go": {{Path: "use.go", Line: 5, Column: 3}},
	}})

	one := index.FindReferences(ReferenceOptions{Symbol: "A.Close"})
	// Python has no server here, so its name match stays.
	if got := places(one.References); got != "use.go:4 web.py:2" {
		t.Fatalf("A.Close: %s", got)
	}
	if strings.Join(one.Engines, ",") != "gopls" || one.References[0].Kind != "call" || one.References[0].EnclosingSymbol != "use" {
		t.Fatalf("metadata: %v %+v", one.Engines, one.References[0])
	}

	// The server's answer does not include b.Close(); it stays visible, apart.
	if got := places(one.Unconfirmed); got != "use.go:5" || one.UnconfirmedTotal != 1 {
		t.Fatalf("unconfirmed: %s (%d)", got, one.UnconfirmedTotal)
	}
	if !strings.Contains(strings.Join(one.Notes, " "), "pyright is unavailable") {
		t.Fatalf("notes: %v", one.Notes)
	}

	both := index.FindReferences(ReferenceOptions{Symbol: "Close"})
	if got := places(both.References); got != "use.go:4=A.Close use.go:5=B.Close web.py:2" {
		t.Fatalf("Close: %s", got)
	}
}

func TestDeclaredColumnSkipsTheReceiver(t *testing.T) {
	cases := map[string]int{
		"func (e *Error) Error() string":   16,
		"func (s *Set[T]) Set(v T)":        17,
		"func Map[T any](x T)":             5,
		"class Error(Error):":              6,
		"pub fn new<T>(value: T) -> new {": 7,
	}
	for line, want := range cases {
		name := line[want:]
		name = name[:strings.IndexAny(name, "([<")]
		if got := declaredColumn(line, name); got != want {
			t.Errorf("%q: %d, want %d", line, got, want)
		}
	}
}

func TestNameMatchesStayWhenTheServerCannotAnswer(t *testing.T) {
	index := preciseProject(t)
	for name, provider := range map[string]fakeProvider{
		"could not answer": {err: errors.New("boom")},
		"found no usages":  {},
	} {
		index.SetReferenceProvider(provider)
		result := index.FindReferences(ReferenceOptions{Symbol: "A.Close"})
		// By name alone, the other definition of Close shows up too.
		if got := places(result.References); got != "b.go:5 use.go:4 use.go:5 web.py:2" {
			t.Fatalf("%s: %s", name, got)
		}
		if len(result.Engines) != 0 || !strings.Contains(strings.Join(result.Notes, " "), name) {
			t.Fatalf("%s: %v %v", name, result.Engines, result.Notes)
		}
	}
}
