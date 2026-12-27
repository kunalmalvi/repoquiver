package indexer

import (
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/kunalmalvi/repoquiver/internal/graph"
	"github.com/kunalmalvi/repoquiver/internal/storage"
)

func symlink(t *testing.T, target, link string) {
	t.Helper()
	if err := os.Symlink(target, link); err != nil {
		t.Skipf("symlinks are unavailable: %v", err)
	}
}

func TestSymlinksAreNeverIndexed(t *testing.T) {
	outside := t.TempDir()
	writeFile(t, outside, "private.py", "SECRET = 'OUTSIDE-MARKER'\n")
	writeFile(t, outside, "dir/inner.py", "SECRET = 'OUTSIDE-MARKER'\n")

	for _, useGit := range []bool{true, false} {
		root := t.TempDir()
		writeFile(t, root, "app.py", "def main():\n    pass\n")
		writeFile(t, root, ".env", "DB_PASSWORD=ENV-MARKER\n")
		writeFile(t, root, "pkg/real.py", "X = 1\n")
		if useGit {
			if _, err := exec.LookPath("git"); err != nil {
				continue
			}
			for _, args := range [][]string{{"init", "-q"}, {"add", "pkg/real.py"}} {
				cmd := exec.Command("git", args...)
				cmd.Dir = root
				if out, err := cmd.CombinedOutput(); err != nil {
					t.Fatalf("git %v: %v %s", args, err, out)
				}
			}
		}
		symlink(t, filepath.Join(outside, "private.py"), filepath.Join(root, "leak.py"))
		symlink(t, ".env", filepath.Join(root, "settings.py"))
		symlink(t, filepath.Join(outside, "dir"), filepath.Join(root, "linked"))
		// A tracked directory later replaced by a link is still listed by git.
		if err := os.RemoveAll(filepath.Join(root, "pkg")); err != nil {
			t.Fatal(err)
		}
		writeFile(t, outside, "pkg/real.py", "SECRET = 'OUTSIDE-MARKER'\n")
		symlink(t, filepath.Join(outside, "pkg"), filepath.Join(root, "pkg"))

		idx := newTestIndexer(t, root)
		if _, err := idx.Index(""); err != nil {
			t.Fatal(err)
		}
		// The watcher path must apply the same rule.
		if err := idx.UpdateFiles([]string{"leak.py", "settings.py", "linked/inner.py", "pkg/real.py"}); err != nil {
			t.Fatal(err)
		}
		files := idx.Files(0)
		if len(files) != 1 || files[0].Path != "app.py" {
			paths := []string{}
			for _, f := range files {
				paths = append(paths, f.Path)
			}
			t.Fatalf("git=%v: expected only app.py, got %v", useGit, paths)
		}
	}
}

func TestFileReplacedBySymlinkLeavesTheIndex(t *testing.T) {
	root := t.TempDir()
	writeFile(t, root, "a.py", "X = 1\n")
	writeFile(t, root, ".env", "TOKEN=ENV-MARKER\n")
	idx := newTestIndexer(t, root)
	if _, err := idx.Index(""); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(filepath.Join(root, "a.py")); err != nil {
		t.Fatal(err)
	}
	symlink(t, ".env", filepath.Join(root, "a.py"))
	if err := idx.UpdateFiles([]string{"a.py"}); err != nil {
		t.Fatal(err)
	}
	if _, ok := idx.GetFileInfo("a.py"); ok {
		t.Fatal("a symlink must not stay indexed")
	}
}

func TestPersistedEntriesFromAnOlderParserAreParsedAgain(t *testing.T) {
	root := t.TempDir()
	writeFile(t, root, "a.py", "def f():\n    pass\n")
	ageFiles(t, root)
	store := storage.NewMemoryStorage()
	first := New(root, 1, store)
	if _, err := first.Index(""); err != nil {
		t.Fatal(err)
	}
	entry, _ := first.GetFileInfo("a.py")
	_ = first.Close()

	stale := graph.NewGraph()
	entry.ParserVersion, entry.Symbols = 0, nil
	stale.UpsertFile(entry)
	if err := store.SaveGraph(first.Root(), stale); err != nil {
		t.Fatal(err)
	}
	idx := New(root, 1, store)
	t.Cleanup(func() { _ = idx.Close() })
	if _, err := idx.Index(""); err != nil {
		t.Fatal(err)
	}
	if got, _ := idx.GetFileInfo("a.py"); len(got.Symbols) != 1 {
		t.Fatalf("expected the file to be parsed again, got %+v", got.Symbols)
	}
}
