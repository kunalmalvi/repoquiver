package datadir

import (
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestEnsureRefusesSymlinksOutsideTheProject(t *testing.T) {
	for name, link := range map[string]struct{ at, sub string }{
		"data directory": {Name, "sessions"},
		"subdirectory":   {Name + "/index", "index"},
		"file inside":    {Name + "/index/MANIFEST", "index"},
		"legacy folder":  {LegacyNames[0], "sessions"},
	} {
		t.Run(name, func(t *testing.T) {
			root, outside := t.TempDir(), t.TempDir()
			path := filepath.Join(root, filepath.FromSlash(link.at))
			if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
				t.Fatal(err)
			}
			if err := os.Symlink(outside, path); err != nil {
				t.Skipf("symlinks unavailable: %v", err)
			}
			if _, err := Ensure(root, link.sub); err == nil {
				t.Fatal("expected a refusal")
			}
			if entries, err := os.ReadDir(outside); err != nil || len(entries) != 0 {
				t.Fatalf("nothing may be written outside the project: %v %v", entries, err)
			}
		})
	}
}

func TestEnsureDoesNotWriteThroughAGitignoreLink(t *testing.T) {
	root := t.TempDir()
	victim := filepath.Join(t.TempDir(), "victim")
	if err := os.Mkdir(filepath.Join(root, Name), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(victim, filepath.Join(root, Name, ".gitignore")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if _, err := Ensure(root); err == nil {
		t.Fatal("expected a refusal")
	}
	if _, err := os.Stat(victim); !os.IsNotExist(err) {
		t.Fatalf("a dangling .gitignore link must not create its target: %v", err)
	}
}

func TestLockExcludesOtherHolders(t *testing.T) {
	path := filepath.Join(t.TempDir(), "lock")
	release, err := Lock(path)
	if err != nil {
		t.Fatal(err)
	}
	acquired := make(chan func())
	go func() {
		second, err := Lock(path)
		if err != nil {
			t.Error(err)
			second = func() {}
		}
		acquired <- second
	}()
	select {
	case second := <-acquired:
		second()
		t.Fatal("the lock was granted twice")
	case <-time.After(100 * time.Millisecond):
	}
	release()
	(<-acquired)()
}
