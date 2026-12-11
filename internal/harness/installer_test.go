package harness

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestAutoDetectAndNonDestructiveInstall(t *testing.T) {
	root := t.TempDir()
	home := t.TempDir()

	// Pre-populate existing user files to confirm non-destructive merging
	if err := os.WriteFile(filepath.Join(root, "CLAUDE.md"), []byte("# My Team Rules\nKeep commits atomic.\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, ".mcp.json"), []byte(`{"mcpServers":{"other":{"command":"echo"}}}`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(home, ".cursor"), 0o755); err != nil {
		t.Fatal(err)
	}

	res, err := Install(Options{
		ProjectRoot: root,
		Harness:     "auto",
		Transport:   "stdio-go",
		HomeDir:     home,
	})
	if err != nil {
		t.Fatalf("Install failed: %v", err)
	}
	if len(res.WrittenFiles) < 4 {
		t.Fatalf("expected claude + cursor + universal files written, got %v", res.WrittenFiles)
	}

	claudeMD, err := os.ReadFile(filepath.Join(root, "CLAUDE.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(claudeMD), "# My Team Rules") || !strings.Contains(string(claudeMD), "sync_after_edit") {
		t.Fatalf("CLAUDE.md merge failed:\n%s", string(claudeMD))
	}

	mcpJSON, err := os.ReadFile(filepath.Join(root, ".mcp.json"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(mcpJSON), `"other"`) || !strings.Contains(string(mcpJSON), `"repoquiver"`) {
		t.Fatalf(".mcp.json merge failed:\n%s", string(mcpJSON))
	}

	installed := Installed(root)
	if len(installed) < 2 {
		t.Fatalf("expected installed harnesses >= 2, got %v", installed)
	}

	// Uninstall must remove RepoQuiver entries while preserving user-authored rules and other MCP servers.
	unres, err := Uninstall(Options{ProjectRoot: root})
	if err != nil {
		t.Fatalf("Uninstall failed: %v", err)
	}
	if len(unres.CleanedFiles) == 0 && len(unres.RemovedFiles) == 0 {
		t.Fatalf("expected files cleaned or removed, got %+v", unres)
	}
	afterClaude, err := os.ReadFile(filepath.Join(root, "CLAUDE.md"))
	if err != nil {
		t.Fatalf("CLAUDE.md should still exist with user content: %v", err)
	}
	if !strings.Contains(string(afterClaude), "# My Team Rules") || strings.Contains(string(afterClaude), "REPOQUIVER:AUTO:START") {
		t.Fatalf("CLAUDE.md uninstall did not cleanly strip RepoQuiver block:\n%s", string(afterClaude))
	}
	afterMCP, err := os.ReadFile(filepath.Join(root, ".mcp.json"))
	if err != nil {
		t.Fatalf(".mcp.json should still exist with other server: %v", err)
	}
	if !strings.Contains(string(afterMCP), `"other"`) || strings.Contains(string(afterMCP), `"repoquiver"`) {
		t.Fatalf(".mcp.json uninstall did not cleanly remove only repoquiver:\n%s", string(afterMCP))
	}
}

func TestDryRunDoesNotWriteFiles(t *testing.T) {
	root := t.TempDir()
	res, err := Install(Options{
		ProjectRoot: root,
		Harness:     "universal",
		DryRun:      true,
	})
	if err != nil {
		t.Fatalf("DryRun Install failed: %v", err)
	}
	if !res.DryRun || len(res.WrittenFiles) == 0 {
		t.Fatalf("expected DryRun preview files, got %+v", res)
	}
	if _, err := os.Stat(filepath.Join(root, "AGENTS.md")); !os.IsNotExist(err) {
		t.Fatalf("DryRun must not write AGENTS.md")
	}
}
