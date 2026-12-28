<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="brand/logo-light.svg" />
    <img src="brand/logo.svg" alt="RepoQuiver" width="320" />
  </picture>
</p>

<p align="center">
  <a href="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml"><img src="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue.svg" alt="License: MIT" /></a>
</p>

RepoQuiver is a local [Model Context Protocol](https://modelcontextprotocol.io) server that helps AI coding agents find their way around a codebase. It indexes a repository, links files by their imports, and answers questions over stdio: where a symbol is defined and used, what a change would affect, which code is relevant to a task, and what git history says about it.

It is a single native binary written in Rust. It offers 40 tools, 5 resources and 3 prompts, keeps its index in `.repoquiver/` inside your project, and sends nothing over the network itself.

Upgrading from 1.x? See [docs/upgrading.md](docs/upgrading.md).

## Install

### Release binary

Download the file for your system from [Releases](https://github.com/kunalmalvi/repoquiver/releases): `repoquiver-<version>-<os>-<arch>`, for `linux` and `windows` on `amd64` and `arm64` (`.exe` on Windows). macOS (`darwin`) binaries come with major versions only, such as 2.0.0; for a newer version on macOS use `cargo install` or `install.sh` below. Save the file on your `PATH` as `repoquiver`, and make it executable on Linux and macOS.

To check a download, compare it with `checksums.txt` from the same release, or verify its build provenance:

```bash
gh attestation verify repoquiver-<version>-<os>-<arch> --repo kunalmalvi/repoquiver
```

### From source with Cargo

Needs Rust 1.91 or newer ([rustup](https://rustup.rs)) and a C compiler (for the tree-sitter grammars; on Windows, the Visual Studio Build Tools).

```bash
cargo install --git https://github.com/kunalmalvi/repoquiver --locked
```

### Installer scripts

From a clone, these build and install with Cargo, then configure your AI tools for one project:

```bash
./install.sh --project /path/to/your/repo                 # macOS, Linux
.\install.ps1 -Project "C:\path\to\your\repo"             # Windows PowerShell
```

Both accept a harness name (`--harness`, `-Harness`), a preview mode (`--dry-run`, `-DryRun`) and removal (`--uninstall`, `-Uninstall`).

## Set up your agent

```bash
repoquiver init --project /path/to/your/repo --dry-run    # show what would change
repoquiver init --project /path/to/your/repo              # configure detected tools
repoquiver doctor --project /path/to/your/repo            # check the result
repoquiver uninstall --project /path/to/your/repo         # remove it again
```

Every tool offered to an agent takes up part of its context: all 40 cost about 5,400 tokens per session. `--tools core` offers the ten the workflow needs, for about 2,100. The others still answer if called.

`init` supports Claude Code, Cursor, Windsurf, VS Code (GitHub Copilot) and tools that read `AGENTS.md`. It adds only its own entries and leaves the rest of your files alone. Any other MCP client can run `repoquiver --project /path/to/your/repo`. See [SETUP.md](SETUP.md).

## What it does

| Task | Tools |
|---|---|
| Get oriented | `get_harness_brief`, `get_repo_map`, `get_task_context`, `get_project_graph` |
| Navigate | `find_symbol`, `find_references`, `get_file_context`, `get_related_files` |
| Search | `search_codebase` (ranked, glob or regex), `semantic_search` |
| Before and after a change | `analyze_impact`, `review_changes`, `sync_after_edit` |
| Git | log, blame, diff, file history, hotspots, contributors |
| Memory | sessions and cross-project history |

[API.md](API.md) lists every tool and its parameters.

Some limits to know about:

- `semantic_search` expands a topic into related words from a built-in list and ranks text matches. It does not use embeddings.
- Token counts are estimates. They average within about 5% of common tokenizers on source code, but are not exact for any model.
- `detect_patterns` and the checks in `sync_after_edit` are pattern matches. They are no substitute for a compiler, tests or a security scanner.

## Languages

Go, TypeScript, JavaScript, Python, Rust, Java, C, C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf and GraphQL are parsed from tree-sitter syntax trees. SQL is read token by token by a small parser of its own. That makes 16. See [docs/language-support.md](docs/language-support.md).

## Type-aware references

By default references are matched by name, so two methods called `Close` are listed together. With language servers, `find_references` and symbol-level `analyze_impact` report the usages of the definition you ask about, in Go, TypeScript, JavaScript, Python, Rust, C, C++, Java, Kotlin and Swift.

Turn them on with `repoquiver init --lsp`, the `--lsp` flag or `REPOQUIVER_LSP=1`. **Do this only for projects you trust:** language servers can run code from the project. RepoQuiver restricts what they run but does not sandbox them. Read [docs/type-aware-references.md](docs/type-aware-references.md) first.

## Performance

Measured against the last Go release (1.8.2) on shallow clones of tokio, django, zod, ripgrep, gin and redis (11,086 files), on a 4-core GitHub Actions Linux runner:

| | 1.8.2 (Go) | 2.0.0 (Rust) |
|---|---|---|
| Restart to first answer, index on disk | 1.4 s | 0.3 s |
| `find_symbol` | 110 ms | 10 ms |
| `get_task_context` | 150 ms | 50 ms |
| `search_codebase`, several words | 80–90 ms | 30–40 ms |
| Peak memory while answering | 465 MB | 361 MB |
| Index size on disk | 18 MB | 21 MB |
| **First answer on a project never indexed** | **3.1 s** | **5.1 s** |

The first index is slower here because C, C++, Java and the other languages 1.x matched with patterns are now parsed properly. Times vary with the mix of languages and the number of cores.

2.1.0 is faster again than 2.0.0 at first indexing. On an 8-CPU machine with 9,126 files (mostly Rust, Python and JavaScript), the first answer went from 8.8 s to 5.9 s and the index from 79 MB to 59 MB; peak memory rose from 0.8 GB to 0.85 GB.

## Security

- Files outside the project, including through symlinks, cannot be read.
- Credential files (`.env`, private keys, `.npmrc` and others) are not indexed or returned.
- Secrets reported by pattern checks are shown as `[REDACTED]`.

Details and the threat model are in [SECURITY.md](SECURITY.md).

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

## Documentation

- [SETUP.md](SETUP.md): setting up each AI tool, and troubleshooting
- [API.md](API.md): tools, resources and prompts
- [docs/language-support.md](docs/language-support.md) and [docs/type-aware-references.md](docs/type-aware-references.md)
- [docs/upgrading.md](docs/upgrading.md): moving from 1.x
- [ARCHITECTURE.md](ARCHITECTURE.md), [BUILD.md](BUILD.md), [CONTRIBUTING.md](CONTRIBUTING.md)
- [SECURITY.md](SECURITY.md), [CHANGELOG.md](CHANGELOG.md), [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
- [llms.txt](llms.txt): instructions an AI agent can follow to install RepoQuiver

## License

MIT, see [LICENSE](LICENSE). Licences of the dependencies are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
