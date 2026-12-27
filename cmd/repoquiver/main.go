// Command repoquiver is an autonomous Model Context Protocol server that gives
// AI coding assistants an always-current index of a codebase. It speaks MCP over
// stdin/stdout; logs go to stderr. It also provides zero-touch CLI subcommands
// (init, sync, doctor) for automatic AI harness setup and post-edit hooks.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"runtime"
	"strings"

	"github.com/kunalmalvi/repoquiver/internal/config"
	"github.com/kunalmalvi/repoquiver/internal/harness"
	"github.com/kunalmalvi/repoquiver/internal/logger"
	"github.com/kunalmalvi/repoquiver/internal/lsp"
	"github.com/kunalmalvi/repoquiver/internal/mcp"
	"github.com/kunalmalvi/repoquiver/internal/watcher"
	mcpapi "github.com/mark3labs/mcp-go/mcp"
	"github.com/mark3labs/mcp-go/server"
)

// version is overridden at build time with -ldflags "-X main.version=...".
var version = "1.8.0"

func main() {
	os.Exit(run(os.Args[1:]))
}

func run(args []string) int {
	if len(args) > 0 {
		switch args[0] {
		case "init":
			return runInit(args[1:])
		case "uninstall":
			return runUninstall(args[1:])
		case "sync":
			return runSync(args[1:])
		case "doctor":
			return runDoctor(args[1:])
		case "serve":
			args = args[1:]
		}
	}

	flags := flag.NewFlagSet("repoquiver", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	projectFlag := flags.String("project", "", "project directory to index (overrides PROJECT_PATH)")
	configFlag := flags.String("config", "", "YAML config file (overrides CONFIG_PATH)")
	watchFlag := flags.Bool("watch", true, "watch files for changes automatically (default true, pass --watch=false to disable)")
	verboseFlag := flags.Bool("verbose", false, "debug logging to stderr (same as VERBOSE=true)")
	refreshFlag := flags.String("refresh-interval", "", "max index staleness before a query rescans, e.g. 2s, 0, off")
	lspFlag := flags.Bool("lsp", false, "type-aware references through installed language servers; trusted projects only")
	versionFlag := flags.Bool("version", false, "print the version and exit")
	listToolsFlag := flags.Bool("list-tools", false, "print the tool names and exit")
	flags.Usage = func() {
		fmt.Fprintf(os.Stderr, "RepoQuiver %s - Codebase intelligence MCP server\n\n", version)
		fmt.Fprintf(os.Stderr, "Usage:\n  repoquiver [flags]                   Start MCP stdio server\n  repoquiver init [flags]              Auto-detect and configure AI harnesses (--dry-run supported)\n  repoquiver uninstall [flags]         Safely remove RepoQuiver harness config entries\n  repoquiver sync [flags]              Run offline post-edit index & heuristic sync\n  repoquiver doctor [flags]            Verify runtime, storage persistence, index, and harness setup\n\nFlags:\n")
		flags.PrintDefaults()
		fmt.Fprintf(os.Stderr, "\nEnvironment: PROJECT_PATH, CONFIG_PATH, WATCH, VERBOSE, WORKERS, REFRESH_INTERVAL, HISTORY_DIR, REPOQUIVER_LSP\n")
	}
	if err := flags.Parse(args); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return 0
		}
		return 2
	}
	if *versionFlag {
		fmt.Println("repoquiver", version)
		return 0
	}
	if *listToolsFlag {
		fmt.Println(strings.Join(mcp.ToolNames(), "\n"))
		return 0
	}

	cfg, err := loadConfig(*configFlag)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		return 1
	}
	flags.Visit(func(f *flag.Flag) {
		switch f.Name {
		case "project":
			cfg.ProjectPath = *projectFlag
		case "watch":
			cfg.Watch = *watchFlag
		case "verbose":
			cfg.Verbose = *verboseFlag
		case "refresh-interval":
			cfg.RefreshIntervalRaw = *refreshFlag
		case "lsp":
			cfg.LSP = *lspFlag
		}
	})
	if err := cfg.Normalize(); err != nil {
		fmt.Fprintf(os.Stderr, "invalid configuration: %v\n", err)
		return 1
	}

	mcpServer := server.NewMCPServer(
		"RepoQuiver",
		version,
		server.WithToolCapabilities(true),
		server.WithResourceCapabilities(false, true),
		server.WithPromptCapabilities(true),
		server.WithInstructions(mcp.Instructions),
	)
	if err := mcp.RegisterTools(mcpServer, cfg); err != nil {
		fmt.Fprintf(os.Stderr, "failed to start: %v\n", err)
		return 1
	}
	defer func() {
		if err := mcp.Close(); err != nil {
			logger.Warn("failed to close the index cleanly: %v", err)
		}
	}()

	if cfg.Watch {
		fileWatcher, err := watcher.NewFileWatcher(mcp.Indexer())
		if err == nil {
			err = fileWatcher.Start(cfg.ProjectPath)
		}
		if err != nil {
			// Queries still rescan on demand, so watching is an optimization.
			logger.Warn("file watching disabled: %v", err)
		} else {
			defer func() { _ = fileWatcher.Close() }()
		}
	}
	mcp.WarmUp()

	logger.Info("RepoQuiver %s serving MCP over stdio for %s", version, cfg.ProjectPath)
	// One worker keeps tool calls sequential: handlers share index and session state.
	if err := server.ServeStdio(mcpServer, server.WithWorkerPoolSize(1)); err != nil && !errors.Is(err, context.Canceled) {
		logger.Error("server stopped: %v", err)
		return 1
	}
	logger.Info("shutting down")
	return 0
}

func runInit(args []string) int {
	flags := flag.NewFlagSet("repoquiver init", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	projectFlag := flags.String("project", ".", "target repository directory")
	harnessFlag := flags.String("harness", "auto", "auto, all, claude, cursor, windsurf, vscode, or universal")
	transportFlag := flags.String("transport", "stdio-go", "stdio-go or http")
	serverURLFlag := flags.String("server-url", "http://localhost:3000", "base URL for HTTP transport")
	dryRunFlag := flags.Bool("dry-run", false, "preview files without writing to disk")
	lspFlag := flags.Bool("lsp", false, "enable type-aware references (language servers can run project code; trusted projects only)")
	jsonFlag := flags.Bool("json", false, "output JSON")
	if err := flags.Parse(args); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return 0
		}
		return 2
	}

	exePath := "repoquiver"
	if resolved, err := os.Executable(); err == nil && resolved != "" {
		exePath = resolved
	}
	if *lspFlag && *transportFlag == "http" {
		fmt.Fprintln(os.Stderr, "init failed: --lsp applies to the stdio transport; for HTTP, start the server with REPOQUIVER_LSP=1")
		return 1
	}
	res, err := harness.Install(harness.Options{
		ProjectRoot: *projectFlag,
		Harness:     *harnessFlag,
		Transport:   *transportFlag,
		ServerURL:   *serverURLFlag,
		BinaryPath:  exePath,
		DryRun:      *dryRunFlag,
		LSP:         *lspFlag,
	})
	if err != nil {
		fmt.Fprintf(os.Stderr, "init failed: %v\n", err)
		return 1
	}

	if *jsonFlag {
		b, _ := json.MarshalIndent(res, "", "  ")
		fmt.Println(string(b))
		return 0
	}
	action := "initialized"
	if res.DryRun {
		action = "dry-run preview"
	}
	fmt.Printf("RepoQuiver %s %s for %s\n", version, action, res.ProjectRoot)
	fmt.Printf("  Transport: %s\n", res.Transport)
	fmt.Printf("  Harnesses: %s\n", strings.Join(res.SelectedHarnesses, ", "))
	fmt.Printf("  Files (%d): %s\n", len(res.WrittenFiles), strings.Join(res.WrittenFiles, ", "))
	if len(res.SkippedFiles) > 0 {
		fmt.Printf("  Left unchanged (edited or hand-written): %s\n", strings.Join(res.SkippedFiles, ", "))
	}
	return 0
}

func runUninstall(args []string) int {
	flags := flag.NewFlagSet("repoquiver uninstall", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	projectFlag := flags.String("project", ".", "target repository directory")
	harnessFlag := flags.String("harness", "all", "all, auto, claude, cursor, windsurf, vscode, or universal")
	dryRunFlag := flags.Bool("dry-run", false, "preview removals without modifying files")
	jsonFlag := flags.Bool("json", false, "output JSON")
	if err := flags.Parse(args); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return 0
		}
		return 2
	}
	res, err := harness.Uninstall(harness.Options{
		ProjectRoot: *projectFlag,
		Harness:     *harnessFlag,
		DryRun:      *dryRunFlag,
	})
	if err != nil {
		fmt.Fprintf(os.Stderr, "uninstall failed: %v\n", err)
		return 1
	}
	if *jsonFlag {
		b, _ := json.MarshalIndent(res, "", "  ")
		fmt.Println(string(b))
		return 0
	}
	action := "uninstalled"
	if res.DryRun {
		action = "uninstall dry-run"
	}
	fmt.Printf("RepoQuiver %s %s for %s\n", version, action, res.ProjectRoot)
	fmt.Printf("  Cleaned files (%d): %s\n", len(res.CleanedFiles), joinOrNone(res.CleanedFiles))
	fmt.Printf("  Removed files (%d): %s\n", len(res.RemovedFiles), joinOrNone(res.RemovedFiles))
	return 0
}

func runSync(args []string) int {
	flags := flag.NewFlagSet("repoquiver sync", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	projectFlag := flags.String("project", ".", "target repository directory")
	filesFlag := flags.String("files", "", "comma-separated modified file paths")
	summaryFlag := flags.String("summary", "PostToolUse auto-sync", "summary for persistent project memory")
	if err := flags.Parse(args); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return 0
		}
		return 2
	}

	cfg := config.Default()
	cfg.ProjectPath = *projectFlag
	cfg.Watch = false
	if h := strings.TrimSpace(os.Getenv("HISTORY_DIR")); h != "" {
		cfg.HistoryDir = h
	}
	if err := cfg.Normalize(); err != nil {
		fmt.Fprintf(os.Stderr, "invalid project: %v\n", err)
		return 1
	}
	if err := mcp.Initialize(cfg); err != nil {
		fmt.Fprintf(os.Stderr, "sync init failed: %v\n", err)
		return 1
	}
	defer func() { _ = mcp.Close() }()

	var req mcpapi.CallToolRequest
	req.Params.Arguments = map[string]interface{}{
		"files":         *filesFlag,
		"summary":       *summaryFlag,
		"record_memory": true,
		"run_checks":    true,
	}
	out, err := mcp.RunSyncAfterEdit(context.Background(), req)
	if err != nil {
		fmt.Fprintf(os.Stderr, "sync failed: %v\n", err)
		return 1
	}
	fmt.Println(out)
	return 0
}

func runDoctor(args []string) int {
	flags := flag.NewFlagSet("repoquiver doctor", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	projectFlag := flags.String("project", ".", "target repository directory")
	jsonFlag := flags.Bool("json", false, "output JSON")
	if err := flags.Parse(args); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return 0
		}
		return 2
	}

	cfg := config.Default()
	cfg.ProjectPath = *projectFlag
	cfg.Watch = false
	if h := strings.TrimSpace(os.Getenv("HISTORY_DIR")); h != "" {
		cfg.HistoryDir = h
	}
	if err := cfg.Normalize(); err != nil {
		fmt.Fprintf(os.Stderr, "invalid project: %v\n", err)
		return 1
	}
	if err := mcp.Initialize(cfg); err != nil {
		fmt.Fprintf(os.Stderr, "doctor failed: %v\n", err)
		return 1
	}
	defer func() { _ = mcp.Close() }()

	if _, err := mcp.Indexer().Index(""); err != nil {
		fmt.Fprintf(os.Stderr, "index check failed: %v\n", err)
		return 1
	}
	status := mcp.Indexer().Status()
	indexedFiles := mcp.Indexer().NodeCount()
	cycles := mcp.Indexer().FindImportCycles(10)
	gitVer := "unavailable"
	if out, err := exec.Command("git", "--version").Output(); err == nil {
		gitVer = strings.TrimSpace(string(out))
	}
	detected := harness.Detect(cfg.ProjectPath, "")
	installed := harness.Installed(cfg.ProjectPath)
	storageMode := "persistent (BadgerDB)"
	if !status.Persistent {
		storageMode = "degraded memory-only (" + status.PersistReason + ")"
	}

	enabled := false
	if loaded, err := loadConfig(""); err == nil {
		enabled = loaded.LSP
	}
	ready, missing := lsp.NewManager(cfg.ProjectPath).Available()

	report := map[string]any{
		"ok":                 true,
		"languageServers":    map[string]any{"enabled": enabled, "ready": ready, "unavailable": missing},
		"version":            version,
		"runtime":            fmt.Sprintf("%s (%s/%s)", runtime.Version(), runtime.GOOS, runtime.GOARCH),
		"projectRoot":        cfg.ProjectPath,
		"git":                gitVer,
		"indexedFiles":       indexedFiles,
		"storagePersistent":  status.Persistent,
		"storageMode":        storageMode,
		"importCycles":       len(cycles),
		"toolCount":          len(mcp.ToolNames()),
		"resourceCount":      len(mcp.ResourceURIs()),
		"promptCount":        len(mcp.PromptNames()),
		"detectedHarnesses":  detected,
		"installedHarnesses": installed,
	}
	if *jsonFlag {
		b, _ := json.MarshalIndent(report, "", "  ")
		fmt.Println(string(b))
		return 0
	}
	fmt.Printf("RepoQuiver Doctor (%s)\n", version)
	fmt.Printf("  Runtime:            %s (%s/%s)\n", runtime.Version(), runtime.GOOS, runtime.GOARCH)
	fmt.Printf("  Project:            %s\n", cfg.ProjectPath)
	fmt.Printf("  Storage:            %s\n", storageMode)
	fmt.Printf("  Git:                %s\n", gitVer)
	fmt.Printf("  Indexed files:      %d (import cycles: %d)\n", indexedFiles, len(cycles))
	fmt.Printf("  MCP surface:        %d tools, %d resources, %d prompts\n", len(mcp.ToolNames()), len(mcp.ResourceURIs()), len(mcp.PromptNames()))
	fmt.Printf("  Detected harnesses: %s\n", joinOrNone(detected))
	fmt.Printf("  Installed configs:  %s\n", joinOrNone(installed))
	state := "off (enable with --lsp or REPOQUIVER_LSP=1)"
	if enabled {
		state = "on"
	}
	fmt.Printf("  Type-aware refs:    %s; servers found: %s\n", state, joinOrNone(ready))
	return 0
}

func joinOrNone(items []string) string {
	if len(items) == 0 {
		return "none"
	}
	return strings.Join(items, ", ")
}

func loadConfig(flagPath string) (*config.Config, error) {
	configPath := flagPath
	if configPath == "" {
		configPath = os.Getenv("CONFIG_PATH")
	}
	cfg := config.Default()
	if configPath != "" {
		loaded, err := config.Load(configPath)
		if err != nil {
			return nil, fmt.Errorf("failed to load config: %w", err)
		}
		cfg = loaded
	}
	if err := cfg.ApplyEnv(); err != nil {
		return nil, fmt.Errorf("invalid environment configuration: %w", err)
	}
	return cfg, nil
}
