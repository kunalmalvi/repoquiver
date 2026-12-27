package watcher

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/fsnotify/fsnotify"
	"github.com/kunalmalvi/repoquiver/internal/indexer"
	"github.com/kunalmalvi/repoquiver/internal/storage"
)

func TestWatcherDoesNotIndexSymlinks(t *testing.T) {
	root := t.TempDir()
	outside := filepath.Join(t.TempDir(), "outside.go")
	for path, content := range map[string]string{
		outside:                          "package outside\n",
		filepath.Join(root, "swap.go"):   "package main\n",
		filepath.Join(root, ".env"):      "TOKEN=x\n",
		filepath.Join(root, "normal.go"): "package main\n",
	} {
		if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	idx := indexer.New(root, 2, storage.NewMemoryStorage())
	defer func() { _ = idx.Close() }()
	if _, err := idx.Index(""); err != nil {
		t.Fatal(err)
	}
	watch, err := NewFileWatcher(idx)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = watch.Close() }()

	for name, target := range map[string]string{"env.go": filepath.Join(root, ".env"), "out.go": outside} {
		link := filepath.Join(root, name)
		if err := os.Symlink(target, link); err != nil {
			t.Skipf("symlinks unavailable: %v", err)
		}
		watch.OnChange(fsnotify.Event{Name: link, Op: fsnotify.Create})
		if _, ok := idx.GetFileInfo(link); ok {
			t.Fatalf("%s must not be indexed", name)
		}
	}

	// An indexed file replaced by a link leaves the index.
	swapped := filepath.Join(root, "swap.go")
	if err := os.Remove(swapped); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, swapped); err != nil {
		t.Fatal(err)
	}
	watch.OnChange(fsnotify.Event{Name: swapped, Op: fsnotify.Create})
	if _, ok := idx.GetFileInfo(swapped); ok {
		t.Fatal("a file replaced by a link must leave the index")
	}
}
