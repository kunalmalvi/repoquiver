# Architecture

RepoQuiver is one Rust program. An AI tool starts it for a project and talks MCP to it over stdio. There is no daemon, network listener or external database.

```text
AI tool ── MCP over stdio ──> repoquiver ──> project files and git (read)
                                   │
                                   └──────> .repoquiver/ (index, sessions)
```

## Modules

| Path (in `src/`) | Responsibility |
|---|---|
| `main.rs` | Command line: the server and `init`, `uninstall`, `sync`, `doctor` |
| `mcp/` | Tools, resources and prompts |
| `indexer/` | File discovery, `.gitignore`, incremental scans, search, symbols, references, repository map, import resolution |
| `parser/` | tree-sitter extraction for each language; its own SQL reader |
| `graph.rs` | Data types of the import graph |
| `contextpack.rs`, `token.rs` | Packing code into a token budget |
| `smartsearch/` | Topic search, summaries, pattern checks, refactoring hints |
| `git.rs` | Log, blame, diff, hotspots, co-change |
| `session.rs`, `project.rs` | Sessions and cross-project history |
| `monorepo.rs` | Sub-project detection |
| `harness/` | Writing and removing AI tool configuration |
| `lsp/` | Language servers for type-aware references |
| `storage.rs`, `datadir/` | The on-disk index, the `.repoquiver/` directory, file locks |
| `watcher.rs` | File watching |
| `config.rs` | Defaults, YAML file, environment variables |

## Indexing

1. **Discovery.** In a git work tree the file list comes from git, so `.gitignore` applies exactly. Elsewhere the tree is walked and `.gitignore` applied. Credential files, hidden directories, `node_modules` and `vendor` are excluded, as are binary and minified files. There is no limit on the size or number of files.
2. **Parsing.** Changed files are parsed in parallel into imports, exports and symbols ([language support](docs/language-support.md)).
3. **Resolution.** Imports are mapped to project files, which gives the dependency graph. PageRank over it ranks files for the repository map.
4. **Freshness.** A watcher re-indexes changed files after 300 ms of quiet. Queries also rescan when the index is older than the refresh interval. The watcher is an optimization: what it misses, the next scan finds.

## Storage

The index is one file, `.repoquiver/index.bin`: a magic number, a format version, an HMAC-SHA256 tag and gzipped JSON, replaced atomically. The tag is made with a per-user key, `index.key` in `HISTORY_DIR`, so an index that a repository ships is not trusted. A file of another format version, or without a matching tag, is ignored and the project is indexed again. If no key can be stored outside the project, the index stays in memory. `index.lock` is held while a server runs, so only one process writes the index; a second one works from memory and says so in `doctor` and in `get_harness_brief`.

Sessions are JSON files in `.repoquiver/sessions`. Cross-project history is `projects.json` in `HISTORY_DIR` (default: `repoquiver/` in the user configuration directory).

`.repoquiver/` is created with owner-only permissions and ignores itself in git. A directory from an earlier name (`.ai-codebase-brain`, `.ai-coder-context`) is moved to it.

## Type-aware references

The indexer finds references by name first. If language servers are enabled, `lsp/` starts the server for each language on demand and replaces the name matches with what the server reports. Servers that cannot be shown the project safely (Java, Kotlin) get a private copy of its source files. See [type-aware references](docs/type-aware-references.md).

## Security

See [SECURITY.md](SECURITY.md).
