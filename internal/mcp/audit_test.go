package mcp

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/kunalmalvi/repoquiver/internal/config"
)

func TestLinksToSecretFilesAreNotRead(t *testing.T) {
	root := setupProject(t)
	writeProjectFile(t, root, ".env", "password = \"hunter2secret\"\n")
	if err := os.Symlink(".env", filepath.Join(root, "conf.txt")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	for name, handler := range map[string]func() (string, bool){
		"detect_patterns": func() (string, bool) {
			return call(t, handleDetectPatterns, map[string]interface{}{"file_path": "conf.txt"})
		},
		"analyze_code": func() (string, bool) {
			return call(t, handleAnalyzeCode, map[string]interface{}{"file_path": "conf.txt"})
		},
		"get_code_summary": func() (string, bool) {
			return call(t, handleGetCodeSummary, map[string]interface{}{"file_path": "conf.txt"})
		},
	} {
		if text, isErr := handler(); !isErr || strings.Contains(text, "hunter2secret") {
			t.Fatalf("%s followed a link to a secret: %s", name, text)
		}
	}
}

// The project is a subdirectory of the repository and the changed file has a
// non-ASCII name: both used to make these tools report nothing.
func TestChangesAreReportedInASubdirectoryProject(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	repo := t.TempDir()
	git := func(args ...string) {
		t.Helper()
		cmd := exec.Command("git", append([]string{"-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"}, args...)...)
		cmd.Dir = repo
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
	}
	git("init", "-q")
	writeProjectFile(t, repo, "app/go.mod", "module example.com/app\n\ngo 1.23\n")
	writeProjectFile(t, repo, "app/café.go", "package app\n")
	writeProjectFile(t, repo, "outside.go", "package outside\n")
	git("add", "-A")
	git("commit", "-q", "-m", "add")
	writeProjectFile(t, repo, "app/café.go", "package app\n\nimport \"crypto/tls\"\n\nvar TLS = &tls.Config{InsecureSkipVerify: true}\n")
	writeProjectFile(t, repo, "outside.go", "package outside\n\nvar Changed = 1\n")

	cfg := &config.Config{ProjectPath: filepath.Join(repo, "app"), Workers: 2, HistoryDir: filepath.Join(t.TempDir(), "history")}
	if err := Initialize(cfg); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = Close() })

	text, isErr := call(t, handleReviewChanges, nil)
	if isErr || !strings.Contains(text, "café.go") || strings.Contains(text, "outside.go") {
		t.Fatalf("review_changes: %s", text)
	}
	text, isErr = call(t, handleSyncAfterEdit, map[string]interface{}{"record_memory": false})
	if isErr || !strings.Contains(text, "Touched files (1): café.go") || strings.Contains(text, "Heuristic alerts in touched files: 0") {
		t.Fatalf("sync_after_edit: %s", text)
	}
}

func TestProjectInfoAgreesWithMonorepoDetection(t *testing.T) {
	root := setupProject(t)
	writeProjectFile(t, root, "package.json", "{}")
	info, _ := call(t, handleGetProjectInfo, map[string]interface{}{"path": "."})
	detected, _ := call(t, handleDetectMonorepo, nil)
	if !strings.Contains(info, "Type: go") || !strings.Contains(detected, "Type: go") {
		t.Fatalf("get_project_info: %s\ndetect_monorepo: %s", info, detected)
	}
}
