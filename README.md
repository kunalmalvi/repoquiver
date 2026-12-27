<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="brand/logo-light.svg" />
    <img src="brand/logo.svg" alt="RepoQuiver — Codebase Intelligence MCP Server" width="320" />
  </picture>
</p>

<p align="center">
  <a href="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml"><img src="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="go.mod"><img src="https://img.shields.io/badge/Go-1.26%2B-00ADD8?logo=go&logoColor=white" alt="Go 1.26+" /></a>
  <a href="API.md"><img src="https://img.shields.io/badge/MCP-Stdio%20%2B%20HTTP%20Proxy-1E293B" alt="MCP Protocol" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue.svg" alt="License: MIT" /></a>
</p>

**RepoQuiver** is a local-first, **single-engine Go** [Model Context Protocol](https://modelcontextprotocol.io) (MCP) server for AI coding agents. Point it at any software repository and it continuously indexes source code across **16 languages**, builds a local import graph with PageRank centrality and cycle detection, and exposes **40 MCP tools**, **5 live MCP resources**, and **3 autonomous workflow prompts** over stdio.

> **Single Authoritative Engine ([ADR 0001](docs/adr/0001-authoritative-engine.md)):** The native Go binary (`cmd/repoquiver`) is the **only codebase intelligence engine**. It requires zero Node.js, Bun, npm, or browser dependencies. The optional React/TypeScript workbench (`src/` + `server.ts`) is strictly a thin presentation client over the Go stdio MCP server; if the Go binary is not installed, the workbench displays a clear connection diagnostic instead of falling back to an independent TypeScript indexer.

---

## Core Engineering Philosophy

**Do not make AI agents read more code. Help them retrieve the right code, dependency relationships, and historical context.**

Once configured via `repoquiver init`, supported AI coding harnesses (**Claude Code**, **Cursor**, **Windsurf**, **VS Code / GitHub Copilot**, **Codex CLI**, **Cline**, **Roo Code**, **OpenCode**, and generic MCP clients) use RepoQuiver during development tasks:

1. **Orient quickly**: Read `repoquiver://brief` or call `get_harness_brief` for the PageRank architectural skeleton, recent project memory, git branch state, and storage health.
2. **Pack focused context**: Call `get_task_context` (BM25 + 1-hop import expansion packed within an approximate `~chars/4` token budget) instead of scanning raw directories.
3. **Check blast radius before edits**: Use `find_symbol`, `find_references`, and `analyze_impact` to inspect callers, transitive dependents, affected tests, and git co-change coupling.
4. **Synchronize after edits**: Live `fsnotify` watching (all 16 languages, editor temp-file filtering, overflow recovery reconciliation) keeps the index fresh on disk save, while `sync_after_edit` (and offline `PostToolUse` hooks) re-indexes touched files, runs heuristic checks and import-cycle checks, lists affected tests, and persists project memory.

---

## Architecture Overview

```text
             AI CODING HARNESS
     Claude Code / Codex / Cursor / etc.
                    |
                    | MCP Protocol (stdio)
                    v
         +----------------------+
         |  REPOQUIVER GO CORE  |  <-- Single Authoritative Engine
         |  (cmd/repoquiver)    |
         |  • MCP Server (40/5/3)
         |  • Indexer & Parsers (16 langs)
         |  • Dependency Graph & PageRank
         |  • BM25 + Concept Search
         |  • Context Packer & Impact Analysis
         |  • Git Analyzer & Heuristic Scanner
         |  • fsnotify Watcher + Reconciliation
         |  • BadgerDB Local Storage
         |  • Harness Installer CLI
         +----------+-----------+
                    |
        +-----------+-----------+
        |                       |
        v                       v
  Local Repository       .repoquiver/
  Source & Git History   BadgerDB + Sessions
        |
        | (Optional, Go-backed stdio bridge only)
        v
  React Workbench (src/ + server.ts)
```

---

## Honest Capabilities & Transparency

RepoQuiver avoids overstated claims and explicitly documents its real engineering boundaries:

| Area | Actual Implementation | Disclosure & Limitations |
|------|-----------------------|--------------------------|
| **Language Parsing (16)** | **Tier 1:** Go (`go/ast` standard compiler AST). **Tier 2:** TypeScript, JavaScript, Python, Rust (Tree-sitter syntax trees, pure Go). **Tier 3:** Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL (regex/line heuristics). | Non-Go parsers do not execute a full compiler type-checker. See [Language Support Matrix](docs/engineering/language-support-matrix.md). |
| **Search (`semantic_search`, `search_codebase`)** | BM25 lexical scoring + deterministic engineering-concept query expansion (`auth`, `db`, `cache`, etc.). | Not vector/embedding search; zero external LLM/API calls; 100% deterministic and offline. |
| **Token Budgets (`estimate_tokens`, `get_task_context`)** | Fast approximate heuristic (`~4 characters per token`). | Approximate relative budgeting, not model-specific BPE tokenization. |
| **Static Checks (`detect_patterns`, `sync_after_edit`)** | Heuristic pattern scanner (hardcoded secrets, SQLi/CMDi sinks, insecure TLS, weak crypto, swallowed errors, complexity, import cycles). | Screening aid only—does not guarantee security or replace SAST, compilers, or test suites. Matched secret literals are redacted as `[REDACTED]`. |
| **Storage (`<project>/.repoquiver/`)** | Embedded BadgerDB with generation manifests and process lock awareness (`internal/datadir`). | If another process locks the index DB, RepoQuiver degrades explicitly to memory-only mode and reports `degraded memory-only` with the reason in `doctor` and `get_harness_brief`. |
| **Go / MCP SDK Versions** | Declared `go 1.26` and `github.com/mark3labs/mcp-go v1.10.0` in `go.mod`. | Tool calls are processed one at a time. |

---

## Installation & Harness Setup

### 1. Native Go Binary (Authoritative — Required)

Requires **Go 1.26+** (or a prebuilt binary from [GitHub Releases](https://github.com/kunalmalvi/repoquiver/releases)):

```bash
go install github.com/kunalmalvi/repoquiver/cmd/repoquiver@latest

# Preview harness changes without writing files
repoquiver init --project /path/to/your/repo --harness auto --dry-run

# Non-destructively configure detected AI harnesses and verify health
repoquiver init --project /path/to/your/repo --harness auto
repoquiver doctor --project /path/to/your/repo

# Cleanly reverse all RepoQuiver config entries and marked rule blocks anytime
repoquiver uninstall --project /path/to/your/repo --harness all
```

### 2. Cross-Platform Installer Scripts (Go Binary)

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver

# macOS / Linux (supports --dry-run and --uninstall)
./install.sh --project /path/to/your/repo --harness auto

# Windows PowerShell (supports -DryRun and -Uninstall)
.\install.ps1 -Project "C:\path\to\your\repo" -Harness auto
```

### 3. Optional Local Web Workbench (Bun — Thin Go Client)

The optional browser UI requires the Go `repoquiver` binary on `PATH` (or `REPOQUIVER_BIN=/path/to/repoquiver`):

```bash
bun install --frozen-lockfile
bun run dev   # http://localhost:3000 (strictly connects to the Go binary; no TS fallback engine)
```

---

## MCP Surface (Authoritative Go Core)

| Surface | Count | Highlights |
|---------|-------|------------|
| **MCP Tools** | **40** | `get_harness_brief`, `sync_after_edit`, `get_repo_map`, `find_symbol`, `find_references`, `analyze_impact`, `review_changes`, `get_task_context`, `search_codebase`, `semantic_search`, `detect_patterns`, 9 Git tools, 5 Session tools, 3 Token tools, 2 Monorepo tools, 4 Cross-Project History tools |
| **Live MCP Resources** | **5** | `repoquiver://brief`, `repoquiver://repo-map`, `repoquiver://audit`, `repoquiver://sync-history`, `repoquiver://git-status` |
| **Workflow Prompts** | **3** | `autonomous-start`, `safe-change-workflow`, `post-edit-sync` |

Complete parameter tables and JSON-RPC examples live in [API.md](API.md).

---

## Type-Aware References (optional)

By default, references are matched by name, so two methods called `Close` are mixed together. With language servers enabled, `find_references` and symbol-level `analyze_impact` report only the usages of the definition you ask about.

| Language | Install |
|---|---|
| Go | `go install golang.org/x/tools/gopls@latest` |
| TypeScript, JavaScript | `npm install -g typescript@5 typescript-language-server` |
| Python | `npm install -g pyright` |
| Rust | `rustup component add rust-analyzer` |

Turn it on with `repoquiver init --lsp`, the `--lsp` flag, or `REPOQUIVER_LSP=1`. Check what was found with `repoquiver doctor`.

**Enable it only for projects you trust.** Language servers can execute code from the project. RepoQuiver disables Rust build scripts and procedural macros, overrides compiler wrappers and toolchain files, ignores programs that the project supplies (including through `PATH`), and tells Go not to fetch modules. It does not sandbox the servers or control their network access, and repositories cloned in the web workbench never use them.

- A server only sees what its project settings include (build tags, `tsconfig.json`, Cargo features). Name matches it did not report are listed separately as "matched by name only", so check them before treating code as unused.
- Without a server for a language, or if it cannot answer, results are name matches and the output says why.
- `review_changes` always matches by name.
- The first query waits while the server loads the project. Servers can use gigabytes of memory on large projects and stop after 10 idle minutes.
- Results depend on the project's dependencies being installed.

## Security & Local-First Privacy

- **100% Local Execution**: No cloud accounts, telemetry, or external AI API calls.
- **Secret File Denylist**: `.env`, `.env.*` (excluding `.env.example`/`.sample`/`.template`/`.dist`), private keys (`*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`), and credential stores (`.npmrc`, `.netrc`, `credentials.json`, `service-account*.json`) are excluded from indexing, file watching, and direct file reads.
- **Secret Redaction**: Matched `HardcodedSecret` lines redact credential values as `[REDACTED]`.
- **Workspace Confinement**: Canonical path + symlink realpath validation blocks traversal outside the active project root.
- **Safe Git Subprocess Execution**: Explicit argument vectors (never shell interpolation), leading-`-` rejection, 30s timeouts, `GIT_TERMINAL_PROMPT=0`, and 16 MiB bounded stdout reads.
- **SSRF-Hardened Workbench Clone**: Restricts optional workbench clone URLs to public `https://` hosts and rejects loopback, RFC 1918 private networks, link-local metadata (`169.254.169.254`), `.local`/`.internal`, and embedded credentials.

See [SECURITY.md](SECURITY.md) and [docs/security/threat-model.md](docs/security/threat-model.md).

---

## CLI Subcommands & Configuration

```bash
repoquiver serve [--project <dir>]                                          # Default MCP stdio server
repoquiver init [--project <dir>] [--harness auto|all|claude|cursor|...] [--dry-run] [--json]
repoquiver uninstall [--project <dir>] [--harness auto|all|claude|...] [--dry-run] [--json]
repoquiver sync [--project <dir>] [--files a,b] [--summary "..."] [--json]
repoquiver doctor [--project <dir>] [--json]
```

Precedence: CLI flags > Environment variables > YAML config (`--config`) > Defaults.

| Flag (Go) | Environment | Default | Description |
|-----------|-------------|---------|-------------|
| `--project` | `PROJECT_PATH` | `.` | Repository root to index |
| `--watch` | `WATCH` | `true` | Live `fsnotify` watching (`--watch=false` to disable) |
| `--refresh-interval` | `REFRESH_INTERVAL` | `2s` | Max staleness before query mtime/size rescans |
| `--config` | `CONFIG_PATH` | — | Optional YAML config path |
| `--verbose` | `VERBOSE` | `false` | Diagnostic logs to `stderr` only |
| — | `WORKERS` | CPU count | Parser workers (1–64) |
| — | `HISTORY_DIR` | OS config dir | Cross-project history directory |
| — | `REPOQUIVER_BIN` | auto-detected | Explicit Go binary path for optional workbench bridge |

---

## Documentation

| Category | Documents |
|----------|-----------|
| **Core Guides** | [SETUP.md](SETUP.md) · [API.md](API.md) · [ARCHITECTURE.md](ARCHITECTURE.md) · [BUILD.md](BUILD.md) · [DEMO.md](DEMO.md) · [llms.txt](llms.txt) |
| **Architecture & ADRs** | [ADR 0001: Single Authoritative Go Engine](docs/adr/0001-authoritative-engine.md) · [System Overview](docs/architecture/system-overview.md) · [Indexing Pipeline](docs/architecture/indexing-pipeline.md) · [Graph Model](docs/architecture/graph-model.md) · [Search Model](docs/architecture/search-model.md) · [Context Packing](docs/architecture/context-packing.md) |
| **Engineering Audits** | [Remediation Report](docs/engineering/remediation-report.md) · [Repository Audit](docs/engineering/repository-audit.md) · [Feature Completeness](docs/engineering/feature-completeness.md) · [Language Support Matrix](docs/engineering/language-support-matrix.md) · [Performance Benchmarks](docs/engineering/performance-benchmarks.md) · [Roadmap](docs/engineering/implementation-roadmap.md) |
| **Harness Guides** | [Claude Code](docs/integrations/claude-code.md) · [Codex CLI](docs/integrations/codex.md) · [Cursor](docs/integrations/cursor.md) · [Windsurf](docs/integrations/windsurf.md) · [VS Code Copilot](docs/integrations/vscode-copilot.md) · [Generic MCP](docs/integrations/generic-mcp.md) |
| **Security & Governance** | [SECURITY.md](SECURITY.md) · [Threat Model](docs/security/threat-model.md) · [Privacy](docs/security/privacy.md) · [Path Confinement](docs/security/path-confinement.md) · [CONTRIBUTING.md](CONTRIBUTING.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · [CHANGELOG.md](CHANGELOG.md) |

## License

MIT — see [LICENSE](LICENSE).
