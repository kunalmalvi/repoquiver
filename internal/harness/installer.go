// Package harness detects installed AI coding harnesses and non-destructively
// installs RepoQuiver MCP configurations, autonomous agent rules, and
// post-edit lifecycle hooks into a workspace.
package harness

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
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

// Options controls how harness files are generated and installed.
type Options struct {
	ProjectRoot string
	Harness     string // auto, all, claude, cursor, windsurf, vscode, universal
	Transport   string // stdio-go (default), http
	ServerURL   string // default http://localhost:3000
	BinaryPath  string // defaults to "repoquiver"
	HomeDir     string // optional override for testing
}

// InstallResult summarizes what Install wrote to disk.
type InstallResult struct {
	ProjectRoot       string   `json:"projectRoot"`
	Transport         string   `json:"transport"`
	SelectedHarnesses []string `json:"selectedHarnesses"`
	WrittenFiles      []string `json:"writtenFiles"`
}

type fileSpec struct {
	relPath string
	format  string // "json" or "markdown"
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
	writtenSeen := map[string]bool{}
	var written []string

	for _, id := range selected {
		specs := specsForHarness(id, entry, transport, root, serverURL, binary)
		for _, spec := range specs {
			absPath := filepath.Join(root, filepath.FromSlash(spec.relPath))
			relCheck, err := filepath.Rel(root, absPath)
			if err != nil || strings.HasPrefix(relCheck, "..") || filepath.IsAbs(relCheck) {
				return nil, fmt.Errorf("refusing to write outside project: %s", spec.relPath)
			}
			if err := os.MkdirAll(filepath.Dir(absPath), 0o755); err != nil {
				return nil, fmt.Errorf("mkdir %s: %w", filepath.Dir(absPath), err)
			}

			nextContent := spec.content
			if existing, err := os.ReadFile(absPath); err == nil {
				if spec.format == "json" {
					nextContent = mergeJSON(string(existing), spec.content, spec.relPath)
				} else {
					nextContent = mergeMarkedMarkdown(string(existing), spec.content)
				}
			}

			if err := os.WriteFile(absPath, []byte(nextContent), 0o644); err != nil {
				return nil, fmt.Errorf("write %s: %w", spec.relPath, err)
			}
			if !writtenSeen[spec.relPath] {
				writtenSeen[spec.relPath] = true
				written = append(written, spec.relPath)
			}
		}
	}

	return &InstallResult{
		ProjectRoot:       root,
		Transport:         transport,
		SelectedHarnesses: selected,
		WrittenFiles:      written,
	}, nil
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
		hookCmd := fmt.Sprintf(`%s sync --project %q --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true`, binary, root)
		if transport == "http" {
			hookCmd = fmt.Sprintf(`curl -fsS -X POST %q -H "Content-Type: application/json" -d '{"trigger":"post-edit-hook","summary":"RepoQuiver PostToolUse auto-sync"}' >/dev/null 2>&1 || true`, serverURL+"/api/harness/sync")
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
		mdc := "---\ndescription: Autonomous RepoQuiver MCP codebase intelligence and mandatory post-edit sync\nglobs: \"**/*\"\nalwaysApply: true\n---\n\n" + AutonomousRules + "\n"
		return []fileSpec{
			{
				relPath: ".cursor/mcp.json",
				format:  "json",
				content: mustJSON(map[string]any{"mcpServers": map[string]any{"repoquiver": entry}}),
			},
			{
				relPath: ".cursor/rules/repoquiver.mdc",
				format:  "markdown",
				content: mdc,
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

func mergeJSON(existingRaw, incomingRaw, relPath string) string {
	existing := map[string]any{}
	_ = json.Unmarshal([]byte(existingRaw), &existing)
	incoming := map[string]any{}
	_ = json.Unmarshal([]byte(incomingRaw), &incoming)

	for _, key := range []string{"mcpServers", "servers"} {
		if incMap, ok := incoming[key].(map[string]any); ok {
			curMap, _ := existing[key].(map[string]any)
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
			curHooks, _ := existing["hooks"].(map[string]any)
			if curHooks == nil {
				curHooks = map[string]any{}
			}
			curPost, _ := curHooks["PostToolUse"].([]any)
			incPost, _ := incHooks["PostToolUse"].([]any)
			filtered := make([]any, 0, len(curPost)+len(incPost))
			for _, item := range curPost {
				raw, _ := json.Marshal(item)
				lower := strings.ToLower(string(raw))
				if !strings.Contains(lower, "repoquiver") && !strings.Contains(lower, "/api/harness/sync") {
					filtered = append(filtered, item)
				}
			}
			filtered = append(filtered, incPost...)
			curHooks["PostToolUse"] = filtered
			existing["hooks"] = curHooks
		}
	}

	return mustJSON(existing)
}

func mergeMarkedMarkdown(existingRaw, incomingRaw string) string {
	if !strings.Contains(incomingRaw, markerStart) {
		return incomingRaw
	}
	startIdx := strings.Index(existingRaw, markerStart)
	endIdx := strings.Index(existingRaw, markerEnd)
	if startIdx != -1 && endIdx != -1 && endIdx > startIdx {
		before := strings.TrimRight(existingRaw[:startIdx], " \t\r\n")
		after := strings.TrimLeft(existingRaw[endIdx+len(markerEnd):], " \t\r\n")
		var parts []string
		if before != "" {
			parts = append(parts, before)
		}
		parts = append(parts, strings.TrimSpace(incomingRaw))
		if after != "" {
			parts = append(parts, after)
		}
		return strings.Join(parts, "\n\n") + "\n"
	}
	trimmed := strings.TrimRight(existingRaw, " \t\r\n")
	if trimmed == "" {
		return incomingRaw
	}
	return trimmed + "\n\n" + strings.TrimSpace(incomingRaw) + "\n"
}
