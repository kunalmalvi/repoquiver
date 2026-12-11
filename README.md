<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="brand/logo-light.svg" />
    <img src="brand/logo.svg" alt="RepoQuiver — Autonomous Codebase Intelligence MCP Server" width="320" />
  </picture>
</p>

<p align="center">
  <a href="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml"><img src="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="go.mod"><img src="https://img.shields.io/badge/Go-1.23%2B-00ADD8?logo=go&logoColor=white" alt="Go 1.23+" /></a>
  <a href="API.md"><img src="https://img.shields.io/badge/MCP-2024--11--05-1E293B" alt="MCP 2024-11-05" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue.svg" alt="License: MIT" /></a>
</p>

**RepoQuiver** is a local-first, Go-authoritative [Model Context Protocol](https://modelcontextprotocol.io) (MCP) server for AI coding agents. Point it at any software repository and it continuously indexes source code across **16 languages**, builds a local import graph with PageRank centrality and cycle detection, and exposes **40 MCP tools**, **5 live MCP resources**, and **3 autonomous workflow prompts** over stdio (with an optional local HTTP workbench thin client).

> **Architecture Principle ([ADR 0001](docs/adr/0001-authoritative-engine.md)):** The native Go binary (`cmd/repoquiver`) is the **single authoritative codebase intelligence engine**. It operates with zero Node.js, npm, or browser requirements. The React/TypeScript web workbench is an optional local client that bridges directly to the Go binary when available (falling back to a local TS preview engine only when no Go binary is installed).

---

## Core Engineering Philosophy

**Do not make AI agents read more code. Help them retrieve the right code, dependency relationships, and historical context.**

Once configured via one-command `repoquiver init`, supported AI coding harnesses (**Claude Code**, **Cursor**, **Windsurf**, **VS Code / GitHub Copilot**, **Codex CLI**, **Claude Desktop**, **Cline**, **Roo Code**) operate RepoQuiver automatically:

1. **Orient on turn 1**: Read `repoquiver://brief` or call `get_harness_brief` for the PageRank architectural skeleton, recent AI session memory, git branch state, and storage health.
2. **Pack focused context**: Call `get_task_context` (BM25 + 1-hop import expansion packed into a fast `~approx chars/4` token budget) instead of sequentially scanning raw files.
3. **Check blast radius before edits**: Use `find_symbol`, `find_references`, and `analyze_impact` to inspect callers, transitive dependents, affected tests, and git co-change coupling.
4. **Synchronize after edits**: Live `fsnotify` watching keeps the index fresh on disk save, while `sync_after_edit` (and offline `PostToolUse` hooks) re-indexes touched files, runs heuristic static security/quality checks and import-cycle checks, lists affected tests, and updates persistent project memory.

---

## Honest Capabilities & Transparency

RepoQuiver is built for engineering trust and avoids overstated claims:

| Area | Actual Implementation | Disclosure & Limitations |
|------|-----------------------|--------------------------|
| **Language Parsing (16)** | **Tier 1:** Go (`go/ast` standard compiler AST). **Tier 2:** TypeScript, JavaScript, Python, Rust (specialized structural extractors). **Tier 3:** Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL (regex/line heuristics). | Non-Go parsers do not run a full type-checker or compiler AST. See [Language Support Matrix](docs/engineering/language-support-matrix.md). |
| **Search (`semantic_search`, `search_codebase`)** | BM25 lexical scoring + weighted engineering-concept query expansion (`auth`, `db`, `cache`, etc.). | No neural/vector embeddings or external LLM calls; 100% deterministic and offline. |
| **Token Budgets (`estimate_tokens`, `get_task_context`)** | Fast approximate heuristic (`~4 characters per token`). | Not model-specific BPE tokenization; intended for fast relative context budgeting. |
| **Static Checks (`detect_patterns`, `sync_after_edit`)** | Heuristic pattern scanner (hardcoded secrets, SQLi/CMDi sinks, insecure TLS, weak crypto, swallowed errors, complexity, import cycles). | Heuristic screening aid—not a substitute for SAST, compilers, or test suites. Matched secret literals are automatically redacted as `[REDACTED]`. |
| **Storage (`<project>/.repoquiver/`)** | Embedded BadgerDB with process file locking (`internal/datadir`). | If another process holds the lock, RepoQuiver degrades gracefully to memory-only mode and reports `DEGRADED (memory-only)` explicitly in `doctor` and `get_harness_brief`. |

---

## 60-Second Install & Zero-Touch Harness Setup

### 1. Native Go Binary (Authoritative — Recommended)

```bash
go install github.com/kunalmalvi/repoquiver/cmd/repoquiver@latest

# Preview changes without modifying any files
repoquiver init --project /path/to/your/repo --harness auto --dry-run

# Non-destructively configure detected AI harnesses and verify health
repoquiver init --project /path/to/your/repo --harness auto
repoquiver doctor --project /path/to/your/repo

# Cleanly reverse all RepoQuiver config entries and marked rule blocks anytime
repoquiver uninstall --project /path/to/your/repo --harness all
```

### 2. Cross-Platform Installer Script (Go-first with Node.js 22+ fallback)

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver

# macOS / Linux (supports --dry-run and --uninstall)
./install.sh --project /path/to/your/repo --harness auto

# Windows PowerShell (supports -DryRun and -Uninstall)
.\install.ps1 -Project "C:\path\to\your\repo" -Harness auto
```

### 3. Optional Local Web Workbench & HTTP MCP Preview

```bash
npm install
npm run dev   # http://localhost:3000 (auto-bridges to Go binary if on PATH or REPOQUIVER_BIN)
```

### 4. Autonomous AI Agent Self-Install

Paste this into Claude Code, Cursor, Windsurf, Copilot, or Codex:

> Read `llms.txt` in `/path/to/repoquiver`, run `repoquiver init --project . --harness auto --json` and `repoquiver doctor --project . --json`, then use RepoQuiver autonomously (`get_harness_brief`, `analyze_impact`, `sync_after_edit`) for all tasks in this repository.

---

## MCP Surface (Full Parity in Go Authoritative Core)

| Surface | Count | Highlights |
|---------|-------|------------|
| **MCP Tools** | **40** | `get_harness_brief`, `sync_after_edit`, `get_repo_map`, `find_symbol`, `find_references`, `analyze_impact`, `review_changes`, `get_task_context`, `search_codebase`, `semantic_search`, `detect_patterns`, 9 Git tools, 5 Session tools, 3 Token tools, 2 Monorepo tools, 4 Cross-Project History tools |
| **Live MCP Resources** | **5** | `repoquiver://brief`, `repoquiver://repo-map`, `repoquiver://audit`, `repoquiver://sync-history`, `repoquiver://git-status` |
| **Workflow Prompts** | **3** | `autonomous-start`, `safe-change-workflow`, `post-edit-sync` |

Complete parameter tables and JSON-RPC examples live in [API.md](API.md).

---

## Security & Local-First Privacy

- **100% Local Execution**: No cloud accounts, telemetry, or external API calls.
- **Secret File Denylist**: `.env`, `.env.*` (excluding `.env.example`/`.sample`/`.template`), private keys (`*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`), and credential stores (`.npmrc`, `.netrc`, `credentials.json`, `service-account*.json`) are excluded from indexing and blocked from direct file reads.
- **Secret Redaction**: Any `HardcodedSecret` pattern match redacts the credential value as `[REDACTED]` before returning tool output.
- **Workspace Confinement**: Canonical path + symlink realpath validation blocks traversal outside the active project root.
- **SSRF-Hardened Cloning**: The optional workbench clone endpoint restricts URLs to public `https://` hosts and rejects loopback, RFC 1918 private networks, link-local metadata (`169.254.169.254`), `.local`/`.internal`, embedded credentials, and non-HTTPS schemes.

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
| **Architecture & ADRs** | [ADR 0001: Authoritative Go Engine](docs/adr/0001-authoritative-engine.md) · [System Overview](docs/architecture/system-overview.md) · [Indexing Pipeline](docs/architecture/indexing-pipeline.md) · [Graph Model](docs/architecture/graph-model.md) · [Search Model](docs/architecture/search-model.md) · [Context Packing](docs/architecture/context-packing.md) |
| **Engineering Audits** | [Repository Audit](docs/engineering/repository-audit.md) · [Feature Completeness](docs/engineering/feature-completeness.md) · [Language Support Matrix](docs/engineering/language-support-matrix.md) · [Performance Benchmarks](docs/engineering/performance-benchmarks.md) · [Roadmap](docs/engineering/implementation-roadmap.md) |
| **Harness Guides** | [Claude Code](docs/integrations/claude-code.md) · [Codex CLI](docs/integrations/codex.md) · [Cursor](docs/integrations/cursor.md) · [Windsurf](docs/integrations/windsurf.md) · [VS Code Copilot](docs/integrations/vscode-copilot.md) · [Generic MCP](docs/integrations/generic-mcp.md) |
| **Security & Governance** | [SECURITY.md](SECURITY.md) · [Threat Model](docs/security/threat-model.md) · [Privacy](docs/security/privacy.md) · [Path Confinement](docs/security/path-confinement.md) · [Brand Guidelines](brand/brand-guidelines.md) · [CONTRIBUTING.md](CONTRIBUTING.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · [CHANGELOG.md](CHANGELOG.md) |

## License

MIT — see [LICENSE](LICENSE).
