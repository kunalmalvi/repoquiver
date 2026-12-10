# Contributing to RepoQuiver

Thank you for contributing to RepoQuiver. Both the native Go MCP server (`cmd/`, `internal/`, `pkg/`) and the Node.js autonomous MCP runtime + React workbench (`server.ts`, `server/`, `src/`) share one strict **40-tool MCP contract** and must remain in parity.

## Development Prerequisites

- **Go 1.23+** (for the native Go binary and BadgerDB storage layer)
- **Node.js 22+** and **npm 10+** (for the standalone Node.js MCP runtime, CLI, and React workbench)
- **Git** (used by git intelligence tools and version stamping)

## Local Setup

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver
npm install
```

## Running Verification Suites

Before opening a pull request, run the full verification checks for the layers you modified:

```bash
# Go MCP server
go vet ./...
go test -race -count=1 ./...

# Node.js MCP runtime, CLI, and React workbench
npm run lint     # tsc --noEmit
npm test         # node:test unit & CLI integration tests
npm run build    # Vite production bundle
```

## Parity & Engineering Guidelines

1. **Tool Schema Parity**: If you add or modify an MCP tool, update:
   - Go registration and handler in `internal/mcp/tools.go` and `internal/mcp/handlers.go`
   - Node.js schema and execution in `server/toolSchemas.ts` and `server/engine.ts`
   - Tool count assertions in `internal/mcp/mcp_test.go`, `server/engine.test.ts`, and `.github/workflows/ci.yml`
   - Documentation in `API.md`, `README.md`, and `llms.txt`
2. **Non-Destructive Harness Merging**: Any change to `internal/harness/installer.go` or `server/harnessConfig.ts` must preserve existing user MCP entries, hooks, and markdown prose outside `<!-- REPOQUIVER:AUTO:START/END -->` markers.
3. **Path Security**: Every file or directory input accepted by an MCP tool or HTTP endpoint must be resolved and validated against the active workspace root.
4. **No Mock Data**: All tools, CLI commands, and workbench views must operate on real indexed workspace files and real git/analysis outputs.

## Pull Request Checklist

- [ ] Go tests (`go test -race ./...`) pass with no warnings
- [ ] Node.js checks (`npm run lint && npm test && npm run build`) pass
- [ ] Documentation (`README.md`, `API.md`, `SETUP.md`, `CHANGELOG.md`, `llms.txt`) reflects all behavioral changes
- [ ] Commits are scoped and clearly described
