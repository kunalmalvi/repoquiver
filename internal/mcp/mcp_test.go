package mcp

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/kunalmalvi/repoquiver/internal/config"
	mcpapi "github.com/mark3labs/mcp-go/mcp"
	"github.com/mark3labs/mcp-go/server"
)

func writeProjectFile(t *testing.T, root, rel, content string) {
	t.Helper()
	full := filepath.Join(root, filepath.FromSlash(rel))
	if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

func setupProject(t *testing.T) string {
	t.Helper()
	root := t.TempDir()
	writeProjectFile(t, root, "go.mod", "module example.com/app\n\ngo 1.23\n")
	writeProjectFile(t, root, "main.go", "package main\n\nimport \"example.com/app/store\"\n\nfunc main() { store.Save(\"x\") }\n")
	writeProjectFile(t, root, "store/store.go", "package store\n\n// Save persists a record to the database.\nfunc Save(record string) error { return nil }\n")
	cfg := &config.Config{ProjectPath: root, Workers: 2, HistoryDir: filepath.Join(t.TempDir(), "history")}
	if err := Initialize(cfg); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := Close(); err != nil {
			t.Errorf("close: %v", err)
		}
	})
	return root
}

func call(t *testing.T, handler server.ToolHandlerFunc, args map[string]interface{}) (string, bool) {
	t.Helper()
	var req mcpapi.CallToolRequest
	req.Params.Arguments = args
	result, err := handler(context.Background(), req)
	if err != nil {
		t.Fatalf("handler returned a protocol error: %v", err)
	}
	var text strings.Builder
	for _, content := range result.Content {
		if item, ok := content.(mcpapi.TextContent); ok {
			text.WriteString(item.Text)
		}
	}
	return text.String(), result.IsError
}

func TestToolSurface(t *testing.T) {
	names := ToolNames()
	if len(names) != 40 {
		t.Fatalf("expected 40 tools, got %d: %v", len(names), names)
	}
	seen := make(map[string]bool)
	for _, name := range names {
		if seen[name] {
			t.Fatalf("duplicate tool %s", name)
		}
		seen[name] = true
	}
	for _, spec := range toolSpecs() {
		if spec.handler == nil || spec.tool.Description == "" {
			t.Fatalf("tool %s is missing a handler or description", spec.tool.Name)
		}
	}
}

func TestQueriesSeeFileChangesWithoutReindexing(t *testing.T) {
	root := setupProject(t)
	text, isErr := call(t, handleSearch, map[string]interface{}{"query": "Save"})
	if isErr || !strings.Contains(text, "store/store.go") {
		t.Fatalf("initial search: %s", text)
	}
	writeProjectFile(t, root, "store/cache.go", "package store\n\nfunc WarmCache() {}\n")
	text, isErr = call(t, handleSearch, map[string]interface{}{"query": "WarmCache"})
	if isErr || !strings.Contains(text, "store/cache.go") {
		t.Fatalf("a new file must be found without index_project: %s", text)
	}
	if err := os.Remove(filepath.Join(root, "store/cache.go")); err != nil {
		t.Fatal(err)
	}
	text, _ = call(t, handleSearch, map[string]interface{}{"query": "WarmCache"})
	if strings.Contains(text, "store/cache.go") {
		t.Fatalf("a deleted file must disappear: %s", text)
	}
}

func TestPathsOutsideTheProjectAreRejected(t *testing.T) {
	setupProject(t)
	outside := filepath.Join(t.TempDir(), "secret.go")
	writeProjectFile(t, filepath.Dir(outside), "secret.go", "package secret\n")
	for name, handler := range map[string]server.ToolHandlerFunc{
		"get_code_summary": handleGetCodeSummary,
		"analyze_code":     handleAnalyzeCode,
		"detect_patterns":  handleDetectPatterns,
		"get_file_context": handleGetFileContext,
	} {
		for _, path := range []string{"../escape.go", outside} {
			if text, isErr := call(t, handler, map[string]interface{}{"file_path": path}); !isErr {
				t.Fatalf("%s accepted %s: %s", name, path, text)
			}
		}
	}
	if text, isErr := call(t, handleSearch, map[string]interface{}{"query": "x", "scope": "../"}); !isErr {
		t.Fatalf("search accepted an outside scope: %s", text)
	}
}

func TestSessionFlow(t *testing.T) {
	setupProject(t)
	text, isErr := call(t, handleCreateSession, nil)
	if isErr {
		t.Fatal(text)
	}
	id := strings.TrimSpace(strings.TrimPrefix(strings.SplitN(text, "\n", 2)[0], "Created session:"))
	if _, isErr := call(t, handleAddMessage, map[string]interface{}{"session_id": id, "role": "user", "content": "working on Save"}); isErr {
		t.Fatal("add_message failed")
	}
	if text, isErr := call(t, handleAddMessage, map[string]interface{}{"session_id": id, "role": "robot", "content": "x"}); !isErr {
		t.Fatalf("invalid role accepted: %s", text)
	}
	history, _ := call(t, handleGetConversationHistory, map[string]interface{}{"session_id": id})
	if !strings.Contains(history, "working on Save") {
		t.Fatalf("history: %s", history)
	}
	listed, _ := call(t, handleListSessions, nil)
	if !strings.Contains(listed, id) || !strings.Contains(listed, "working on Save") {
		t.Fatalf("list_sessions: %s", listed)
	}
	if text, isErr := call(t, handleGetSession, map[string]interface{}{"session_id": "missing"}); !isErr {
		t.Fatalf("missing session: %s", text)
	}
	projects, _ := call(t, handleListProjects, nil)
	if !strings.Contains(projects, "Sessions: 1") {
		t.Fatalf("project history did not record the session: %s", projects)
	}
}

func TestTaskContextAndRelatedFiles(t *testing.T) {
	setupProject(t)
	text, isErr := call(t, handleGetTaskContext, map[string]interface{}{"task": "persist records to the database", "max_tokens": 2000})
	if isErr || !strings.Contains(text, "## store/store.go") || !strings.Contains(text, "func Save") {
		t.Fatalf("task context: %s", text)
	}
	text, isErr = call(t, handleGetTaskContext, map[string]interface{}{"file_path": "main.go"})
	if isErr || !strings.Contains(text, "1. main.go") || !strings.Contains(text, "store/store.go") {
		t.Fatalf("anchored task context: %s", text)
	}
	if _, isErr := call(t, handleGetTaskContext, map[string]interface{}{}); !isErr {
		t.Fatal("task context with no input must fail")
	}
	related, isErr := call(t, handleGetRelated, map[string]interface{}{"file_path": "store/store.go"})
	if isErr || !strings.Contains(related, "Used by:") || !strings.Contains(related, "main.go") {
		t.Fatalf("related files: %s", related)
	}
}

func TestOtherToolsRespond(t *testing.T) {
	setupProject(t)
	checks := []struct {
		name    string
		handler server.ToolHandlerFunc
		args    map[string]interface{}
		want    string
	}{
		{"index_project", handleIndexProject, nil, "Files in index: 2"},
		{"get_project_graph", handleGetProjectGraph, nil, "store/store.go"},
		{"get_file_context", handleGetFileContext, map[string]interface{}{"file_path": "store/store.go"}, "Used by"},
		{"semantic_search", handleSemanticSearch, map[string]interface{}{"query": "database"}, "store/store.go"},
		{"get_code_summary", handleGetCodeSummary, map[string]interface{}{"file_path": "store/store.go"}, "Save"},
		{"analyze_code", handleAnalyzeCode, map[string]interface{}{"file_path": "main.go"}, "Analysis for: main.go"},
		{"get_token_stats", handleGetTokenStats, nil, "Indexed files: 2"},
		{"estimate_tokens", handleEstimateTokens, map[string]interface{}{"text": "abcdefgh"}, "Estimated tokens: 2"},
		{"optimize_context", handleOptimizeContext, map[string]interface{}{"text": strings.Repeat("word ", 400), "max_tokens": 10}, "truncated to fit"},
		{"detect_monorepo", handleDetectMonorepo, nil, "Single project"},
		{"get_harness_brief", handleGetHarnessBrief, map[string]interface{}{"max_tokens": 1500}, "Autonomous RepoQuiver Brief"},
		{"sync_after_edit", handleSyncAfterEdit, map[string]interface{}{"files": "store/store.go", "summary": "verified save"}, "Post-Edit Auto-Sync"},
	}
	for _, check := range checks {
		text, isErr := call(t, check.handler, check.args)
		if isErr || !strings.Contains(text, check.want) {
			t.Fatalf("%s: want %q, got error=%v:\n%s", check.name, check.want, isErr, text)
		}
	}
	if _, isErr := call(t, handleGetCommits, nil); !isErr {
		t.Fatal("git tools must report an error outside a repository")
	}
}

func TestPanicsBecomeToolErrors(t *testing.T) {
	handler := safe("boom", func(context.Context, mcpapi.CallToolRequest) (*mcpapi.CallToolResult, error) {
		panic("unexpected")
	})
	text, isErr := call(t, handler, nil)
	if !isErr || !strings.Contains(text, "unexpected") {
		t.Fatalf("panic not converted: %v %s", isErr, text)
	}
}

func TestOutputIsCapped(t *testing.T) {
	capped := capOutput(strings.Repeat("x", 500), 100, "narrow it")
	if !strings.HasPrefix(capped, strings.Repeat("x", 100)) || !strings.Contains(capped, "truncated") || !strings.Contains(capped, "narrow it") {
		t.Fatalf("unexpected capped output: %q", capped)
	}
	if capOutput("short", 100, "") != "short" {
		t.Fatal("short output must be unchanged")
	}
}

// TestStdioProtocol drives the server exactly as an MCP client does: JSON-RPC
// messages over a byte stream.
func TestStdioProtocol(t *testing.T) {
	setupProject(t)
	mcpServer := server.NewMCPServer("test", "0", server.WithToolCapabilities(false), server.WithResourceCapabilities(false, true), server.WithPromptCapabilities(true), server.WithInstructions(Instructions))
	if err := RegisterTools(mcpServer, nil); err != nil {
		t.Fatal(err)
	}
	serverIn, clientOut := io.Pipe()
	clientIn, serverOut := io.Pipe()
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() {
		done <- server.NewStdioServer(mcpServer).Listen(ctx, serverIn, serverOut)
	}()
	responses := bufio.NewScanner(clientIn)
	responses.Buffer(make([]byte, 1<<20), 1<<22)

	send := func(message map[string]interface{}) {
		data, _ := json.Marshal(message)
		if _, err := fmt.Fprintf(clientOut, "%s\n", data); err != nil {
			t.Fatal(err)
		}
	}
	receive := func(id int) map[string]interface{} {
		for responses.Scan() {
			var message map[string]interface{}
			if err := json.Unmarshal(responses.Bytes(), &message); err != nil {
				t.Fatal(err)
			}
			if got, ok := message["id"].(float64); ok && int(got) == id {
				return message
			}
		}
		t.Fatalf("no response for request %d: %v", id, responses.Err())
		return nil
	}

	send(map[string]interface{}{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": map[string]interface{}{
		"protocolVersion": "2024-11-05", "capabilities": map[string]interface{}{},
		"clientInfo": map[string]interface{}{"name": "test", "version": "1"}}})
	initResult := receive(1)["result"].(map[string]interface{})
	if instructions, _ := initResult["instructions"].(string); !strings.Contains(instructions, "get_task_context") {
		t.Fatalf("initialize must include instructions: %v", initResult)
	}
	send(map[string]interface{}{"jsonrpc": "2.0", "method": "notifications/initialized"})
	send(map[string]interface{}{"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
	tools := receive(2)["result"].(map[string]interface{})["tools"].([]interface{})
	if len(tools) != 40 {
		t.Fatalf("tools/list returned %d tools", len(tools))
	}
	send(map[string]interface{}{"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": map[string]interface{}{
		"name": "search_codebase", "arguments": map[string]interface{}{"query": "Save"}}})
	result := receive(3)["result"].(map[string]interface{})
	content := result["content"].([]interface{})[0].(map[string]interface{})["text"].(string)
	if !strings.Contains(content, "store/store.go") {
		t.Fatalf("search over stdio: %s", content)
	}

	send(map[string]interface{}{"jsonrpc": "2.0", "id": 4, "method": "resources/list"})
	resources := receive(4)["result"].(map[string]interface{})["resources"].([]interface{})
	if len(resources) != 5 {
		t.Fatalf("resources/list returned %d resources, want 5", len(resources))
	}

	send(map[string]interface{}{"jsonrpc": "2.0", "id": 5, "method": "prompts/list"})
	prompts := receive(5)["result"].(map[string]interface{})["prompts"].([]interface{})
	if len(prompts) != 3 {
		t.Fatalf("prompts/list returned %d prompts, want 3", len(prompts))
	}

	send(map[string]interface{}{"jsonrpc": "2.0", "id": 6, "method": "prompts/get", "params": map[string]interface{}{
		"name": "safe-change-workflow", "arguments": map[string]interface{}{"file_path": "store/store.go", "symbol": "Save"}}})
	promptResp := receive(6)["result"].(map[string]interface{})
	messages := promptResp["messages"].([]interface{})
	if len(messages) == 0 {
		t.Fatalf("prompts/get returned no messages: %v", promptResp)
	}

	cancel()
	_ = clientOut.Close()
	_ = clientIn.Close()
	select {
	case serveErr := <-done:
		t.Logf("stdio server stopped: %v", serveErr)
	case <-time.After(5 * time.Second):
		t.Fatal("stdio server did not stop")
	}
}

func TestSecretFilesAreBlocked(t *testing.T) {
	root := setupProject(t)
	writeProjectFile(t, root, ".env", "API_KEY=supersecretvalue1234567890\n")
	writeProjectFile(t, root, "server.key", "-----BEGIN PRIVATE KEY-----\nabc\n")

	for _, secretFile := range []string{".env", "server.key"} {
		if text, isErr := call(t, handleAnalyzeCode, map[string]interface{}{"file_path": secretFile}); !isErr {
			t.Fatalf("analyze_code must reject secret file %s, got: %s", secretFile, text)
		}
		if text, isErr := call(t, handleGetCodeSummary, map[string]interface{}{"file_path": secretFile}); !isErr {
			t.Fatalf("get_code_summary must reject secret file %s, got: %s", secretFile, text)
		}
	}
}

func TestNewNavigationImpactAndSearchTools(t *testing.T) {
	root := setupProject(t)
	writeProjectFile(t, root, "store/store_test.go", "package store\n\nimport \"testing\"\n\nfunc TestSave(t *testing.T) { _ = Save(\"ok\") }\n")
	writeProjectFile(t, root, "web/service.ts", "export class UserService {\n  async fetchUser(id: string): Promise<string> {\n    return id;\n  }\n}\n")

	// get_repo_map
	repoMap, isErr := call(t, handleGetRepoMap, map[string]interface{}{"max_tokens": 2000})
	if isErr || !strings.Contains(repoMap, "store/store.go") || !strings.Contains(repoMap, "func Save(record string) error") {
		t.Fatalf("get_repo_map failed (err=%v):\n%s", isErr, repoMap)
	}

	// find_symbol with include_body and Type.Method lookup
	symText, isErr := call(t, handleFindSymbol, map[string]interface{}{
		"query":        "UserService.fetchUser",
		"include_body": true,
	})
	if isErr || !strings.Contains(symText, "UserService.fetchUser") || !strings.Contains(symText, "return id;") {
		t.Fatalf("find_symbol failed (err=%v):\n%s", isErr, symText)
	}

	// find_references
	refText, isErr := call(t, handleFindReferences, map[string]interface{}{
		"symbol":    "Save",
		"file_path": "store/store.go",
	})
	if isErr || !strings.Contains(refText, "main.go") || !strings.Contains(refText, "Test usages") {
		t.Fatalf("find_references failed (err=%v):\n%s", isErr, refText)
	}

	// analyze_impact
	impactText, isErr := call(t, handleAnalyzeImpact, map[string]interface{}{
		"file_path": "store/store.go",
		"symbol":    "Save",
	})
	if isErr || !strings.Contains(impactText, "main.go") || !strings.Contains(impactText, "store/store_test.go") {
		t.Fatalf("analyze_impact failed (err=%v):\n%s", isErr, impactText)
	}

	// search_codebase with regex, language, and exclude
	regexText, isErr := call(t, handleSearch, map[string]interface{}{
		"query":    `func\s+Save\(`,
		"regex":    true,
		"language": "go",
		"exclude":  "*_test.go",
	})
	if isErr || !strings.Contains(regexText, "store/store.go") || strings.Contains(regexText, "store_test.go") {
		t.Fatalf("regex search failed (err=%v):\n%s", isErr, regexText)
	}
	if _, isErr := call(t, handleSearch, map[string]interface{}{"query": "[unclosed", "regex": true}); !isErr {
		t.Fatal("invalid regex must return a tool error")
	}

	// get_task_context with exclude_tests
	ctxText, isErr := call(t, handleGetTaskContext, map[string]interface{}{
		"task":          "Save record",
		"exclude_tests": true,
	})
	if isErr || strings.Contains(ctxText, "store_test.go") {
		t.Fatalf("exclude_tests did not filter test file (err=%v):\n%s", isErr, ctxText)
	}
}

func TestGitReviewBlameAndHotspotsTools(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	root := t.TempDir()
	runGit := func(args ...string) {
		t.Helper()
		full := append([]string{"-c", "user.name=Dev", "-c", "user.email=dev@example.com", "-c", "commit.gpgsign=false"}, args...)
		cmd := exec.Command("git", full...)
		cmd.Dir = root
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
	}
	runGit("init", "-q", "-b", "main")
	writeProjectFile(t, root, "go.mod", "module example.com/app\n\ngo 1.23\n")
	writeProjectFile(t, root, "store/store.go", "package store\n\nfunc Save(v string) error {\n\treturn nil\n}\n")
	writeProjectFile(t, root, "main.go", "package main\n\nimport \"example.com/app/store\"\n\nfunc main() { _ = store.Save(\"a\") }\n")
	runGit("add", "-A")
	runGit("commit", "-q", "-m", "initial commit")

	// Modify store.go in working tree (uncommitted) to test review_changes
	writeProjectFile(t, root, "store/store.go", "package store\n\nfunc Save(v string) error {\n\tif v == \"\" {\n\t\treturn nil\n\t}\n\treturn nil\n}\n")

	cfg := &config.Config{ProjectPath: root, Workers: 2, HistoryDir: filepath.Join(t.TempDir(), "history")}
	if err := Initialize(cfg); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = Close() })

	review, isErr := call(t, handleReviewChanges, map[string]interface{}{})
	if isErr || !strings.Contains(review, "store/store.go") || !strings.Contains(review, "Save") || !strings.Contains(review, "main.go") {
		t.Fatalf("review_changes failed (err=%v):\n%s", isErr, review)
	}

	blame, isErr := call(t, handleGetGitBlame, map[string]interface{}{"file_path": "main.go", "start_line": 1, "end_line": 5})
	if isErr || !strings.Contains(blame, "Dev") || !strings.Contains(blame, "initial commit") {
		t.Fatalf("get_git_blame failed (err=%v):\n%s", isErr, blame)
	}

	hotspots, isErr := call(t, handleGetCodeHotspots, map[string]interface{}{"days": 30, "limit": 5})
	if isErr || !strings.Contains(hotspots, "store/store.go") {
		t.Fatalf("get_code_hotspots failed (err=%v):\n%s", isErr, hotspots)
	}

	brief, isErr := call(t, handleGetHarnessBrief, map[string]interface{}{"max_tokens": 2000})
	if isErr || !strings.Contains(brief, "Git branch: main") {
		t.Fatalf("get_harness_brief failed (err=%v):\n%s", isErr, brief)
	}

	syncOut, isErr := call(t, handleSyncAfterEdit, map[string]interface{}{"summary": "git auto-detect sync"})
	if isErr || !strings.Contains(syncOut, "store/store.go") {
		t.Fatalf("sync_after_edit failed (err=%v):\n%s", isErr, syncOut)
	}
}
