<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="brand/logo-light.svg" />
    <img src="brand/logo.svg" alt="RepoQuiver" width="360" />
  </picture>
</p>

<h3 align="center">Give your AI coding agent a map of your codebase.</h3>

<p align="center">
  One local binary. 40 MCP tools. 16 languages. No API key, no database, no network requests.
</p>

<p align="center">
  <a href="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml"><img src="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI status" /></a>
  <a href="https://github.com/kunalmalvi/repoquiver/releases/latest"><img src="https://img.shields.io/github/v/release/kunalmalvi/repoquiver?color=0D9488" alt="Latest release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-0D9488" alt="License: MIT" /></a>
  <img src="https://img.shields.io/badge/built%20with-Rust-334155" alt="Built with Rust" />
  <a href="https://modelcontextprotocol.io"><img src="https://img.shields.io/badge/Model%20Context%20Protocol-server-334155" alt="Model Context Protocol server" /></a>
  <a href="CONTRIBUTING.md"><img src="https://img.shields.io/badge/PRs-welcome-14B8A6" alt="Pull requests welcome" /></a>
</p>

<p align="center">
  <a href="#quick-start"><b>Quick start</b></a> ·
  <a href="#see-it-work">See it work</a> ·
  <a href="#what-you-can-ask">What you can ask</a> ·
  <a href="#languages">Languages</a> ·
  <a href="#performance">Performance</a> ·
  <a href="#privacy-and-security">Security</a> ·
  <a href="#faq">FAQ</a>
</p>

---

## Why RepoQuiver

AI coding agents explore a repository by searching for text and opening files. That fills their context with code that does not matter, and it cannot answer the questions that decide whether a change is safe.

RepoQuiver indexes your project once, keeps the index up to date as you edit, and answers those questions directly over the [Model Context Protocol](https://modelcontextprotocol.io).

| Your agent needs to know | With text search | With RepoQuiver |
|---|---|---|
| Which code matters for this task? | Guess file names, open them one by one | The relevant code, ranked and packed into a token budget you set |
| Who calls this function? | Every line containing the word | Call sites with their enclosing functions, comments and strings skipped |
| Which `Close` is this? | All of them | The right one, using your language server |
| What breaks if I change this file? | Unknown | Dependents, affected tests and files that usually change with it |
| Why is this code like this? | Run several git commands | Blame, history and hotspots as structured answers |
| What did we decide yesterday? | Gone with the chat | Sessions that survive restarts |

It works with **Claude Code, Cursor, Windsurf, VS Code (GitHub Copilot), Codex CLI** and any other MCP client.

## See it work

These are real outputs, trimmed for length.

### The right code for a task, within a budget

This is RepoQuiver reading its own source: 121 files, about 405,000 tokens in all. One `get_task_context` call returned what matters in about 3,800.

```text
# Context for: stop git from running commands configured by a hostile repository

~3819 of 4000 tokens used: 0 full, 5 excerpts, 0 outlines; 31 more candidates omitted.

1. src/git.rs (excerpt, ~693 tokens) - matches git, runn, command, repository; dependency of src/git/harden.rs
2. scripts/smoke-test.py (excerpt, ~960 tokens) - matches git, command, configur, hostile
3. src/git/harden.rs (excerpt, ~608 tokens) - matches stop, git, runn, command
4. src/git/tests.rs (excerpt, ~571 tokens) - matches stop, git, command, configur
5. src/main.rs (excerpt, ~667 tokens) - matches stop, git, command, configur
... followed by the code of each
```

### References that understand types

A small Go program has two methods called `Close`. Matching by name, `find_references` for `Conn.Close` reports both calls:

```text
Usages (3):
  - main.go:11 [call in main]: defer conn.Close()
  - main.go:12 [call in main]: local.Close()
  - cache/cache.go:5 [call in Cache.Close]: func (c *Cache) Close() {}
```

With `--lsp`, it asks the language server and separates the real one:

```text
Type-aware results from gopls.

Usages (1):
  - main.go:11 [call in main]: defer conn.Close()

Matched by name only, not reported by the language server (1):
  - main.go:12 [call]: local.Close()
```

## Quick start

**1. Install.** Download a binary for Linux or Windows from [Releases](https://github.com/kunalmalvi/repoquiver/releases/latest), or build it on any system:

```bash
cargo install --git https://github.com/kunalmalvi/repoquiver --locked
```

**2. Connect your AI tool.** `init` detects what you use. Preview first if you like.

```bash
repoquiver init --project /path/to/your/repo --dry-run
repoquiver init --project /path/to/your/repo
repoquiver doctor --project /path/to/your/repo
```

**3. Ask.** Restart your AI tool and try:

> Give me the RepoQuiver brief for this project.

To remove it again: `repoquiver uninstall --project /path/to/your/repo`.

<details>
<summary><b>More ways to install</b></summary>

#### Release binary

Files are named `repoquiver-<version>-<os>-<arch>`: `linux` and `windows` on `amd64` and `arm64` (`.exe` on Windows). macOS (`darwin`) binaries come with major versions only, such as [2.0.0](https://github.com/kunalmalvi/repoquiver/releases/tag/v2.0.0); for a newer version on macOS, build with Cargo. Save the file on your `PATH` as `repoquiver` and make it executable on Linux and macOS.

Check a download against `checksums.txt` from the same release, or verify where it was built:

```bash
gh attestation verify repoquiver-<version>-<os>-<arch> --repo kunalmalvi/repoquiver
```

#### From source

Needs Rust 1.91 or newer ([rustup](https://rustup.rs)) and a C compiler for the tree-sitter grammars (on Windows, the Visual Studio Build Tools).

#### Installer scripts

From a clone, these build with Cargo and then configure your AI tools for one project:

```bash
./install.sh --project /path/to/your/repo                 # macOS, Linux
.\install.ps1 -Project "C:\path\to\your\repo"             # Windows PowerShell
```

Both accept a harness name (`--harness`, `-Harness`), a preview (`--dry-run`, `-DryRun`) and removal (`--uninstall`, `-Uninstall`).

</details>

<details>
<summary><b>Manual MCP configuration</b></summary>

```json
{
  "mcpServers": {
    "repoquiver": {
      "command": "repoquiver",
      "args": ["--project", "/absolute/path/to/repo"]
    }
  }
}
```

VS Code, Codex CLI, Claude Desktop and others are covered in [SETUP.md](SETUP.md).

</details>

### Supported AI tools

| Tool | Set up by `repoquiver init` |
|---|---|
| Claude Code | Yes (server entry, post-edit hook, `CLAUDE.md` rules) |
| Cursor | Yes |
| Windsurf | Yes |
| VS Code / GitHub Copilot | Yes |
| Agents that read `AGENTS.md` | Yes |
| Codex CLI, Claude Desktop, Cline, Roo Code, others | [Manual entry](SETUP.md#manual-setup) |

`init` adds only its own entries and leaves the rest of your files alone.

> **Tip:** every tool offered to an agent takes part of its context. All 40 cost about 5,200 tokens per session. `--tools core` offers the ten a normal workflow needs, for about 1,900.

## What you can ask

| Say to your agent | Tool it uses |
|---|---|
| "Give me a brief of this repository." | `get_harness_brief` |
| "What do I need to read to add rate limiting?" | `get_task_context` |
| "Who calls `Conn.Close`?" | `find_references` |
| "What breaks if I change `src/auth.rs`?" | `analyze_impact` |
| "Review my uncommitted changes." | `review_changes` |
| "Which files are changed most and hardest to maintain?" | `get_code_hotspots` |
| "Why is this line here?" | `get_git_blame`, `get_file_history` |

<details>
<summary><b>All 40 tools</b></summary>

| Area | Tools |
|---|---|
| Start a task | `get_harness_brief`, `get_task_context`, `get_repo_map`, `get_project_graph` |
| Navigate | `find_symbol`, `find_references`, `get_file_context`, `get_related_files`, `get_code_summary` |
| Search | `search_codebase` (ranked, glob or regex), `semantic_search` |
| Change safely | `analyze_impact`, `review_changes`, `sync_after_edit`, `analyze_code`, `detect_patterns` |
| Git history | `get_git_info`, `get_diff`, `get_changed_files`, `get_commits`, `search_commits`, `get_file_history`, `get_git_blame`, `get_contributors`, `get_code_hotspots` |
| Memory | `create_session`, `get_session`, `list_sessions`, `add_message`, `get_conversation_history` |
| Projects and monorepos | `list_projects`, `search_projects`, `register_project`, `get_project_activity`, `detect_monorepo`, `get_project_info` |
| Index and context | `index_project`, `get_token_stats`, `estimate_tokens`, `optimize_context` |

There are also 5 resources (`repoquiver://brief`, `repo-map`, `git-status`, `sync-history`, `audit`) and 3 prompts (`autonomous-start`, `safe-change-workflow`, `post-edit-sync`). [API.md](API.md) documents every parameter.

</details>

## Languages

| Language | Symbols | Files linked by imports | Type-aware references |
|---|:---:|:---:|---|
| Go | ✅ | ✅ | gopls |
| TypeScript, JavaScript | ✅ | ✅ | typescript-language-server |
| Python | ✅ | ✅ | Pyright |
| Rust | ✅ | ✅ | rust-analyzer |
| C, C++ | ✅ | ✅ | clangd |
| Java | ✅ | ✅ | jdtls |
| Kotlin | ✅ | ✅ | kotlin-language-server |
| Swift | ✅ | ✅ | sourcekit-lsp |
| C#, Ruby, PHP | ✅ | ✅ | by name |
| Protobuf | ✅ | ✅ | by name |
| GraphQL, SQL | ✅ | — | by name |

All except SQL are parsed from tree-sitter syntax trees. SQL has its own small reader that handles the dialects a grammar tends to fail on. Details: [language support](docs/language-support.md).

### Type-aware references

They are off by default. Turn them on with `repoquiver init --lsp`, the `--lsp` flag or `REPOQUIVER_LSP=1`, after installing the language server you need.

> **Only for projects you trust.** Language servers can run code from the project. RepoQuiver restricts what they run but does not sandbox them. Read [type-aware references](docs/type-aware-references.md) first.

## How it works

```mermaid
flowchart LR
    agent["Your AI agent"] <-->|"MCP over stdio"| server["RepoQuiver"]
    repo["Your repository"] -->|"parse and watch"| server
    git["git history"] --> server
    server <--> index[("Local index<br/>.repoquiver/")]
    lsp["Language servers<br/>(optional)"] -.-> server
```

1. **Parse.** Every source file is parsed in parallel for its symbols and imports.
2. **Link.** Imports become a graph, so the most depended-on files can be ranked.
3. **Watch.** Edits are picked up as you work.
4. **Answer.** Each reply is sized for a model to read.

More in [ARCHITECTURE.md](ARCHITECTURE.md).

## Performance

Measured with 2.0.0 on 11,086 files (tokio, django, zod, ripgrep, gin and redis) on a 4-core GitHub Actions Linux runner:

| Operation | Time or size |
|---|---|
| First answer on a project never indexed | 5.1 s |
| Restart, index already on disk | 0.3 s |
| `find_symbol` | 10 ms |
| `get_task_context` | 50 ms |
| `search_codebase`, several words | 30–40 ms |
| Peak memory while answering | 361 MB |
| Index on disk | 21 MB |

2.1.0 indexes faster again: on an 8-CPU machine with 9,126 files, the first answer went from 8.8 s to 5.9 s and the index from 79 MB to 59 MB, using about 5 to 8% more memory. Results vary with your languages and hardware.

## Privacy and security

- **Local.** RepoQuiver opens no ports, makes no network requests and has no telemetry. What it returns goes to your AI tool, which may send it to its model provider.
- **Safe to point at a cloned repository.** With default settings nothing from the project is run, including commands hidden in its git configuration.
- **Stays inside the project.** Paths and symlinks that lead outside it are refused.
- **Credential files are skipped.** `.env`, private keys, `.npmrc` and similar are not indexed or returned.
- **Verifiable releases.** Every binary has a checksum and a build provenance attestation.

The threat model is in [SECURITY.md](SECURITY.md).

> **Still on 1.x?** Every 1.x release can be made to run commands by a hostile project. [Upgrade](docs/upgrading.md).

## Know the limits

- `semantic_search` expands a topic into related words and ranks text matches. It does not use embeddings.
- Token counts are estimates: within about 5% of common tokenizers on source code on average, exact for no model.
- `detect_patterns` and the checks in `sync_after_edit` are pattern matches. They do not replace a compiler, tests or a security scanner.
- Files over 1 MB, binaries and minified files are not indexed, and a project is indexed up to 50,000 files.

## Configuration

Flags override environment variables, which override the YAML file given by `--config`, which overrides the defaults.

| Flag | Environment | YAML key | Default | Meaning |
|---|---|---|---|---|
| `--project` | `PROJECT_PATH` | `project_path` | `.` | Repository to index |
| `--watch` | `WATCH` | `watch` | `true` | Watch files and re-index changes |
| `--refresh-interval` | `REFRESH_INTERVAL` | `refresh_interval` | `2s` | How stale the index may be before a query rescans; `off` to scan once |
| `--lsp` | `REPOQUIVER_LSP` | `lsp` | `false` | Type-aware references |
| `--tools` | `REPOQUIVER_TOOLS` | `tools` | `all` | `core` to offer ten tools instead of 40 |
| `--verbose` | `VERBOSE` | `verbose` | `false` | Debug logging to stderr |
| — | `WORKERS` | `workers` | CPU count, at most `8` | Parser threads (1–64) |
| — | `HISTORY_DIR` | `history_dir` | user config directory | Cross-project history |
| `--config` | `CONFIG_PATH` | — | — | YAML config file |

## FAQ

<details>
<summary><b>Is it free?</b></summary>

Yes. RepoQuiver is open source under the [MIT license](LICENSE), for personal and commercial use.
</details>

<details>
<summary><b>Does my code leave my machine?</b></summary>

RepoQuiver itself makes no network requests. Your AI tool receives what RepoQuiver returns and handles it as it handles any other file it reads.
</details>

<details>
<summary><b>Do I need an API key, a database or Docker?</b></summary>

No. It is one binary, and the index is a file inside your project.
</details>

<details>
<summary><b>Do I need language servers?</b></summary>

No. Everything works without them. They only make references type-aware.
</details>

<details>
<summary><b>Will it change my code?</b></summary>

No tool edits your source files. RepoQuiver writes its index under `.repoquiver/`, and `init` adds its own entries to your AI tool's configuration.
</details>

<details>
<summary><b>Does it work on macOS?</b></summary>

Yes. Build it with Cargo or `install.sh`. Prebuilt macOS binaries are published with major versions.
</details>

## Contributing

Issues and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to build and test, and [BUILD.md](BUILD.md) covers releases.

Good places to help:

- Type-aware references for C#, Ruby and PHP
- Sandboxing language servers
- Search by meaning that still runs locally
- Trying it on your codebase and [reporting what went wrong](https://github.com/kunalmalvi/repoquiver/issues/new/choose)

Please report security problems privately, as described in [SECURITY.md](SECURITY.md). Everyone taking part is expected to follow the [code of conduct](CODE_OF_CONDUCT.md).

If RepoQuiver saves your agent some wandering, a ⭐ helps others find it.

## Documentation

| Read | For |
|---|---|
| [SETUP.md](SETUP.md) | Setting up each AI tool, and troubleshooting |
| [API.md](API.md) | Tools, resources and prompts |
| [Language support](docs/language-support.md) | What is parsed and linked per language |
| [Type-aware references](docs/type-aware-references.md) | Language servers and what they may run |
| [Upgrading](docs/upgrading.md) | Moving from 1.x |
| [ARCHITECTURE.md](ARCHITECTURE.md), [BUILD.md](BUILD.md) | How it is built |
| [CHANGELOG.md](CHANGELOG.md) | What changed |
| [llms.txt](llms.txt) | Instructions an AI agent can follow to install it |

## License

[MIT](LICENSE). Licenses of the dependencies are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
