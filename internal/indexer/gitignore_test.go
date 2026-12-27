package indexer

import (
	"strings"
	"testing"
)

func TestNonGitProjectHonorsGitignore(t *testing.T) {
	root := t.TempDir()
	writeFile(t, root, ".gitignore", "# local\nsecret_local.py\ngenerated/\n*.log.js\n/only_root.py\ndocs/**/draft.py\n*.tmp.py\n!keep.tmp.py\n")
	writeFile(t, root, "sub/.gitignore", "local.py\n!secret_local.py\n")
	for _, rel := range []string{
		"app.py", "secret_local.py", "generated/big.py", "a/generated/big.py", "bundle.log.js",
		"only_root.py", "a/only_root.py", "docs/draft.py", "docs/x/y/draft.py", "x.tmp.py", "keep.tmp.py",
		"sub/local.py", "local.py", "sub/secret_local.py",
	} {
		writeFile(t, root, rel, "x = 1\n")
	}
	idx := newTestIndexer(t, root)
	if idx.gitRepo {
		t.Skip("temporary directory is inside a git repository")
	}
	want := "a/only_root.py app.py keep.tmp.py local.py sub/secret_local.py"
	indexed := func() string {
		paths := []string{}
		for _, file := range idx.Files(0) {
			paths = append(paths, file.Path)
		}
		return strings.Join(paths, " ")
	}
	if _, err := idx.Index(""); err != nil {
		t.Fatal(err)
	}
	if got := indexed(); got != want {
		t.Fatalf("indexed %q, want %q", got, want)
	}
	if err := idx.UpdateFiles([]string{"secret_local.py", "generated/big.py", "sub/local.py"}); err != nil {
		t.Fatal(err)
	}
	if _, err := idx.Index("generated"); err != nil {
		t.Fatal(err)
	}
	if got := indexed(); got != want {
		t.Fatalf("after incremental updates indexed %q, want %q", got, want)
	}
}
