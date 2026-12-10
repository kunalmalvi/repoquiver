# RepoQuiver

An autonomous, self-managing [Model Context Protocol](https://modelcontextprotocol.io) (MCP) server and live codebase intelligence workbench for AI coding assistants. Point it at a repository and it automatically indexes source files across **16 languages**, watches the filesystem in real time, builds a local import graph with PageRank centrality, and exposes **40 MCP tools**, **5 live MCP resources**, and **3 autonomous workflow prompts** — with zero manual indexing or user prompting required.

Available in three deployment modes:
- **Go MCP stdio binary (`repoquiver`)** — single native executable with BadgerDB persistence and `fsnotify` auto-watching.
- **Zero-dependency Node.js MCP stdio server (`node server/mcpStdio.ts`)** — runs directly on Node 22+ with no Go toolchain required.
- **Streamable HTTP MCP server + Live Web Workbench (`npm run dev` / `npm start`)** — serves JSON-RPC 2.0 at `POST /mcp` alongside a 9-view interactive workbench on `http://localhost:3000`.

Works with **Claude Code**, **Cursor**, **Windsurf**, **VS Code / GitHub Copilot**, **Claude Desktop**, **Codex CLI**, **Cline**, and any MCP client.

## What makes it autonomous & effective

- **Zero-touch AI harness lifecycle**: MCP `initialize` instructions, generated always-on agent rules (`CLAUDE.md`, `.cursor/rules/repoquiver.mdc`, `.windsurfrules`, `.github/copilot-instructions.md`, `AGENTS.md`), and Claude Code `PostToolUse` hooks teach the AI harness to orient itself (`get_harness_brief` / `repoquiver://brief`), check blast radius before edits (`analyze_impact`), and call `sync_after_edit` after every edit without asking the user.
- **Always-on live filesystem watching**: Auto-watch is enabled by default (`--watch=true` in Go and automatic in Node). Every file creation, edit, or deletion incrementally updates the symbol index and import graph; queries also perform mtime/size staleness checks so searches never return stale code.
- **Post-edit auto-verification & persistent memory**: `sync_after_edit` re-indexes touched files, rebuilds the import graph, scans for newly introduced security/quality regressions and circular import cycles, lists affected test files, and records persistent project memory across AI sessions.
- **PageRank repo maps & token-budgeted context packing**: `get_repo_map` ranks files by import-graph centrality into an architectural skeleton; `get_task_context` expands top search hits by 1 hop in the import graph and packs full files, symbol-boundary excerpts, and signature outlines into an exact token budget.
- **16 languages & precision navigation**: `find_symbol` (supporting qualified `Type.Method` / `Type::method` lookup and `include_body=true`), `find_references` (word-boundary, comment/string-aware, tagged with enclosing caller), `analyze_impact` (transitive dependents, callers, affected tests, git co-change coupling), and `review_changes`.
- **Interactive Web Workbench**: Inspect PageRank maps, run live symbol/reference/impact queries, audit security & circular imports, switch or clone repositories, and one-click install zero-touch AI harness configs from the **AI Harness** view.

## Quick start

### Option 1: Live Web Workbench + HTTP / Node.js MCP (no Go required)

Requires **Node.js 22+**:

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver
npm install
npm run dev
```

Open `http://localhost:3000` to use the interactive workbench, or connect any MCP client directly to:
- **Streamable HTTP MCP**: `http://localhost:3000/mcp`
- **Node.js stdio MCP**: `node /absolute/path/to/repoquiver/server/mcpStdio.ts --project /path/to/your/project`

Open the **AI Harness** view in the workbench to generate or one-click install project MCP configs, autonomous agent rules, and `PostToolUse` hooks for Claude Code, Cursor, Windsurf, VS Code / Copilot, or Universal HTTP clients.

### Option 2: Native Go MCP Binary

Requires **Go 1.23+**:

```bash
go install github.com/kunalmalvi/repoquiver/cmd/repoquiver@latest
repoquiver --version
repoquiver --list-tools   # prints all 40 MCP tool names
```

Or build from source:

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver
make build
./repoquiver --project /path/to/your/project
```

> Auto-watching (`--watch`) is **enabled by default**. Pass `--watch=false` (or `WATCH=false`) if you prefer on-demand query rescans only.

## Connecting to AI Coding Harnesses

Full client-by-client setup, rules, hooks, and troubleshooting are in [SETUP.md](SETUP.md).

### Claude Code (zero-touch MCP + PostToolUse hook + rules)

Add `.mcp.json` in your repository (or click **Install** in the workbench's **AI Harness** view):

```json
{
  "mcpServers": {
    "repoquiver": {
      "command": "repoquiver",
      "args": ["--project", "/absolute/path/to/your/project"]
    }
  }
}
```

Or using the zero-dependency Node.js stdio server:

```json
{
  "mcpServers": {
    "repoquiver": {
      "command": "node",
      "args": ["/absolute/path/to/repoquiver/server/mcpStdio.ts", "--project", "/absolute/path/to/your/project"]
    }
  }
}
```

Or using the live Streamable HTTP endpoint:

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

You can also register via the Claude CLI:

```bash
claude mcp add repoquiver -- repoquiver --project /absolute/path/to/your/project
```

### Cursor, Windsurf, VS Code / Copilot, Claude Desktop

- **Cursor**: `.cursor/mcp.json` + `.cursor/rules/repoquiver.mdc` (`alwaysApply: true`).
- **Windsurf**: `.windsurf/mcp.json` + `.windsurfrules`.
- **VS Code / Copilot**: `.vscode/mcp.json` (uses `"servers"`) + `.github/copilot-instructions.md`.
- **Universal (Codex CLI, Cline, Roo Code, OpenCode)**: `AGENTS.md` + `.mcp.json` pointing to `http://localhost:3000/mcp` or stdio.

## How the Autonomous Workflow Works

Once connected, the AI assistant manages RepoQuiver automatically:

1. **Session Start**: Calls `get_harness_brief()` (or reads `repoquiver://brief`) to load the PageRank architecture skeleton, recent AI memory, active git branch/worktree state, and index health in one call.
2. **Task Orientation**: Calls `get_task_context(task, file_path)` to receive token-budgeted full files, symbol excerpts, and signature outlines instead of scanning files manually.
3. **Navigation & Pre-Edit Safety**: Uses `find_symbol`, `find_references`, and `analyze_impact` to inspect exact definitions, callers, transitive dependents, and affected tests before touching shared code.
4. **Automatic Post-Edit Sync**: Live filesystem watchers incrementally update the index as edits hit disk, and the AI calls `sync_after_edit(files, summary)` immediately after finishing edits to rebuild the import graph, check for security/quality regressions and circular imports, identify affected tests, and save persistent memory for future sessions.

## MCP Surface: 40 Tools, 5 Resources, 3 Prompts

Complete parameter and return specifications are in [API.md](API.md).

### Tools (40)

| Group | Tools |
|-------|-------|
| **Autonomous Lifecycle** | `get_harness_brief`, `sync_after_edit` |
| **Architecture & Navigation** | `get_repo_map`, `find_symbol`, `find_references`, `analyze_impact`, `review_changes` |
| **Search & Context Packing** | `get_task_context`, `search_codebase`, `get_related_files`, `get_project_graph`, `get_file_context`, `index_project` |
| **Analysis** | `analyze_code`, `semantic_search`, `get_code_summary`, `detect_patterns` |
| **Git Intelligence** | `get_git_info`, `get_commits`, `get_file_history`, `get_git_blame`, `get_code_hotspots`, `search_commits`, `get_contributors`, `get_diff`, `get_changed_files` |
| **Sessions & Memory** | `create_session`, `get_session`, `list_sessions`, `add_message`, `get_conversation_history` |
| **Tokens** | `estimate_tokens`, `optimize_context`, `get_token_stats` |
| **Monorepo** | `detect_monorepo`, `get_project_info` |
| **Cross-Project History** | `list_projects`, `search_projects`, `register_project`, `get_project_activity` |

### MCP Resources

| URI | MIME Type | Availability | Description |
|-----|-----------|--------------|-------------|
| `repoquiver://brief` | `text/markdown` | Go stdio + Node HTTP/stdio | Zero-input autonomous startup brief (PageRank map, AI memory, git state, health) |
| `repoquiver://repo-map` | `text/plain` | Go stdio + Node HTTP/stdio | Token-budgeted architectural skeleton ranked by PageRank centrality |
| `repoquiver://audit` | `application/json` | Node HTTP/stdio | Live JSON report of security/quality findings, complexity hotspots, import cycles, and unreferenced modules |
| `repoquiver://sync-history` | `application/json` | Node HTTP/stdio | Recent automatic file-watcher updates and post-edit `sync_after_edit` verification events |
| `repoquiver://git-status` | `text/plain` | Node HTTP/stdio | Active branch, remotes, and uncommitted working tree files |

### MCP Prompts (Node HTTP/stdio)

- `autonomous-start` — Bootstraps a task with the live repository brief and autonomous operating instructions.
- `safe-change-workflow` — Runs pre-edit blast-radius impact checks followed by post-edit `sync_after_edit`.
- `post-edit-sync` — Triggers immediate symbol-graph refresh, regression/cycle verification, and persistent memory update.

## Supported Languages (16)

| Language | Extensions | Parser & Symbol Extraction |
|----------|------------|----------------------------|
| Go | `.go` | Native Go AST (`go/ast` in Go; structured parser in Node): functions, methods, receivers, structs, interfaces, types, imports |
| TypeScript | `.ts`, `.tsx`, `.mts`, `.cts` | Functions, arrow exports, classes, methods, interfaces, type aliases, enums, ESM/CJS imports + `tsconfig.json` paths |
| JavaScript | `.js`, `.jsx`, `.mjs`, `.cjs` | Functions, classes, methods, CommonJS `require`, ESM imports/exports |
| Python | `.py`, `.pyi` | Classes, methods, sync/async functions, decorators, relative & absolute imports |
| Rust | `.rs` | `fn`, `struct`, `enum`, `trait`, `impl` methods, `type`, `mod`/`use` imports |
| Java | `.java` | Classes, interfaces, records, enums, methods, `import` statements |
| C / C++ | `.c`, `.h`, `.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`, `.hxx` | Structs, classes, namespaces, enums, functions, `#include` local resolution |
| C# | `.cs` | Classes, interfaces, structs, records, enums, methods, `using` declarations |
| Ruby | `.rb` | Modules, classes, methods, `require` / `require_relative` |
| PHP | `.php` | Classes, interfaces, traits, functions, `use` / `require` / `include` |
| Kotlin | `.kt`, `.kts` | Classes, interfaces, objects, functions, `import` statements |
| Swift | `.swift` | Classes, structs, protocols, enums, actors, `func`, `import` |
| Protobuf | `.proto` | `service`, `rpc`, `message`, `enum`, `import` |
| GraphQL | `.graphql`, `.gql` | `type`, `interface`, `input`, `enum`, `union`, `scalar` |
| SQL | `.sql` | `CREATE TABLE`, `CREATE VIEW`, `CREATE FUNCTION`, `CREATE PROCEDURE`, `CREATE TYPE` |

Files outside those 16 languages are not indexed. Binary files, minified files (average line length > 400 bytes), files larger than 1 MiB, `.git`, `node_modules`, `vendor`, `dist`, `build`, and paths matching `.gitignore` are skipped automatically.

## Configuration

Every setting can be passed as a flag (Go binary), an environment variable, or a YAML config file (`--config path.yaml`). Precedence is: flags > environment > YAML file > defaults.

| Flag (Go) | Environment | YAML key | Default | Purpose |
|-----------|-------------|----------|---------|---------|
| `--project` | `PROJECT_PATH` | `project_path` | `.` | Project directory to index |
| `--config` | `CONFIG_PATH` | — | — | Path to a YAML config file |
| `--watch` | `WATCH` | `watch` | `true` | Watch files for changes automatically (pass `--watch=false` or `WATCH=false` to disable) |
| `--refresh-interval` | `REFRESH_INTERVAL` | `refresh_interval` | `2s` | Minimum time between on-demand mtime/size rescans (`0` = every query, `off` = disable) |
| `--verbose` | `VERBOSE` | `verbose` | `false` | Debug logging to stderr |
| — | `WORKERS` | `workers` | CPU count | Parser workers (1–64, Go binary) |
| — | `HISTORY_DIR` | `history_dir` | OS config dir | Directory for cross-project history |
| — | `PORT` | — | `3000` | Port for the Express/Vite workbench & HTTP `/mcp` server |
| — | `REPOQUIVER_BIN` | — | — | Optional path to a compiled Go `repoquiver` binary for hybrid bridge mode |

## Data on disk

- **Per-project index & sessions**: Stored under `<project>/.repoquiver/` (Go BadgerDB index + sessions, and Node autonomous memory/sync store). Add `.repoquiver/` to `.gitignore`.
- **Cross-project history**: Stored in `HISTORY_DIR` (defaults to the OS user config directory under `repoquiver/history`).

## Project layout

```text
cmd/repoquiver/          Go MCP CLI entry point and flags
internal/
  config/                YAML, env, and flag configuration (Watch defaults to true)
  context/               Task-context ranking and search scoring
  contextpack/           Token-budgeted full/excerpt/outline packer
  datadir/               Per-project data directory and file locking
  git/                   Git CLI wrapper (history, diff, blame, hotspots, co-change)
  graph/                 Dependency graph and PageRank centrality
  indexer/               Parallel scanner, incremental refresh, import resolver, search
  mcp/                   40 MCP tool specs, autonomous instructions, handlers, resources
  monorepo/              Sub-project and workspace detection
  parser/                Go, JS/TS, Python, Rust, and 11-language generic parsers
  project/               Cross-project history index
  session/               Persistent conversation sessions
  smartsearch/           Static security/quality patterns, complexity, summaries, concepts
  storage/               BadgerDB persistent storage
  token/                 Token estimator and context optimizer
  watcher/               fsnotify filesystem watcher
pkg/types/               Shared Go domain types
server.ts                Express + Vite workbench server and Streamable HTTP POST /mcp
server/
  engine.ts              Zero-dependency 16-language TypeScript engine + auto-watch + audit
  mcpBridge.ts           Hybrid runtime (native engine + optional Go stdio bridge)
  mcpProtocol.ts         JSON-RPC 2.0 MCP handler (40 tools, 5 resources, 3 prompts)
  mcpStdio.ts            Standalone Node.js MCP stdio server
  harnessConfig.ts       Autonomous harness config, agent rule, and hook generator/installer
  toolSchemas.ts         JSON Schema definitions for all 40 MCP tools
  engine.test.ts         Node unit tests for indexing, search, sync_after_edit, and harness rules
src/                     React + Tailwind interactive 9-view workbench UI
demo/                    Sample files with deliberate issues for testing analysis tools
```

## Development & Testing

```bash
# Go MCP server
go test -race ./...
go vet ./...
make build

# Node.js MCP runtime & React workbench
npm install
npm run lint          # TypeScript typecheck (tsc --noEmit)
npm test              # Node unit tests (engine + MCP output parsers)
npm run build         # Production Vite bundle
npm run dev           # Live dev server + HTTP /mcp on http://localhost:3000
```

## Documentation

- [API.md](API.md) — Full reference for all 40 MCP tools, 5 resources, 3 prompts, and HTTP/REST endpoints
- [SETUP.md](SETUP.md) — Step-by-step setup for Claude Code, Cursor, Windsurf, VS Code / Copilot, Claude Desktop, and HTTP MCP
- [ARCHITECTURE.md](ARCHITECTURE.md) — System design for the Go binary, Node.js engine, import graph, PageRank, and autonomous sync
- [BUILD.md](BUILD.md) — Building Go release binaries, Docker images, and the Node.js/React workbench
- [DEMO.md](DEMO.md) — Real tool outputs and autonomous workflow walkthroughs

## License

MIT — see [LICENSE](LICENSE).
