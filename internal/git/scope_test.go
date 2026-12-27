package git

import (
	"bytes"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

func TestDiffAndBlameHideSecretFiles(t *testing.T) {
	repo := newTestRepo(t)
	repo.write(".env", "TOKEN=rootsecret\n")
	repo.write("certs/server.key", "PRIVATEKEY-one\n")
	repo.write("app.go", "package app\n")
	repo.write("conf", "plain file\n")
	root := repo.commit("root")
	analyzer, err := NewGitAnalyzer(repo.root)
	if err != nil {
		t.Fatal(err)
	}
	check := func(label, from, to string, paths ...string) {
		t.Helper()
		diff, err := analyzer.GetDiff(from, to, paths...)
		if err != nil {
			t.Fatalf("%s: %v", label, err)
		}
		for _, leak := range []string{"rootsecret", "newsecret", "PRIVATEKEY", "dirsecret"} {
			if strings.Contains(diff, leak) {
				t.Fatalf("%s leaked %s:\n%s", label, leak, diff)
			}
		}
		if len(paths) == 0 && !strings.Contains(diff, "app.go") {
			t.Fatalf("%s must keep ordinary files:\n%s", label, diff)
		}
	}
	check("root commit", "", "")

	repo.write(".env", "TOKEN=newsecret\n")
	repo.write("certs/server.key", "PRIVATEKEY-two\n")
	repo.write("app.go", "package app\n\nvar X = 1\n")
	// "conf" turns into a directory holding a secret: naming "conf" in a
	// pathspec must not match it.
	if err := os.Remove(filepath.Join(repo.root, "conf")); err != nil {
		t.Fatal(err)
	}
	repo.write("conf/.env", "TOKEN=dirsecret\n")
	repo.git("add", "-A")
	check("worktree", "", WorkingTree)
	second := repo.commit("second")
	check("last commit", "", "")
	check("range", root, second)
	check("directory path", root, second, "certs")

	// Pathspec magic is taken literally.
	if diff, err := analyzer.GetDiff(root, second, ":(top).env"); err != nil || diff != "" {
		t.Fatalf("magic pathspec: %q %v", diff, err)
	}
	for _, secret := range []string{".env", "certs/server.key", "certs/../.env"} {
		if _, err := analyzer.GetDiff("", "", secret); err == nil {
			t.Fatalf("diff of %s must be refused", secret)
		}
		if _, err := analyzer.GetBlame(secret); err == nil {
			t.Fatalf("blame of %s must be refused", secret)
		}
		if lines, err := analyzer.GetBlameLines(secret, 0, 0); err == nil {
			t.Fatalf("blame lines of %s must be refused: %+v", secret, lines)
		}
	}
}

func TestProjectInSubdirectorySeesOnlyItself(t *testing.T) {
	repo := newTestRepo(t)
	repo.write("outside.go", "package outside\n")
	repo.write("app/main.go", "package main\n")
	repo.commit("both")
	repo.write("outside.go", "package outside\n\nconst Neighbour = 1\n")
	repo.commit("outside only")
	repo.write("app/main.go", "package main\n\nfunc main() {}\n")
	repo.write("app/new file.go", "package main\n")
	repo.write("outside.go", "package outside\n\nconst Neighbour = 2\n")
	repo.write("outside-new.go", "package outside\n")

	analyzer, err := NewGitAnalyzer(filepath.Join(repo.root, "app"))
	if err != nil {
		t.Fatal(err)
	}
	status, err := analyzer.GetStatus()
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(status.Modified, []string{"main.go"}) || !slices.Equal(status.Untracked, []string{"new file.go"}) {
		t.Fatalf("status must be project-relative and project-only: %+v", status)
	}
	short, err := analyzer.GetCurrentChanges()
	if err != nil || strings.Contains(short, "outside") || strings.Contains(short, "app/") {
		t.Fatalf("short status: %q %v", short, err)
	}
	diff, err := analyzer.GetDiff("HEAD", WorkingTree)
	if err != nil || strings.Contains(diff, "Neighbour") {
		t.Fatalf("diff: %v\n%s", err, diff)
	}
	hunks, err := analyzer.GetChangedHunks("", "")
	if err != nil || len(hunks) != 1 || hunks[0].Path != "main.go" {
		t.Fatalf("hunks: %+v %v", hunks, err)
	}
	commits, err := analyzer.GetCommits(10)
	if err != nil || len(commits) != 1 || commits[0].Message != "both" {
		t.Fatalf("commits: %+v %v", commits, err)
	}
	if found, err := analyzer.SearchCommits("outside", 10); err != nil || len(found) != 0 {
		t.Fatalf("search: %+v %v", found, err)
	}
	coChanged, err := analyzer.GetCoChangedFiles("main.go", 10, 10)
	if err != nil || len(coChanged) != 0 {
		t.Fatalf("co-changed files must stay in the project: %+v %v", coChanged, err)
	}
	churn, err := analyzer.GetFileChurn(30, 10)
	if err != nil || len(churn) != 1 || churn[0].Path != "main.go" {
		t.Fatalf("churn: %+v %v", churn, err)
	}
	changed, err := analyzer.GetChangedFiles(commits[0].Hash)
	if err != nil || len(changed) != 1 || changed[0].File != "main.go" {
		t.Fatalf("changed files: %+v %v", changed, err)
	}
}

func TestUnusualFileNamesAreReported(t *testing.T) {
	repo := newTestRepo(t)
	names := []string{"café.go", "日本/ファイル.go"}
	if os.PathSeparator == '/' {
		names = append(names, "a -> b.go", `say "hi".go`) // invalid on Windows
	}
	for _, name := range names {
		repo.write(name, "package x\n")
	}
	repo.commit("add")
	for _, name := range names {
		repo.write(name, "package x\n\nvar Y = 1\n")
	}
	analyzer, err := NewGitAnalyzer(repo.root)
	if err != nil {
		t.Fatal(err)
	}
	status, err := analyzer.GetStatus()
	if err != nil {
		t.Fatal(err)
	}
	hunks, err := analyzer.GetChangedHunks("", "")
	if err != nil {
		t.Fatal(err)
	}
	var diffed []string
	for _, hunk := range hunks {
		diffed = append(diffed, hunk.Path)
	}
	slices.Sort(names)
	slices.Sort(diffed)
	slices.Sort(status.Modified)
	if !slices.Equal(status.Modified, names) || !slices.Equal(diffed, names) {
		t.Fatalf("status %q, diff %q, want %q", status.Modified, diffed, names)
	}
}

func TestStatusDoesNotRewriteTheIndex(t *testing.T) {
	repo := newTestRepo(t)
	repo.write("a.go", "package a\n")
	repo.commit("add")
	// New timestamps with the same content make git want to refresh the index.
	later := time.Now().Add(time.Hour)
	if err := os.Chtimes(filepath.Join(repo.root, "a.go"), later, later); err != nil {
		t.Fatal(err)
	}
	index := filepath.Join(repo.root, ".git", "index")
	before, err := os.ReadFile(index)
	if err != nil {
		t.Fatal(err)
	}
	analyzer, err := NewGitAnalyzer(repo.root)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := analyzer.GetStatus(); err != nil {
		t.Fatal(err)
	}
	if _, err := analyzer.GetDiff("HEAD", WorkingTree); err != nil {
		t.Fatal(err)
	}
	after, err := os.ReadFile(index)
	if err != nil || !bytes.Equal(before, after) {
		t.Fatalf("the index was rewritten (err %v)", err)
	}
}
