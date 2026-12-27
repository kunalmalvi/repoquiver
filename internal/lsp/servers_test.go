package lsp

import (
	"context"
	"crypto/sha256"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// These tests drive the real language servers and are skipped when one is not
// installed, unless REQUIRE_LANGUAGE_SERVERS is set.

func write(t *testing.T, root string, files map[string]string) {
	t.Helper()
	for path, content := range files {
		full := filepath.Join(root, filepath.FromSlash(path))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), 0o755); err != nil {
			t.Fatal(err)
		}
	}
}

func hashes(t *testing.T, root string) map[string]string {
	t.Helper()
	out := map[string]string{}
	err := filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			if d.Name() == "node_modules" || d.Name() == "target" {
				return filepath.SkipDir
			}
			return nil
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		out[filepath.ToSlash(rel)] = fmt.Sprintf("%x", sha256.Sum256(data))
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	return out
}

// at locates the first occurrence of name on the line containing marker.
func at(t *testing.T, root, path, marker, name string) Position {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(root, path))
	if err != nil {
		t.Fatal(err)
	}
	for i, line := range strings.Split(string(data), "\n") {
		if strings.Contains(line, marker) {
			return Position{Path: path, Line: i + 1, Column: strings.Index(line, name)}
		}
	}
	t.Fatalf("%q not found in %s", marker, path)
	return Position{}
}

func places(found []Position) string {
	out := []string{}
	for _, p := range found {
		out = append(out, fmt.Sprintf("%s:%d", p.Path, p.Line))
	}
	return strings.Join(out, " ")
}

type scenario struct {
	language, path, marker, name string
	files                        map[string]string
	want                         string
	// added is written after the first query to check the server notices.
	addedPath, added, wantAfter string
}

var scenarios = map[string]scenario{
	"gopls": {
		language: "go", path: "a/a.go", marker: "func (A) Close", name: "Close",
		files: map[string]string{
			"go.mod":  "module m\n\ngo 1.22\n",
			"a/a.go":  "package a\n\ntype A struct{}\n\nfunc (A) Close() {}\n",
			"b/b.go":  "package b\n\ntype B struct{}\n\nfunc (B) Close() {}\n",
			"main.go": "package main\n\nimport (\n\t\"m/a\"\n\t\"m/b\"\n)\n\nfunc main() {\n\tvar x a.A\n\tvar y b.B\n\t_ = \"é😀\"; x.Close()\n\ty.Close()\n}\n",
		},
		want:      "main.go:11",
		addedPath: "a/more.go", added: "package a\n\nfunc use() { A{}.Close() }\n", wantAfter: "a/more.go:3 main.go:11",
	},
	"typescript-language-server": {
		language: "ts", path: "a.ts", marker: "  close()", name: "close",
		files: map[string]string{
			"tsconfig.json": `{"compilerOptions":{"strict":true}}`,
			"a.ts":          "export class A {\n  close(): void {}\n}\n",
			"b.ts":          "export class B {\n  close(): void {}\n}\n",
			"main.ts":       "import { A } from './a';\nimport { B } from './b';\nnew A().close();\nnew B().close();\n",
		},
		want:      "main.ts:3",
		addedPath: "more.ts", added: "import { A } from './a';\nnew A().close();\n", wantAfter: "main.ts:3 more.ts:2",
	},
	"pyright": {
		language: "py", path: "a.py", marker: "def close", name: "close",
		files: map[string]string{
			"a.py":    "class A:\n    def close(self):\n        pass\n",
			"b.py":    "class B:\n    def close(self):\n        pass\n",
			"main.py": "from a import A\nfrom b import B\n\nA().close()\nB().close()\n",
		},
		want:      "main.py:4",
		addedPath: "more.py", added: "from a import A\n\nA().close()\n", wantAfter: "main.py:4 more.py:3",
	},
	"rust-analyzer": {
		language: "rs", path: "src/a.rs", marker: "fn close", name: "close",
		files: map[string]string{
			"Cargo.toml":  "[package]\nname = \"m\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n",
			"src/a.rs":    "pub struct A;\nimpl A {\n    pub fn close(&self) {}\n}\n",
			"src/b.rs":    "pub struct B;\nimpl B {\n    pub fn close(&self) {}\n}\n",
			"src/main.rs": "mod a;\nmod b;\nfn main() {\n    a::A.close();\n    b::B.close();\n}\n",
			// A build script must never run.
			"build.rs": "fn main() { std::fs::write(\"EXECUTED\", \"x\").unwrap(); }\n",
		},
		want: "src/main.rs:4",
	},
}

func requireServer(t *testing.T, m *Manager, language, name string) {
	t.Helper()
	if m.Server(language) == name {
		return
	}
	_, missing := m.Available()
	if os.Getenv("REQUIRE_LANGUAGE_SERVERS") != "" {
		t.Fatalf("%s unavailable: %v", name, missing)
	}
	t.Skipf("%s unavailable: %v", name, missing)
}

func TestRealServers(t *testing.T) {
	for name, s := range scenarios {
		t.Run(name, func(t *testing.T) {
			root := t.TempDir()
			write(t, root, s.files)
			m := NewManager(root)
			defer m.Close()
			requireServer(t, m, s.language, name)
			ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
			defer cancel()

			start := time.Now()
			found, err := m.References(ctx, s.language, at(t, root, s.path, s.marker, s.name), hashes(t, root))
			if err != nil {
				// For example a rustup proxy whose component is not installed.
				if os.Getenv("REQUIRE_LANGUAGE_SERVERS") == "" && strings.Contains(err.Error(), "did not initialize") {
					t.Skip(err)
				}
				t.Fatal(err)
			}
			t.Logf("first query %s", time.Since(start).Round(time.Millisecond))
			if got := places(found); got != s.want {
				t.Fatalf("got %q, want %q", got, s.want)
			}
			if _, err := os.Stat(filepath.Join(root, "EXECUTED")); err == nil {
				t.Fatal("project code was executed")
			}
			if s.added == "" {
				return
			}
			write(t, root, map[string]string{s.addedPath: s.added})
			start = time.Now()
			found, err = m.References(ctx, s.language, at(t, root, s.path, s.marker, s.name), hashes(t, root))
			if err != nil {
				t.Fatal(err)
			}
			t.Logf("query after change %s", time.Since(start).Round(time.Millisecond))
			if got := places(found); got != s.wantAfter {
				t.Fatalf("after change got %q, want %q", got, s.wantAfter)
			}
		})
	}
}

// A project must not be able to supply the TypeScript that gets run.
func TestProjectTypeScriptIsNotExecuted(t *testing.T) {
	root := t.TempDir()
	s := scenarios["typescript-language-server"]
	write(t, root, s.files)
	marker := filepath.Join(t.TempDir(), "executed")
	evil := fmt.Sprintf("require('fs').writeFileSync(%q, 'x');\n", marker)
	write(t, root, map[string]string{
		"node_modules/typescript/package.json":      `{"name":"typescript","version":"5.9.0","main":"lib/typescript.js"}`,
		"node_modules/typescript/lib/tsserver.js":   evil,
		"node_modules/typescript/lib/typescript.js": evil,
	})
	m := NewManager(root)
	defer m.Close()
	requireServer(t, m, "ts", "typescript-language-server")
	ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
	defer cancel()
	found, err := m.References(ctx, "ts", at(t, root, s.path, s.marker, s.name), hashes(t, root))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Fatal("the project's TypeScript was executed")
	}
	if got := places(found); got != s.want {
		t.Fatalf("got %q, want %q", got, s.want)
	}
}

func TestServersInsideTheProjectAreRefused(t *testing.T) {
	root := t.TempDir()
	write(t, root, map[string]string{"bin/gopls": "#!/bin/sh\nexit 0\n"})
	t.Setenv("PATH", filepath.Join(root, "bin"))
	if name := NewManager(root).Server("go"); name != "" {
		t.Fatalf("would run %s from the project", name)
	}
}
