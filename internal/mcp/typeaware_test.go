package mcp

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/kunalmalvi/repoquiver/internal/config"
)

// The find_references tool with a real gopls behind it.
func TestTypeAwareReferencesEndToEnd(t *testing.T) {
	if _, err := exec.LookPath("gopls"); err != nil {
		if os.Getenv("REQUIRE_LANGUAGE_SERVERS") != "" {
			t.Fatal(err)
		}
		t.Skip("gopls is not installed")
	}
	root := t.TempDir()
	writeProjectFile(t, root, "go.mod", "module example.com/app\n\ngo 1.22\n")
	writeProjectFile(t, root, "a/a.go", "package a\n\ntype A struct{}\n\nfunc (A) Close() {}\n")
	writeProjectFile(t, root, "b/b.go", "package b\n\ntype B struct{}\n\nfunc (B) Close() {}\n")
	writeProjectFile(t, root, "main.go", "package main\n\nimport (\n\t\"example.com/app/a\"\n\t\"example.com/app/b\"\n)\n\nfunc main() {\n\ta.A{}.Close()\n\tb.B{}.Close()\n}\n")
	cfg := &config.Config{ProjectPath: root, Workers: 2, HistoryDir: filepath.Join(t.TempDir(), "history"), LSP: true}
	if err := Initialize(cfg); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := Close(); err != nil {
			t.Errorf("close: %v", err)
		}
	})

	text, isError := call(t, handleFindReferences, map[string]interface{}{"symbol": "A.Close"})
	if isError || !strings.Contains(text, "Type-aware results from gopls.") ||
		!strings.Contains(text, "main.go:9 ") || !strings.Contains(text, "Matched by name only") {
		t.Fatalf("A.Close:\n%s", text)
	}
	text, _ = call(t, handleFindReferences, map[string]interface{}{"symbol": "Close"})
	if !strings.Contains(text, "-> A.Close") || !strings.Contains(text, "-> B.Close") {
		t.Fatalf("Close:\n%s", text)
	}
}
