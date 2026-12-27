package monorepo

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
)

func write(t *testing.T, root, rel, content string) {
	t.Helper()
	full := filepath.Join(root, filepath.FromSlash(rel))
	if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestWorkspacesStayInsideTheProject(t *testing.T) {
	parent := t.TempDir()
	root := filepath.Join(parent, "repo")
	write(t, parent, "sibling/package.json", "{}")
	write(t, root, "packages/a/package.json", "{}")
	write(t, root, "package.json", `{"workspaces":["../*","packages/*","*/../../*"]}`)
	want := []string{filepath.Join(root, "packages", "a")}
	if err := os.Symlink(filepath.Join(parent, "sibling"), filepath.Join(root, "packages", "linked")); err != nil {
		t.Logf("symlinks unavailable: %v", err)
	}
	found := NewMonorepoDetector().DetectProject(root, Indicators)
	if found == nil || !slices.Equal(found.Modules, want) {
		t.Fatalf("workspaces = %+v, want %v", found, want)
	}
}

func TestPrimaryLanguageFollowsTheSourceFiles(t *testing.T) {
	for name, tc := range map[string]struct {
		files []string
		want  string
	}{
		"go with tooling":  {[]string{"a.go", "b.go", "web/x.js"}, "go"},
		"js with a helper": {[]string{"a.ts", "b.ts", "tool/x.go"}, "javascript"},
		"no sources":       {nil, "go"},
		"dependencies":     {[]string{"a.go", "node_modules/a.js", "node_modules/b.js"}, "go"},
	} {
		t.Run(name, func(t *testing.T) {
			root := t.TempDir()
			write(t, root, "go.mod", "module x\n")
			write(t, root, "package.json", "{}")
			for _, file := range tc.files {
				write(t, root, file, "x")
			}
			detector := NewMonorepoDetector()
			// The order of a caller's list must not change the answer.
			for _, indicators := range [][]string{Indicators, {"package.json", "go.mod"}} {
				if got := detector.DetectProject(root, indicators); got.Type != tc.want {
					t.Fatalf("%v: type = %s, want %s", indicators, got.Type, tc.want)
				}
			}
			projects, err := detector.Detect(root)
			if err != nil || projects[0].Type != tc.want {
				t.Fatalf("detect: %+v %v", projects, err)
			}
		})
	}
}
