# Setup & AI Harness Integration Guide

RepoQuiver is built for **zero-touch autonomous operation**: once initialized in a repository, your AI coding harness registers the MCP server, loads always-on operating rules, watches disk edits in real time, and executes post-edit sync hooks automatically without manual user prompting.

---

## 1. Automated One-Command Installation (Recommended)

### Option A: Cross-Platform Installer Script

Automatically detects Go 1.23+ or Node.js 22+, installs RepoQuiver, configures every detected AI harness in your workspace, and runs `doctor` verification:

```bash
# macOS / Linux
./install.sh --project /path/to/your/repo --harness auto

# Windows PowerShell
.\install.ps1 -Project "C:\path\to\your\repo" -Harness auto
```

### Option B: Unified CLI (`init` + `doctor`)

Use either the Go binary or the zero-dependency Node.js CLI directly:

```bash
# Go binary (after: go install github.com/kunalmalvi/repoquiver/cmd/repoquiver@latest)
repoquiver init --project /path/to/your/repo --harness auto
repoquiver doctor --project /path/to/your/repo

# Node.js 22+ (no Go toolchain required)
node /path/to/repoquiver/server/cli.ts init --project /path/to/your/repo --harness auto
node /path/to/repoquiver/server/cli.ts doctor --project /path/to/your/repo
```

**Supported `--harness` values:** `auto` (default — detects installed harnesses on the host & workspace plus `AGENTS.md`), `all` (configures all 5 harnesses), `claude`, `cursor`, `windsurf`, `vscode`, `universal`.

**Supported `--transport` values:** `stdio-node` (default in Node CLI), `stdio-go` (default in Go CLI), `http` (requires `--server-url`, default `http://localhost:3000`).

### Option C: Live Web Workbench One-Click Bootstrap

Start the workbench (`npm run dev`), open `http://localhost:3000`, navigate to **AI Harness**, select your transport, and click **Auto-Detect & Install** (or **Install All 5**).

### Option D: AI Coding Agent Self-Installation

Point any AI coding agent with terminal/file tools to [`llms.txt`](llms.txt) (or `http://localhost:3000/llms.txt` when the server is running):

> Read `llms.txt`, run `init --project . --harness auto --json` and `doctor --project . --json`, then operate RepoQuiver autonomously (`get_harness_brief`, `analyze_impact`, `sync_after_edit`) on every task.

---

## 2. How Non-Destructive Merging Works

Running `repoquiver init` or clicking **Install** in the workbench never overwrites your existing setup:

- **JSON configs** (`.mcp.json`, `.cursor/mcp.json`, `.windsurf/mcp.json`, `.vscode/mcp.json`, `.claude/settings.json`): merges only the `repoquiver` server entry and deduplicates only RepoQuiver's `PostToolUse` hook, preserving all other MCP servers and hooks.
- **Markdown rules** (`CLAUDE.md`, `.windsurfrules`, `.github/copilot-instructions.md`, `AGENTS.md`): updates only the section bounded by `<!-- REPOQUIVER:AUTO:START -->` and `<!-- REPOQUIVER:AUTO:END -->`, leaving all custom team notes intact.

---

## 3. Manual Per-Harness Configuration Reference

If your organization manages dotfiles manually, use these exact configurations (always prefer absolute paths).

### Claude Code

1. `.mcp.json` (stdio with Go binary — or swap `command`/`args` for Node stdio or HTTP):

```json
{
  "mcpServers": {
    "repoquiver": {
      "command": "repoquiver",
      "args": ["--project", "/absolute/path/to/your/repo"],
      "env": {
        "PROJECT_PATH": "/absolute/path/to/your/repo",
        "WATCH": "true"
      }
    }
  }
}
```

2. `.claude/settings.json` — **offline-capable** `PostToolUse` hook (no web server required):

```json
{
  "hooks": {
    "PostToolUse": [
      {
        "matcher": "Edit|Write|MultiEdit",
        "hooks": [
          {
            "type": "command",
            "command": "repoquiver sync --project \"/absolute/path/to/your/repo\" --summary \"PostToolUse auto-sync\" >/dev/null 2>&1 || true"
          }
        ]
      }
    ]
  }
}
```

*(For Node.js stdio, replace `repoquiver sync ...` with `node "/path/to/repoquiver/server/cli.ts" sync --project "/absolute/path/to/your/repo" --trigger post-edit-hook`. For HTTP transport, `init --transport http` wires `POST http://localhost:3000/api/harness/sync`.)*

3. Alternatively, register via the Claude CLI:

```bash
claude mcp add repoquiver -- repoquiver --project /absolute/path/to/your/repo
```

### Cursor

`.cursor/mcp.json` (paired with `.cursor/rules/repoquiver.mdc` containing `alwaysApply: true`):

```json
{
  "mcpServers": {
    "repoquiver": {
      "command": "node",
      "args": ["/absolute/path/to/repoquiver/server/mcpStdio.ts", "--project", "/absolute/path/to/your/repo"],
      "env": {
        "PROJECT_PATH": "/absolute/path/to/your/repo",
        "WATCH": "true"
      }
    }
  }
}
```

### Windsurf

`.windsurf/mcp.json` (paired with `.windsurfrules`):

```json
{
  "mcpServers": {
    "repoquiver": {
      "command": "repoquiver",
      "args": ["--project", "/absolute/path/to/your/repo"]
    }
  }
}
```

### VS Code / GitHub Copilot

VS Code requires `"servers"` in `.vscode/mcp.json` (paired with `.github/copilot-instructions.md`):

```json
{
  "servers": {
    "repoquiver": {
      "command": "node",
      "args": ["/absolute/path/to/repoquiver/server/mcpStdio.ts", "--project", "${workspaceFolder}"]
    }
  }
}
```

### Claude Desktop

Edit `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS), `%APPDATA%\Claude\claude_desktop_config.json` (Windows), or `~/.config/Claude/claude_desktop_config.json` (Linux):

```json
{
  "mcpServers": {
    "repoquiver": {
      "command": "/absolute/path/to/repoquiver",
      "args": ["--project", "/absolute/path/to/your/repo"]
    }
  }
}
```

### Streamable HTTP MCP (Codex CLI, Cline, Roo Code, OpenCode, Custom Agents)

With the workbench server running (`npm run dev` or `NODE_ENV=production npm start`):

```json
{
  "mcpServers": {
    "repoquiver": {
      "type": "http",
      "url": "http://localhost:3000/mcp"
    }
  }
}
```

Agents can inspect capabilities dynamically at `GET http://localhost:3000/.well-known/mcp.json` and `GET http://localhost:3000/llms.txt`.

---

## 4. Verification & Diagnostics

Run the built-in health check:

```bash
# Node.js
node server/cli.ts doctor --project /path/to/your/repo

# Go binary
repoquiver doctor --project /path/to/your/repo
```

Or test the live MCP handshake directly:

```bash
# Streamable HTTP
curl -fsS http://localhost:3000/mcp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"verify","version":"1.0"}}}'

# Stdio (Go or Node)
printf '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"verify","version":"1.0"}}}\n{"jsonrpc":"2.0","id":2,"method":"tools/list"}\n' \
  | node server/mcpStdio.ts --project /path/to/your/repo
```

Expected result: `"serverInfo":{"name":"RepoQuiver","version":"1.3.0"}` and **40** registered tools.

---

## 5. Troubleshooting

| Symptom | Cause & Resolution |
|---------|--------------------|
| Client cannot spawn `repoquiver` | Provide the full binary path (`$(go env GOPATH)/bin/repoquiver`) or use `--transport stdio-node` with Node.js 22+. |
| `0` files indexed | RepoQuiver indexes **16 languages** (Go, TypeScript, JavaScript, Python, Rust, Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL). Verify `--project` points to the repository root and files are not excluded by `.gitignore` or larger than 1 MiB. |
| Git tools return an error | Confirm `git` is on `PATH` and the target directory is inside a Git repository (`doctor` reports Git status). |
| Two Go processes open the same repo | BadgerDB locks `<project>/.repoquiver/`; the second process automatically falls back to an in-memory index and stays operational. |
| OS file-watch limit reached on massive monorepos | Pass `--watch=false` or `WATCH=false`. On-demand mtime/size rescans (`--refresh-interval 2s`) continue keeping queries fresh automatically. |
| Need protocol/indexer debug output | Run with `--verbose` (`VERBOSE=true`). All diagnostic logs go to `stderr` so `stdout` JSON-RPC frames remain uncorrupted. |
