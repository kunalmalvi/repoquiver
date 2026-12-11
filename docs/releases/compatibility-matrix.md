# Compatibility Matrix

## Runtime & Platform Support

| Platform | Go Binary (`cmd/repoquiver`) | Optional Workbench (Node.js 22+) | Notes |
|----------|------------------------------|----------------------------------|-------|
| **Linux (`amd64`, `arm64`)** | Supported (static binary, CI tested) | Supported (CI tested) | Primary CI & Docker target |
| **macOS (`amd64`, `arm64`)** | Supported (static binary, CI tested) | Supported | Native Apple Silicon & Intel builds |
| **Windows (`amd64`, `arm64`)** | Supported (static `.exe`, CI tested) | Supported | PowerShell installer (`install.ps1`) |

## Protocol & Toolchain Versions

| Dependency | Minimum Version | Purpose |
|------------|-----------------|---------|
| **Go** | `1.23+` | Building the authoritative native binary (`go.mod`) |
| **MCP Protocol** | `2024-11-05` | JSON-RPC 2.0 stdio and Streamable HTTP (`POST /mcp`) |
| **Git** | `2.20+` (optional) | Git intelligence tools (`get_git_blame`, `get_code_hotspots`, `review_changes`, etc.) |
| **Bun** | `1.4+` (optional) | Required only for the optional local thin web workbench (`bun.lock`); never required for the Go MCP binary |

## Supported AI Coding Harnesses

| Harness | Auto-Detect | Non-Destructive `init` | Reversible `uninstall` | Transport |
|---------|-------------|------------------------|------------------------|-----------|
| **Claude Code** | Yes | `.mcp.json`, `.claude/settings.json`, `CLAUDE.md` | Yes | `stdio-go` (default), `http` |
| **Cursor** | Yes | `.cursor/mcp.json`, `.cursor/rules/repoquiver.mdc` | Yes | `stdio-go` (default), `http` |
| **Windsurf** | Yes | `.windsurf/mcp.json`, `.windsurfrules` | Yes | `stdio-go` (default), `http` |
| **VS Code / Copilot** | Yes | `.vscode/mcp.json`, `.github/copilot-instructions.md` | Yes | `stdio-go` (default), `http` |
| **Codex CLI / Universal** | Yes | `.mcp.json`, `AGENTS.md` | Yes | `stdio-go` (default), `http` |
