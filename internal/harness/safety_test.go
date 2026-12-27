package harness

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
)

func put(t *testing.T, root, rel, content string) {
	t.Helper()
	full := filepath.Join(root, filepath.FromSlash(rel))
	if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

func get(t *testing.T, root, rel string) string {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(root, filepath.FromSlash(rel)))
	if err != nil {
		t.Fatal(err)
	}
	return string(data)
}

// snapshot records every file and link below root.
func snapshot(t *testing.T, root string) map[string]string {
	t.Helper()
	files := map[string]string{}
	err := filepath.WalkDir(root, func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		if entry.Type()&os.ModeSymlink != 0 {
			target, err := os.Readlink(path)
			files[path] = "-> " + target
			return err
		}
		data, err := os.ReadFile(path)
		files[path] = string(data)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return files
}

func sameFiles(t *testing.T, before, after map[string]string) {
	t.Helper()
	if len(before) != len(after) {
		t.Fatalf("files were added or removed:\nbefore %v\nafter  %v", before, after)
	}
	for path, content := range before {
		if after[path] != content {
			t.Fatalf("%s changed to %q", path, after[path])
		}
	}
}

func install(root, harness string) (*InstallResult, error) {
	return Install(Options{ProjectRoot: root, Harness: harness, HomeDir: root})
}

func TestUnparsableConfigAbortsWithoutChanges(t *testing.T) {
	for name, tc := range map[string]struct{ rel, content string }{
		"comment":            {".vscode/mcp.json", "{\n  // mine\n  \"servers\": {}\n}\n"},
		"trailing comma":     {".claude/settings.json", `{"permissions": {"allow": [],},}`},
		"trailing data":      {".mcp.json", `{"mcpServers":{}} {"more":1}`},
		"null":               {".mcp.json", "null"},
		"array":              {".cursor/mcp.json", `[1]`},
		"servers not object": {".windsurf/mcp.json", `{"mcpServers": []}`},
		"hooks not object":   {".claude/settings.json", `{"hooks": "off"}`},
		"hook list":          {".claude/settings.json", `{"hooks": {"PostToolUse": {}}}`},
	} {
		t.Run(name, func(t *testing.T) {
			root := t.TempDir()
			put(t, root, "CLAUDE.md", "# Mine\n")
			put(t, root, tc.rel, tc.content)
			before := snapshot(t, root)
			for _, dryRun := range []bool{true, false} {
				_, err := Install(Options{ProjectRoot: root, Harness: "all", DryRun: dryRun})
				if err == nil || !strings.Contains(err.Error(), tc.rel) {
					t.Fatalf("expected an error naming %s, got %v", tc.rel, err)
				}
				sameFiles(t, before, snapshot(t, root))
			}
		})
	}
}

func TestFileWhereADirectoryIsNeeded(t *testing.T) {
	root := t.TempDir()
	put(t, root, ".claude", "a file, not a directory\n")
	before := snapshot(t, root)
	if _, err := install(root, "claude"); err == nil {
		t.Fatal("expected an error")
	}
	sameFiles(t, before, snapshot(t, root))
	if _, err := Uninstall(Options{ProjectRoot: root}); err != nil {
		t.Fatalf("uninstall has nothing to do there: %v", err)
	}
}

func TestUninstallAbortsOnUnparsableConfigThatMentionsUs(t *testing.T) {
	root := t.TempDir()
	if _, err := install(root, "all"); err != nil {
		t.Fatal(err)
	}
	put(t, root, ".vscode/mcp.json", "{ // c\n\"servers\":{\"repoquiver\":{}}}")
	before := snapshot(t, root)
	if _, err := Uninstall(Options{ProjectRoot: root}); err == nil {
		t.Fatal("expected an error")
	}
	sameFiles(t, before, snapshot(t, root))
}

func TestMergeKeepsBOMFilesNumbersAndMode(t *testing.T) {
	root := t.TempDir()
	put(t, root, ".mcp.json", "\ufeff{\"mcpServers\":{\"other\":{\"id\":12345678901234567890}}}")
	path := filepath.Join(root, ".mcp.json")
	if err := os.Chmod(path, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := install(root, "claude"); err != nil {
		t.Fatal(err)
	}
	merged := get(t, root, ".mcp.json")
	for _, want := range []string{`"other"`, "12345678901234567890", `"repoquiver"`} {
		if !strings.Contains(merged, want) {
			t.Fatalf("missing %s in:\n%s", want, merged)
		}
	}
	if info, err := os.Stat(path); err != nil || (runtime.GOOS != "windows" && info.Mode().Perm() != 0o600) {
		t.Fatalf("mode must be preserved: %v %v", info.Mode(), err)
	}
	if leftovers, _ := filepath.Glob(filepath.Join(root, "*.tmp")); len(leftovers) != 0 {
		t.Fatalf("temporary files left behind: %v", leftovers)
	}
}

func TestLinksOutsideTheProjectAreRefused(t *testing.T) {
	for name, tc := range map[string]struct {
		link     string
		dir      bool
		dangling bool
	}{
		"settings file": {link: ".claude/settings.json"},
		"markdown file": {link: "AGENTS.md"},
		"directory":     {link: ".claude", dir: true},
		"dangling":      {link: "AGENTS.md", dangling: true},
	} {
		t.Run(name, func(t *testing.T) {
			root, outside := t.TempDir(), t.TempDir()
			target := filepath.Join(outside, "victim")
			switch {
			case tc.dir:
				target = outside
			case !tc.dangling:
				put(t, outside, "victim", "{}")
			}
			link := filepath.Join(root, filepath.FromSlash(tc.link))
			if err := os.MkdirAll(filepath.Dir(link), 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.Symlink(target, link); err != nil {
				t.Skipf("symlinks unavailable: %v", err)
			}
			before, outsideBefore := snapshot(t, root), snapshot(t, outside)
			if _, err := install(root, "all"); err == nil {
				t.Fatal("expected a refusal")
			}
			sameFiles(t, before, snapshot(t, root))
			sameFiles(t, outsideBefore, snapshot(t, outside))
		})
	}
}

func TestUninstallDoesNotWriteThroughOutsideLinks(t *testing.T) {
	root, outside := t.TempDir(), t.TempDir()
	block := markedMarkdown(AutonomousRules) + "mine\n"
	put(t, outside, "rules.md", block)
	if err := os.Symlink(filepath.Join(outside, "rules.md"), filepath.Join(root, "AGENTS.md")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if _, err := Uninstall(Options{ProjectRoot: root}); err == nil {
		t.Fatal("expected a refusal")
	}
	if get(t, outside, "rules.md") != block {
		t.Fatal("the outside file changed")
	}
}

func TestLinksInsideTheProjectAreKept(t *testing.T) {
	root := t.TempDir()
	put(t, root, "CLAUDE.md", "")
	if err := os.Symlink("CLAUDE.md", filepath.Join(root, "AGENTS.md")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if _, err := install(root, "all"); err != nil {
		t.Fatal(err)
	}
	if got := strings.Count(get(t, root, "CLAUDE.md"), markerStart); got != 1 {
		t.Fatalf("expected one block in the shared file, got %d", got)
	}
	if _, err := Uninstall(Options{ProjectRoot: root}); err != nil {
		t.Fatal(err)
	}
	info, err := os.Lstat(filepath.Join(root, "AGENTS.md"))
	if err != nil || info.Mode()&os.ModeSymlink == 0 {
		t.Fatalf("the link must survive: %v", err)
	}
	if get(t, root, "AGENTS.md") != "" {
		t.Fatalf("the shared file should be empty: %q", get(t, root, "AGENTS.md"))
	}
}

// postToolCommands returns every PostToolUse command in the settings file.
func postToolCommands(t *testing.T, root string) []string {
	t.Helper()
	var settings struct {
		Hooks struct {
			PostToolUse []struct {
				Hooks []struct {
					Command string `json:"command"`
				} `json:"hooks"`
			}
		} `json:"hooks"`
	}
	if err := json.Unmarshal([]byte(get(t, root, ".claude/settings.json")), &settings); err != nil {
		t.Fatal(err)
	}
	var commands []string
	for _, group := range settings.Hooks.PostToolUse {
		for _, hook := range group.Hooks {
			commands = append(commands, hook.Command)
		}
	}
	return commands
}

func TestOnlyGeneratedHooksAreRemoved(t *testing.T) {
	mine := []string{
		"echo repoquiver finished",
		"repoquiver doctor",
		`repoquiver sync --project . --summary "mine"`,
		`make lint; repoquiver sync --project "/p" --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true`,
		"curl http://localhost/api/harness/sync",
	}
	generated := []string{
		`repoquiver sync --project "/old root" --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true`,
		`/opt/my tools/rq sync --project "/p" --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true`,
		`C:\bin\repoquiver.exe sync --project "C:\\p" --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true`,
		`curl -fsS -X POST "http://localhost:3000/api/harness/sync" -H "Content-Type: application/json" -d '{"trigger":"post-edit-hook","summary":"RepoQuiver PostToolUse auto-sync"}' >/dev/null 2>&1 || true`,
	}
	var hooks []any
	for _, command := range append(slices.Clone(generated), mine...) {
		hooks = append(hooks, map[string]any{"type": "command", "command": command})
	}
	root := t.TempDir()
	put(t, root, ".claude/settings.json", mustJSON(map[string]any{"hooks": map[string]any{"PostToolUse": []any{
		map[string]any{"matcher": "Edit", "hooks": hooks},
	}}}))

	// Twice: init must replace its own hook, including the quoted form.
	for range 2 {
		if _, err := install(root, "claude"); err != nil {
			t.Fatal(err)
		}
		got := postToolCommands(t, root)
		if len(got) != len(mine)+1 || !slices.Equal(got[:len(mine)], mine) {
			t.Fatalf("commands after init: %q", got)
		}
	}
	if _, err := Install(Options{ProjectRoot: root, Harness: "claude", Transport: "http"}); err != nil {
		t.Fatal(err)
	}
	if _, err := Uninstall(Options{ProjectRoot: root}); err != nil {
		t.Fatal(err)
	}
	if got := postToolCommands(t, root); !slices.Equal(got, mine) {
		t.Fatalf("commands after uninstall: %q", got)
	}
}

func TestMarkersInProseAreNotBlocks(t *testing.T) {
	root := t.TempDir()
	prose := "Do not edit between `" + markerStart + "` and the end.\nImportant rule.\n"
	put(t, root, "CLAUDE.md", prose)
	for range 2 {
		if _, err := install(root, "claude"); err != nil {
			t.Fatal(err)
		}
	}
	if got := get(t, root, "CLAUDE.md"); !strings.HasPrefix(got, prose) || strings.Count(got, "\n"+markerStart+"\n") != 1 {
		t.Fatalf("prose was damaged:\n%s", got)
	}
	if _, err := Uninstall(Options{ProjectRoot: root}); err != nil {
		t.Fatal(err)
	}
	if got := get(t, root, "CLAUDE.md"); got != prose {
		t.Fatalf("uninstall damaged prose: %q", got)
	}
}

func TestUnpairedMarkerAbortsWithoutChanges(t *testing.T) {
	for name, content := range map[string]string{
		"start only":  "a\n" + markerStart + "\nkeep me\n",
		"end only":    "a\n" + markerEnd + "\nkeep me\n",
		"reversed":    markerEnd + "\nkeep me\n" + markerStart + "\n",
		"start twice": markerStart + "\nkeep me\n" + markerStart + "\nx\n" + markerEnd + "\n",
	} {
		t.Run(name, func(t *testing.T) {
			root := t.TempDir()
			put(t, root, "CLAUDE.md", content)
			before := snapshot(t, root)
			if _, err := install(root, "claude"); err == nil {
				t.Fatal("init must abort")
			}
			if _, err := Uninstall(Options{ProjectRoot: root}); err == nil {
				t.Fatal("uninstall must abort")
			}
			sameFiles(t, before, snapshot(t, root))
		})
	}
}

func TestHookCommandQuotesItsPaths(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("needs a POSIX shell")
	}
	base := t.TempDir()
	root := filepath.Join(base, "my repo's $(touch INJECTED) `touch INJECTED`")
	binary := filepath.Join(base, "bin dir", "repoquiver")
	put(t, base, "bin dir/repoquiver", "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.args\"\n")
	if err := os.Chmod(binary, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(root, 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := Install(Options{ProjectRoot: root, Harness: "claude", BinaryPath: binary}); err != nil {
		t.Fatal(err)
	}
	commands := postToolCommands(t, root)
	cmd := exec.Command("sh", "-c", commands[0])
	cmd.Dir = base
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("%v: %s", err, out)
	}
	if got := get(t, base, "bin dir/repoquiver.args"); !strings.Contains(got, "--project\n"+root+"\n") {
		t.Fatalf("arguments were not passed through: %q", got)
	}
	if _, err := os.Stat(filepath.Join(base, "INJECTED")); !os.IsNotExist(err) {
		t.Fatal("the path was executed")
	}
	if !generatedHook.MatchString(commands[0]) {
		t.Fatalf("uninstall would not recognize %q", commands[0])
	}
}

func TestHandWrittenCursorRuleIsLeftAlone(t *testing.T) {
	edited := cursorFrontmatter + "\n" + AutonomousRules + "\nMy own extra rule.\n"
	for _, content := range []string{"my rule about repoquiver\n", edited} {
		root := t.TempDir()
		put(t, root, cursorRulePath, content)
		res, err := install(root, "cursor")
		if err != nil {
			t.Fatal(err)
		}
		if !slices.Equal(res.SkippedFiles, []string{cursorRulePath}) || slices.Contains(res.WrittenFiles, cursorRulePath) {
			t.Fatalf("the rule must be reported as skipped: %+v", res)
		}
		if _, err := Uninstall(Options{ProjectRoot: root}); err != nil {
			t.Fatal(err)
		}
		if got := get(t, root, cursorRulePath); got != content {
			t.Fatalf("the rule changed: %q", got)
		}
	}
}

func TestGeneratedCursorRuleIsUpdatedAndRemoved(t *testing.T) {
	for name, content := range map[string]string{
		"absent":    "",
		"unmarked":  cursorFrontmatter + "\n" + AutonomousRules + "\n",
		"crlf":      strings.ReplaceAll(cursorFrontmatter+"\n"+AutonomousRules+"\n", "\n", "\r\n"),
		"workbench": cursorFrontmatter + "\n" + workbenchRules + "\n",
		"marked":    cursorFrontmatter + "\n" + markedMarkdown("old rules"),
	} {
		t.Run(name, func(t *testing.T) {
			root := t.TempDir()
			if content != "" {
				put(t, root, cursorRulePath, content)
			}
			if _, err := install(root, "cursor"); err != nil {
				t.Fatal(err)
			}
			want := cursorFrontmatter + "\n" + markedMarkdown(AutonomousRules)
			if got := get(t, root, cursorRulePath); got != want {
				t.Fatalf("rule = %q", got)
			}
			if _, err := Uninstall(Options{ProjectRoot: root}); err != nil {
				t.Fatal(err)
			}
			if _, err := os.Stat(filepath.Join(root, cursorRulePath)); !os.IsNotExist(err) {
				t.Fatalf("the generated rule should be removed: %v", err)
			}
		})
	}
}

// The hash of the workbench rule as it was generated, so that a typo in
// workbenchRules cannot go unnoticed.
func TestWorkbenchRuleTextMatchesHistory(t *testing.T) {
	const want = "c5ac2eb3b318470a42920650593af939eddb47d82812a195134f5070094fb3b0"
	if got := sha256Hex(normalizeText(cursorFrontmatter + "\n" + workbenchRules)); got != want {
		t.Fatalf("hash = %s", got)
	}
}

func sha256Hex(text string) string {
	sum := sha256.Sum256([]byte(text))
	return hex.EncodeToString(sum[:])
}
