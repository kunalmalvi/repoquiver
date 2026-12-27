package parser

import (
	"fmt"
	"strings"
	"testing"
)

// outline renders symbols as name:start-end for compact comparison.
func outline(t *testing.T, p Parser, path, source string) string {
	t.Helper()
	result, err := p.ParseSource(path, []byte(source))
	if err != nil {
		t.Fatal(err)
	}
	out := []string{}
	for _, symbol := range result.Symbols {
		name := symbol.Name
		if symbol.Parent != "" {
			name = symbol.Parent + "." + name
		}
		out = append(out, fmt.Sprintf("%s:%d-%d", name, symbol.Location.Line, symbol.Location.EndLine))
	}
	return strings.Join(out, " ")
}

func TestPythonParserTracksStringsAndBrackets(t *testing.T) {
	source := `class Repo:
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
`
	want := "Repo:1-22 Repo.save:2-7 Repo.query:9-13 Repo.later:15-22 broken:23-24 after:25-26"
	if got := outline(t, NewPythonParser(), "m.py", source); got != want {
		t.Fatalf("got  %s\nwant %s", got, want)
	}
}
