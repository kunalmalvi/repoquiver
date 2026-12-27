// Package harness detects installed AI coding harnesses and non-destructively
// installs RepoQuiver MCP configurations, autonomous agent rules, and
// post-edit lifecycle hooks into a workspace.
package harness

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
)

const (
	markerStart = "<!-- REPOQUIVER:AUTO:START -->"
	markerEnd   = "<!-- REPOQUIVER:AUTO:END -->"
)

// AutonomousRules is written into CLAUDE.md, .cursor/rules/repoquiver.mdc,
// .windsurfrules, .github/copilot-instructions.md, and AGENTS.md.
const AutonomousRules = `## RepoQuiver Autonomous Codebase Intelligence

RepoQuiver is connected via MCP and watches this repository automatically. Operate it completely autonomously without asking the user to run, index, or update it:

1. **Orient automatically**: On your first turn or when starting a new task, call ` + "`get_harness_brief()`" + ` (or read ` + "`repoquiver://brief`" + `) and ` + "`get_task_context(task, file_path)`" + ` instead of scanning files manually.
2. **Navigate by symbols**: Use ` + "`find_symbol(query, include_body=true)`" + ` and ` + "`find_references(symbol)`" + ` for exact definitions and call sites.
3. **Check blast radius before edits**: Before modifying shared or core files, call ` + "`analyze_impact(file_path, symbol)`" + ` to inspect transitive dependents, callers, and affected test files.
4. **Always sync & verify after edits**: Immediately after editing, creating, or deleting code files, ALWAYS call ` + "`sync_after_edit(files, summary)`" + ` automatically. It incrementally updates the symbol/import graph, checks for security regressions or circular imports, lists affected tests to run, and persists project memory for future sessions. Fix any reported regressions before replying.`

// Options controls how harness files are generated, installed, or uninstalled.
type Options struct {
	ProjectRoot string
	Harness     string // auto, all, claude, cursor, windsurf, vscode, universal
	Transport   string // stdio-go (default), http
	ServerURL   string // default http://localhost:3000
	BinaryPath  string // defaults to "repoquiver"
	HomeDir     string // optional override for testing
	DryRun      bool   // when true, report planned changes without modifying files
	LSP         bool   // start the server with type-aware references enabled
}

// InstallResult summarizes what Install wrote (or would write in DryRun) to disk.
type InstallResult struct {
	ProjectRoot       string   `json:"projectRoot"`
	Transport         string   `json:"transport"`
	DryRun            bool     `json:"dryRun"`
	SelectedHarnesses []string `json:"selectedHarnesses"`
	WrittenFiles      []string `json:"writtenFiles"`
	// SkippedFiles exist but were edited or written by hand, so are left alone.
	SkippedFiles []string `json:"skippedFiles,omitempty"`
}

// UninstallResult summarizes what Uninstall removed or cleaned.
type UninstallResult struct {
	ProjectRoot  string   `json:"projectRoot"`
	DryRun       bool     `json:"dryRun"`
	CleanedFiles []string `json:"cleanedFiles"`
	RemovedFiles []string `json:"removedFiles"`
}

type fileSpec struct {
	relPath string
	format  string // "json", "markdown", or "cursor"
	content string
}

// Detect returns the list of AI harnesses present in projectRoot or homeDir.
func Detect(projectRoot, homeDir string) []string {
	if homeDir == "" {
		homeDir, _ = os.UserHomeDir()
	}
	var found []string
	check := func(id string, paths ...string) {
		for _, p := range paths {
			if p == "" {
				continue
			}
			if _, err := os.Stat(p); err == nil {
				found = append(found, id)
				return
			}
		}
	}
	check("claude",
		filepath.Join(projectRoot, ".claude"),
		filepath.Join(projectRoot, "CLAUDE.md"),
		filepath.Join(projectRoot, ".mcp.json"),
		filepath.Join(homeDir, ".claude"),
		filepath.Join(homeDir, ".claude.json"),
	)
	check("cursor",
		filepath.Join(projectRoot, ".cursor"),
		filepath.Join(projectRoot, ".cursorrules"),
		filepath.Join(homeDir, ".cursor"),
	)
	check("windsurf",
		filepath.Join(projectRoot, ".windsurf"),
		filepath.Join(projectRoot, ".windsurfrules"),
		filepath.Join(homeDir, ".codeium", "windsurf"),
	)
	check("vscode",
		filepath.Join(projectRoot, ".vscode"),
		filepath.Join(projectRoot, ".github", "copilot-instructions.md"),
		filepath.Join(homeDir, ".vscode"),
	)
	check("universal",
		filepath.Join(projectRoot, "AGENTS.md"),
		filepath.Join(homeDir, ".codex"),
		filepath.Join(homeDir, ".opencode"),
	)
	return found
}

// Installed returns which harnesses currently have RepoQuiver configured in projectRoot.
func Installed(projectRoot string) []string {
	checks := []struct {
		id    string
		files []string
	}{
		{"claude", []string{".mcp.json", ".claude/settings.json", "CLAUDE.md"}},
		{"cursor", []string{".cursor/mcp.json", ".cursor/rules/repoquiver.mdc"}},
		{"windsurf", []string{".windsurf/mcp.json", ".windsurfrules"}},
		{"vscode", []string{".vscode/mcp.json", ".github/copilot-instructions.md"}},
		{"universal", []string{"AGENTS.md", ".mcp.json"}},
	}
	var out []string
	for _, c := range checks {
		allPresent := true
		for _, rel := range c.files {
			raw, err := os.ReadFile(filepath.Join(projectRoot, filepath.FromSlash(rel)))
			if err != nil {
				allPresent = false
				break
			}
			lower := strings.ToLower(string(raw))
			if !strings.Contains(lower, "repoquiver") && !strings.Contains(lower, "/api/harness/sync") {
				allPresent = false
				break
			}
		}
		if allPresent {
			out = append(out, c.id)
		}
	}
	return out
}

// Install writes or non-destructively merges RepoQuiver configs, rules, and hooks.
func Install(opts Options) (*InstallResult, error) {
	root, err := filepath.Abs(opts.ProjectRoot)
	if err != nil {
		return nil, fmt.Errorf("resolve project root: %w", err)
	}
	info, err := os.Stat(root)
	if err != nil || !info.IsDir() {
		return nil, fmt.Errorf("project directory not found: %s", root)
	}

	transport := strings.ToLower(strings.TrimSpace(opts.Transport))
	if transport != "http" {
		transport = "stdio-go"
	}
	serverURL := strings.TrimRight(strings.TrimSpace(opts.ServerURL), "/")
	if serverURL == "" {
		serverURL = "http://localhost:3000"
	}
	binary := strings.TrimSpace(opts.BinaryPath)
	if binary == "" {
		binary = "repoquiver"
	}

	target := strings.ToLower(strings.TrimSpace(opts.Harness))
	if target == "" {
		target = "auto"
	}

	var selected []string
	switch target {
	case "all":
		selected = []string{"claude", "cursor", "windsurf", "vscode", "universal"}
	case "auto":
		selected = Detect(root, opts.HomeDir)
		hasUniversal := false
		for _, id := range selected {
			if id == "universal" {
				hasUniversal = true
			}
		}
		if !hasUniversal {
			selected = append(selected, "universal")
		}
	case "claude", "cursor", "windsurf", "vscode", "universal":
		selected = []string{target}
	default:
		return nil, fmt.Errorf("unsupported harness %q (use auto, all, claude, cursor, windsurf, vscode, or universal)", target)
	}

	entry := buildServerEntry(transport, root, serverURL, binary)
	if env, ok := entry["env"].(map[string]string); ok && opts.LSP {
		env["REPOQUIVER_LSP"] = "1"
	}
	changes, err := newChangeSet(root)
	if err != nil {
		return nil, err
	}
	writtenSeen := map[string]bool{}
	var written, skipped []string

	// Plan every file first: nothing is written unless all of them can be.
	for _, id := range selected {
		specs := specsForHarness(id, entry, transport, root, serverURL, binary)
		for _, spec := range specs {
			file, err := changes.open(spec.relPath)
			if err != nil {
				return nil, fmt.Errorf("%w (no files were changed)", err)
			}
			var next string
			managed := true
			switch spec.format {
			case "json":
				next, err = mergeJSON(file.content, spec.content, spec.relPath)
			case "cursor":
				next, managed, err = mergeCursorRule(file.content, spec.content)
			default:
				next, err = mergeMarkedMarkdown(file.content, spec.content)
			}
			if err != nil {
				return nil, fmt.Errorf("%s: %w (no files were changed)", spec.relPath, err)
			}
			if !managed {
				skipped = append(skipped, spec.relPath)
				continue
			}
			if err := file.set(next); err != nil {
				return nil, fmt.Errorf("%w (no files were changed)", err)
			}
			if !writtenSeen[spec.relPath] {
				writtenSeen[spec.relPath] = true
				written = append(written, spec.relPath)
			}
		}
	}
	if !opts.DryRun {
		if err := changes.commit(); err != nil {
			return nil, err
		}
	}

	return &InstallResult{
		ProjectRoot:       root,
		Transport:         transport,
		DryRun:            opts.DryRun,
		SelectedHarnesses: selected,
		WrittenFiles:      written,
		SkippedFiles:      skipped,
	}, nil
}

// Uninstall safely removes only RepoQuiver-managed MCP server entries,
// Claude PostToolUse hooks, and bounded REPOQUIVER:AUTO markdown blocks,
// leaving all user-authored rules and other MCP servers intact.
func Uninstall(opts Options) (*UninstallResult, error) {
	root, err := filepath.Abs(opts.ProjectRoot)
	if err != nil {
		return nil, fmt.Errorf("resolve project root: %w", err)
	}
	info, err := os.Stat(root)
	if err != nil || !info.IsDir() {
		return nil, fmt.Errorf("project directory not found: %s", root)
	}

	res := &UninstallResult{
		ProjectRoot:  root,
		DryRun:       opts.DryRun,
		CleanedFiles: []string{},
		RemovedFiles: []string{},
	}

	target := strings.ToLower(strings.TrimSpace(opts.Harness))
	if target == "" || target == "auto" {
		target = "all"
	}

	var jsonFiles []string
	var markdownFiles []string
	removeCursorRule := false
	switch target {
	case "all":
		jsonFiles = []string{".mcp.json", ".claude/settings.json", ".cursor/mcp.json", ".windsurf/mcp.json", ".vscode/mcp.json"}
		markdownFiles = []string{"CLAUDE.md", ".windsurfrules", ".github/copilot-instructions.md", "AGENTS.md"}
		removeCursorRule = true
	case "claude":
		jsonFiles = []string{".mcp.json", ".claude/settings.json"}
		markdownFiles = []string{"CLAUDE.md"}
	case "cursor":
		jsonFiles = []string{".cursor/mcp.json"}
		removeCursorRule = true
	case "windsurf":
		jsonFiles = []string{".windsurf/mcp.json"}
		markdownFiles = []string{".windsurfrules"}
	case "vscode":
		jsonFiles = []string{".vscode/mcp.json"}
		markdownFiles = []string{".github/copilot-instructions.md"}
	case "universal":
		jsonFiles = []string{".mcp.json"}
		markdownFiles = []string{"AGENTS.md"}
	default:
		return nil, fmt.Errorf("unsupported harness %q (use all, auto, claude, cursor, windsurf, vscode, or universal)", target)
	}

	changes, err := newChangeSet(root)
	if err != nil {
		return nil, err
	}
	type stripFunc func(content, rel string) (string, bool, bool, error)
	plan := func(rel string, strip stripFunc) error {
		file, err := changes.open(rel)
		if err != nil || !file.present {
			return err
		}
		updated, changed, empty, err := strip(file.content, rel)
		if err != nil {
			return fmt.Errorf("%s: %w", rel, err)
		}
		switch {
		case !changed:
			return nil
		case empty:
			return file.remove()
		default:
			return file.set(updated)
		}
	}
	for _, rel := range jsonFiles {
		if err := plan(rel, stripRepoQuiverJSON); err != nil {
			return nil, fmt.Errorf("%w (no files were changed)", err)
		}
	}
	for _, rel := range markdownFiles {
		if err := plan(rel, func(content, _ string) (string, bool, bool, error) { return stripMarkedMarkdown(content) }); err != nil {
			return nil, fmt.Errorf("%w (no files were changed)", err)
		}
	}
	if removeCursorRule {
		if err := plan(cursorRulePath, func(content, _ string) (string, bool, bool, error) { return stripCursorRule(content) }); err != nil {
			return nil, fmt.Errorf("%w (no files were changed)", err)
		}
	}

	if !opts.DryRun {
		if err := changes.commit(); err != nil {
			return nil, err
		}
	}
	for _, file := range changes.files {
		switch {
		case !file.changed:
		case !file.present && !file.linked:
			res.RemovedFiles = append(res.RemovedFiles, file.rel)
		default:
			res.CleanedFiles = append(res.CleanedFiles, file.rel)
		}
	}

	return res, nil
}

func buildServerEntry(transport, root, serverURL, binary string) map[string]any {
	if transport == "http" {
		return map[string]any{
			"type": "http",
			"url":  serverURL + "/mcp",
		}
	}
	return map[string]any{
		"command": binary,
		"args":    []string{"--project", root},
		"env": map[string]string{
			"PROJECT_PATH": root,
			"WATCH":        "true",
		},
	}
}

func mustJSON(v any) string {
	b, _ := json.MarshalIndent(v, "", "  ")
	return string(b) + "\n"
}

func markedMarkdown(body string) string {
	return markerStart + "\n" + strings.TrimSpace(body) + "\n" + markerEnd + "\n"
}

func specsForHarness(id string, entry map[string]any, transport, root, serverURL, binary string) []fileSpec {
	switch id {
	case "claude":
		hookCmd := fmt.Sprintf(`%s sync --project %s --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true`, shellWord(binary), shellWord(root))
		if transport == "http" {
			hookCmd = fmt.Sprintf(`curl -fsS -X POST %s -H "Content-Type: application/json" -d '{"trigger":"post-edit-hook","summary":"RepoQuiver PostToolUse auto-sync"}' >/dev/null 2>&1 || true`, shellWord(serverURL+"/api/harness/sync"))
		}
		return []fileSpec{
			{
				relPath: ".mcp.json",
				format:  "json",
				content: mustJSON(map[string]any{"mcpServers": map[string]any{"repoquiver": entry}}),
			},
			{
				relPath: ".claude/settings.json",
				format:  "json",
				content: mustJSON(map[string]any{
					"hooks": map[string]any{
						"PostToolUse": []any{
							map[string]any{
								"matcher": "Edit|Write|MultiEdit",
								"hooks": []any{
									map[string]any{
										"type":    "command",
										"command": hookCmd,
									},
								},
							},
						},
					},
				}),
			},
			{
				relPath: "CLAUDE.md",
				format:  "markdown",
				content: markedMarkdown(AutonomousRules),
			},
		}
	case "cursor":
		return []fileSpec{
			{
				relPath: ".cursor/mcp.json",
				format:  "json",
				content: mustJSON(map[string]any{"mcpServers": map[string]any{"repoquiver": entry}}),
			},
			{
				relPath: cursorRulePath,
				format:  "cursor",
				content: cursorFrontmatter + "\n" + markedMarkdown(AutonomousRules),
			},
		}
	case "windsurf":
		return []fileSpec{
			{
				relPath: ".windsurf/mcp.json",
				format:  "json",
				content: mustJSON(map[string]any{"mcpServers": map[string]any{"repoquiver": entry}}),
			},
			{
				relPath: ".windsurfrules",
				format:  "markdown",
				content: markedMarkdown(AutonomousRules),
			},
		}
	case "vscode":
		return []fileSpec{
			{
				relPath: ".vscode/mcp.json",
				format:  "json",
				content: mustJSON(map[string]any{"servers": map[string]any{"repoquiver": entry}}),
			},
			{
				relPath: ".github/copilot-instructions.md",
				format:  "markdown",
				content: markedMarkdown(AutonomousRules),
			},
		}
	default: // universal
		return []fileSpec{
			{
				relPath: "AGENTS.md",
				format:  "markdown",
				content: markedMarkdown(AutonomousRules),
			},
			{
				relPath: ".mcp.json",
				format:  "json",
				content: mustJSON(map[string]any{"mcpServers": map[string]any{"repoquiver": entry}}),
			},
		}
	}
}

func mergeJSON(existingRaw, incomingRaw, relPath string) (string, error) {
	existing, err := parseJSONObject(existingRaw)
	if err != nil {
		return "", err
	}
	incoming, err := parseJSONObject(incomingRaw)
	if err != nil {
		return "", err
	}

	for _, key := range []string{"mcpServers", "servers"} {
		if incMap, ok := incoming[key].(map[string]any); ok {
			curMap, ok := existing[key].(map[string]any)
			if !ok && existing[key] != nil {
				return "", fmt.Errorf("%q is not a JSON object", key)
			}
			if curMap == nil {
				curMap = map[string]any{}
			}
			for k, v := range incMap {
				curMap[k] = v
			}
			existing[key] = curMap
		}
	}

	if relPath == ".claude/settings.json" {
		if incHooks, ok := incoming["hooks"].(map[string]any); ok {
			curHooks, ok := existing["hooks"].(map[string]any)
			if !ok && existing["hooks"] != nil {
				return "", fmt.Errorf("%q is not a JSON object", "hooks")
			}
			if curHooks == nil {
				curHooks = map[string]any{}
			}
			curPost, ok := curHooks["PostToolUse"].([]any)
			if !ok && curHooks["PostToolUse"] != nil {
				return "", fmt.Errorf("%q is not a JSON array", "hooks.PostToolUse")
			}
			incPost, _ := incHooks["PostToolUse"].([]any)
			kept, _ := removeGeneratedHooks(curPost)
			curHooks["PostToolUse"] = append(kept, incPost...)
			existing["hooks"] = curHooks
		}
	}

	return mustJSON(existing), nil
}

const (
	singleQuoted = `'(?:[^']|'\\'')*'`
	doubleQuoted = `"(?:[^"\\]|\\.)*"`
	// Earlier versions left the binary unquoted: its default name or a full path.
	bareBinary = `(?:repoquiver|(?:/|[A-Za-z]:[\\/]|\\\\)[^;&|<>'"$\n` + "`" + `]*)`
)

// generatedHook matches only the commands this package writes or has written.
// A user's own hook that merely mentions repoquiver does not match.
var generatedHook = regexp.MustCompile(`^(?:` +
	`(?:` + singleQuoted + `|` + bareBinary + `) sync --project (?:` + singleQuoted + `|` + doubleQuoted + `) --summary "PostToolUse auto-sync"` +
	`|curl -fsS -X POST (?:` + singleQuoted + `|` + doubleQuoted + `) -H "Content-Type: application/json" -d '\{"trigger":"post-edit-hook","summary":"RepoQuiver PostToolUse auto-sync"\}'` +
	`) >/dev/null 2>&1 \|\| true$`)

// removeGeneratedHooks drops our commands from a PostToolUse list. A group is
// dropped only when that leaves it without any hook.
func removeGeneratedHooks(groups []any) ([]any, bool) {
	kept := make([]any, 0, len(groups))
	removed := false
	for _, item := range groups {
		group, _ := item.(map[string]any)
		hooks, _ := group["hooks"].([]any)
		others := slices.DeleteFunc(slices.Clone(hooks), func(hook any) bool {
			fields, _ := hook.(map[string]any)
			command, _ := fields["command"].(string)
			return generatedHook.MatchString(command)
		})
		if len(others) < len(hooks) {
			removed = true
			if len(others) == 0 {
				continue
			}
			group["hooks"] = others
		}
		kept = append(kept, item)
	}
	return kept, removed
}

// shellWord single-quotes a value for the shell that runs hooks, so that
// spaces and $() in a path stay literal. Windows paths get forward slashes,
// which Git Bash accepts.
func shellWord(value string) string {
	return "'" + strings.ReplaceAll(filepath.ToSlash(value), "'", `'\''`) + "'"
}

type markerBlock struct{ start, end int }

// markerBlocks finds the managed blocks. A marker counts only when it is alone
// on its line, so prose that mentions one is left alone. A marker without its
// partner is an error, because guessing where the block ends could delete text.
func markerBlocks(content string) ([]markerBlock, error) {
	var blocks []markerBlock
	offset, start, startLine := 0, -1, 0
	for number, line := range strings.SplitAfter(content, "\n") {
		switch strings.TrimSpace(strings.TrimPrefix(line, "\ufeff")) {
		case markerStart:
			if start >= 0 {
				return nil, fmt.Errorf("line %d: %s has no end marker", startLine, markerStart)
			}
			start, startLine = offset, number+1
		case markerEnd:
			if start < 0 {
				return nil, fmt.Errorf("line %d: %s has no start marker", number+1, markerEnd)
			}
			blocks = append(blocks, markerBlock{start, offset + len(line)})
			start = -1
		}
		offset += len(line)
	}
	if start >= 0 {
		return nil, fmt.Errorf("line %d: %s has no end marker", startLine, markerStart)
	}
	return blocks, nil
}

func mergeMarkedMarkdown(existingRaw, incomingRaw string) (string, error) {
	blocks, err := markerBlocks(existingRaw)
	if err != nil {
		return "", err
	}
	if len(blocks) > 0 {
		before := strings.TrimRight(existingRaw[:blocks[0].start], " \t\r\n")
		after := strings.TrimLeft(existingRaw[blocks[0].end:], " \t\r\n")
		var parts []string
		if before != "" {
			parts = append(parts, before)
		}
		parts = append(parts, strings.TrimSpace(incomingRaw))
		if after != "" {
			parts = append(parts, after)
		}
		return strings.TrimRight(strings.Join(parts, "\n\n"), "\r\n") + "\n", nil
	}
	trimmed := strings.TrimRight(existingRaw, " \t\r\n")
	if trimmed == "" {
		return incomingRaw, nil
	}
	return trimmed + "\n\n" + strings.TrimSpace(incomingRaw) + "\n", nil
}

// stripRepoQuiverJSON returns the new content, whether it changed, and whether
// nothing is left.
func stripRepoQuiverJSON(existingRaw, relPath string) (string, bool, bool, error) {
	existing, err := parseJSONObject(existingRaw)
	if err != nil {
		lower := strings.ToLower(existingRaw)
		for _, mark := range []string{"repoquiver", "/api/harness/sync", "posttooluse auto-sync"} {
			if strings.Contains(lower, mark) {
				return "", false, false, err
			}
		}
		return existingRaw, false, false, nil // nothing of ours to remove
	}
	changed := false
	for _, key := range []string{"mcpServers", "servers"} {
		if curMap, ok := existing[key].(map[string]any); ok {
			if _, has := curMap["repoquiver"]; has {
				delete(curMap, "repoquiver")
				changed = true
				if len(curMap) == 0 {
					delete(existing, key)
				} else {
					existing[key] = curMap
				}
			}
		}
	}
	if relPath == ".claude/settings.json" {
		if curHooks, ok := existing["hooks"].(map[string]any); ok {
			if curPost, ok := curHooks["PostToolUse"].([]any); ok {
				if kept, removed := removeGeneratedHooks(curPost); removed {
					changed = true
					if len(kept) == 0 {
						delete(curHooks, "PostToolUse")
					} else {
						curHooks["PostToolUse"] = kept
					}
					if len(curHooks) == 0 {
						delete(existing, "hooks")
					}
				}
			}
		}
	}
	if !changed {
		return existingRaw, false, false, nil
	}
	if len(existing) == 0 {
		return "", true, true, nil
	}
	return mustJSON(existing), true, false, nil
}

func stripMarkedMarkdown(existingRaw string) (string, bool, bool, error) {
	blocks, err := markerBlocks(existingRaw)
	if err != nil || len(blocks) == 0 {
		return existingRaw, false, false, err
	}
	var parts []string
	previous := 0
	for _, block := range blocks {
		segment := strings.TrimRight(existingRaw[previous:block.start], " \t\r\n")
		if previous > 0 {
			segment = strings.TrimLeft(segment, " \t\r\n")
		}
		if segment != "" {
			parts = append(parts, segment)
		}
		previous = block.end
	}
	if after := strings.TrimLeft(existingRaw[previous:], " \t\r\n"); after != "" {
		parts = append(parts, strings.TrimRight(after, "\r\n"))
	}
	if len(parts) == 0 {
		return "", true, true, nil
	}
	return strings.Join(parts, "\n\n") + "\n", true, false, nil
}

const (
	cursorRulePath    = ".cursor/rules/repoquiver.mdc"
	cursorFrontmatter = "---\ndescription: Autonomous RepoQuiver MCP codebase intelligence and mandatory post-edit sync\nglobs: \"**/*\"\nalwaysApply: true\n---\n"
)

// workbenchRules is the rule text the pre-Go web workbench wrote.
const workbenchRules = `## RepoQuiver Autonomous Codebase Intelligence

RepoQuiver is connected via MCP and auto-watches this repository. Operate it completely autonomously without asking the user to run, index, or update it:

1. **Orient automatically**: On your first turn or when starting a new task, call ` + "`get_harness_brief()`" + ` (or read ` + "`repoquiver://brief`" + `) and ` + "`get_task_context(task, file_path)`" + ` instead of scanning files manually.
2. **Navigate by symbols**: Use ` + "`find_symbol(query, include_body=true)`" + ` and ` + "`find_references(symbol)`" + ` for exact definitions and call sites.
3. **Check blast radius before edits**: Before modifying shared or core files, call ` + "`analyze_impact(file_path, symbol)`" + ` to inspect dependents, callers, and affected tests.
4. **Always sync & verify after edits**: Immediately after editing, creating, or deleting code files, ALWAYS call ` + "`sync_after_edit(files, summary)`" + ` automatically. It incrementally updates the symbol/import graph, checks for security regressions or circular imports, reports affected tests to run, and updates persistent project memory for future sessions. Fix any reported regressions before replying.`

func normalizeText(text string) string {
	return strings.TrimSpace(strings.ReplaceAll(strings.TrimPrefix(text, "\ufeff"), "\r\n", "\n"))
}

// isGeneratedCursorRule reports whether text is an unmarked rule exactly as an
// earlier version wrote it, which makes it safe to replace or delete.
func isGeneratedCursorRule(text string) bool {
	for _, rules := range []string{AutonomousRules, workbenchRules} {
		if normalizeText(text) == normalizeText(cursorFrontmatter+"\n"+rules) {
			return true
		}
	}
	return false
}

// mergeCursorRule updates the rule file only where it is ours: inside the
// markers, or the whole file when it is unedited. managed is false otherwise.
func mergeCursorRule(existing, generated string) (next string, managed bool, err error) {
	blocks, err := markerBlocks(existing)
	switch {
	case err != nil:
		return "", false, err
	case len(blocks) > 0:
		next, err = mergeMarkedMarkdown(existing, markedMarkdown(AutonomousRules))
		return next, true, err
	case normalizeText(existing) == "" || isGeneratedCursorRule(existing):
		return generated, true, nil
	default:
		return existing, false, nil
	}
}

func stripCursorRule(existing string) (string, bool, bool, error) {
	if isGeneratedCursorRule(existing) {
		return "", true, true, nil
	}
	updated, changed, empty, err := stripMarkedMarkdown(existing)
	if changed && normalizeText(updated) == normalizeText(cursorFrontmatter) {
		return "", true, true, nil
	}
	return updated, changed, empty, err
}
