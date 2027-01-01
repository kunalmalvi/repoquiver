# Changelog

All notable changes to RepoQuiver are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed
- `install.sh`, `install.ps1`, `build.sh` and `build.ps1` are now in `scripts/`: from a clone, run `./scripts/install.sh`. The one-line installers, `get.sh` and `get.ps1`, have not moved.
- `API.md`, `ARCHITECTURE.md`, `BUILD.md` and `SETUP.md` are now in `docs/`, and the images are in `assets/`.

## [3.5.0] - 2026-12-31

### Changed
- `detect_patterns` and `analyze_code` report far less that is not a problem. Nesting is counted from the syntax tree, control flow and callbacks only. Go's error and resource checks keep to Go. Tests are not checked for magic numbers, printing or duplicate code. A number with a name is not magic. Optional chaining is suggested only for a guarded access in JavaScript and TypeScript. On the benchmark repositories, nesting findings fall from 2361 to 135 and null checks from 538 to 5.
- `analyze_impact` counts the call sites in tests apart from the confirmed and likely ones it lists.
- Existing indexes are parsed again once.

### Fixed
- Callers missed by `find_references` and `analyze_impact`: functions given to `module.exports`, renamed default imports, values bound to a symbol (`const bigint = Big.create`), and Python and JavaScript decorators, which are now calls. On the benchmark, missed calls fall from 111 to 52.
- Wrong `likely` callers: private methods reached through a base method, and `get`, `delete`, `close` and the like on an unknown value. Likely call sites go from 37% to 71% right.
- A name a file only exports (`export { a as b }`) was searched for inside that file.

## [3.4.0] - 2026-12-31

### Added
- Resource budgets, all off by default: `--max-file-size`, `--max-files`, `--max-total-size`, `--max-memory`, `--index-timeout` and `--parse-timeout` (also as environment variables and config keys). Replies say what they left out.
- Restricted mode for language servers, `--lsp-restricted`: no network, no credential files and only the variables toolchains use (Linux and macOS). Where that cannot be done, the server is not started; on macOS that is so for sourcekit-lsp.
- `analyze_impact` and `find_references` label calls as confirmed (types, imports or a language server) or likely (inferred from names), and count what could not be resolved.
- An adversarial test that opens hostile repositories runs in CI on every system.
- A reproducible accuracy and performance benchmark on eight repositories at pinned commits, in [bench/](bench/README.md).

### Changed
- Replies answered from the index end with a note when files were left out, unreadable or only partly parsed. `analyze_impact` then reports unknown risk, not low, when it finds no caller.
- Replies that find no use say that this is not proof of none.
- Existing indexes are parsed again once.

### Fixed
- A file defining one name tens of thousands of times took `find_references` and `analyze_impact` 40 to 60 seconds; they now answer in under a second.
- Findings, signatures and doc comments showed unquoted credentials, passwords in connection strings, secrets split with `+`, private keys spread over a comment and several token formats (Google, GitLab, Hugging Face, Stripe test keys, temporary AWS keys, JSON Web Tokens).
- The helper commands run to find Rust and Java toolchains received credential variables.

## [3.3.0] - 2026-12-31

### Added
- `find_references` names the test files that reach a symbol only through its callers, so "which tests cover this" needs one call. For a symbol with more than 30 callers it points to `analyze_impact`.

### Changed
- The `analyze_impact` description says that it finds the tests covering a symbol, so agents pick it for that question.

### Fixed
- `review_changes` and the edit guard counted only the callers they listed: 60 callers were reported as 15.
- A review of a large change was filled with a note for every symbol name that has several definitions.
- `sync --hook` read the edited file only from `file_path`; agents that call it `path` or `targetFile` got no note.
- Reviewing large changes is faster.

## [3.2.0] - 2026-12-30

### Changed
- No project-size limits. Every source file is indexed, past the old 50,000 files and 1 MiB, and the stored index has no size cap. `analyze_code` and `detect_patterns` read files over 5 MiB, and a review reads every untracked file.
- No ceilings on `limit`, `max_tokens`, `max_files` or `depth`, on the lines of a blame range, or on the number of commits listed. A call that passes `limit`, `max_files`, `max_tokens` or `end_line` is not cut at 100,000 characters.
- `analyze_impact` follows every caller it can find in 5 seconds past the first hop, not the first 40 per hop, and every symbol of a file, not 50. `review_changes` checks the callers of every changed symbol, not 300, and lists every test to run.
- Existing indexes are parsed again once.

### Added
- `analyze_impact` takes `limit`: how many of each kind to list. Over 200 it also waits until every caller is followed.

### Fixed
- Lookups in a file with tens of thousands of definitions took up to half a minute; they are now instant.
- A Python file with a very large number of expressions lost type information past the 50,000th.


## [3.1.0] - 2026-12-30

### Changed
- `analyze_impact` reports who calls into a change instead of who imports the file: callers hop by hop with their lines (2 hops by default, was 3), through interface and base methods, then the test files among them. Importers and tests with no call found are listed apart. The risk level comes from the callers and is `unknown` where they cannot be told.
- `review_changes`, the edit guard and `sync_after_edit` recommend the tests that call into the change, and fall back to tests that import it or are named after it, labelled so.
- `get_task_context` also names further files that may matter, up to 30, including the tests and shared test setup of the source it shows, and uses more of its token budget.
- Tool definitions are about 14% smaller.
- Existing indexes are parsed again once.

### Better answers
- `find_references` says when several definitions share a name, and marks each use `-> definition` where its receiver, import or scope shows whose it is.
- Uses of standard-library values are left out: Go's `net/http`, `httptest`, `sync`, `atomic` and other types, Python's standard modules and classes, JDK types no type of the project extends or implements, and Node's `process`. A Java local that is never assigned again counts as exactly what it was constructed as.
- In CommonJS projects, `require()` of a module whose `module.exports` is a class now means that class, so `new Timer().off()` is told apart from other `off` methods.
- A Python `[]` or `{}` is no longer taken for a project class that extends something else.
- With `--lsp`, a use that the declared types show but the language server did not report stays in the list, marked `not reported by the language server`, instead of being demoted. Name-only matches are listed up to the limit, not 25.
- Searches match `typed-path`, `typed_path` and `TypedPath` alike. Minified scripts and scripts in `public`, `static` and `assets` rank below source.

### Fixed
- `find_references` reported "No usages found" for functions declared inside another function (TypeScript, JavaScript, Python and Rust).
- Calls continued on another line, before or after the dot, were left out.
- Java methods of anonymous classes and enum constants were not indexed, and their declarations were listed as calls.
- A `file_path` that is not indexed, such as vendored code, was answered with the callers of same-named functions.
- Java calls after a method that shares its name with a field, such as `builder.nulls().create()`, could not be typed.
- Values imported from a `@scope/name` workspace package were matched by name only.
- A Python value annotated `list` or `dict` was taken to be exactly that, so calls on a subclass of it were left out.
- In JavaScript and TypeScript, a reserved word given as an export alias matched every keyword, a method name imported from a package counted as the method, one Nuxt application switched off the import rules for the whole repository, and method declarations in objects were labelled calls.
- A `limit` above 60 applies to test usages too; `limit=300` listed only 160 of them.

## [3.0.0] - 2026-12-29

### Removed (breaking)
- `estimate_tokens` and `optimize_context`, which cost an agent more context than they saved; `get_project_info`, which repeated `detect_monorepo`; and `register_project`, whose note `sync_after_edit` records. Calling one says what to use instead. See [upgrading](docs/upgrading.md).

### Better answers
- `find_references` reads declared and constructed types in Java, Go, Rust, TypeScript, JavaScript and Python. Calls on another type are left out and counted, proven uses come first, and the rest are marked "matched by name only".
- A Go import links only the files whose declarations are used, so `analyze_impact` reports far fewer false dependents.
- `search_codebase` finds `C++`, `C#`, `.NET` and queries made only of symbols, such as `->` or `::`.
- The complexity estimate counts ternaries and Kotlin `when` branches.
- `detect_monorepo` names each project's workspaces.

### Fixed
- The Claude Code edit guard reported "signature changed" when only a constant's value, a one-line function body or the layout of a parameter list changed, and listed files of other languages as callers.
- The edit guard read the index as the server last saved it, up to 10 seconds old, so quick successive edits drew wrong warnings.
- The `post-edit-sync` prompt without arguments asked for a sync with an empty summary.
- `get_project_activity` counted some sessions it did not list.
- Go files with Windows line endings could get wrong dependency links.
- With `--refresh-interval off`, several kinds of change went unnoticed.
- A file replaced by a hidden directory could stay in the index of a watching server.
- Cancelled searches, reference lookups and reviews now stop early.

### Performance
- The index is about 40% larger and peak memory about 10% higher, for the type information. References to very common names take up to 200 ms on 10,000 files.

### Changed
- Existing indexes are parsed again once.

## [2.3.0] - 2026-12-29

### Added
- The Claude Code edit hook now tells the agent what an edit broke: definitions removed while still in use, changed signatures with callers, risky lines and tests to run. It says nothing otherwise. Before, its output was discarded. Run `repoquiver init` again to get it.
- `scripts/eval-retrieval.py` measures how well search finds the files that past commits changed.

### Better answers
- `get_task_context` shares its budget among the best files and picks excerpts by the task's rarest words. On 600 commits from six open-source projects, the files changed by a commit were listed within 4,000 tokens 78% of the time, up from 57%.
- `search_codebase`, `semantic_search` and `get_task_context` also rank by which files similar past commits changed. Common words and mid-word matches count for less.
- `find_references` leaves out matches that imports and syntax show refer to something else, and says how many.
- `find_symbol` finds functions assigned to JavaScript objects and prototypes, TypeScript interface methods, Python module variables, unexported Go constants and variables, and Java constants and annotation elements.
- `require('../..')` and more Rust paths are linked.

### Fixed
- Tools that claimed more than they did: cyclomatic complexity was missing or wrong outside a few languages; the brief promised session notes and showed none; `search_commits` treated text as a pattern; `get_token_stats` listed file counts as tokens by language; all tools were marked destructive.
- Array arguments, such as `files: [...]`, were silently ignored. Ignored arguments are now named in the reply.
- `repoquiver init some/dir --dry-run` wrote to the current directory. Stray arguments are now refused.
- A running server could disagree with a fresh one after changes to `go.mod`, `tsconfig.json` or `package.json`, to hidden directories, or when a directory replaced a file.
- `review_changes` with only `from` left out uncommitted work.
- `^` and `$` in regular-expression searches matched only the start and end of a file.
- A scoped repository map did not count importers outside the scope.

### Changed
- Replies use about 17% fewer tokens.
- Reviews and syncs over many files run in parallel.
- Existing indexes are parsed again once.

## [2.2.0] - 2026-12-28

### Added
- One-command install of a release binary, with SHA-256 verification: `get.sh` (Linux, macOS) and `get.ps1` (Windows).
- The `<script>` blocks of `.vue` and `.svelte` files are indexed, including their imports.
- `find_symbol` finds C typedef names, `#define` macros and Go interface methods.
- `find_references` follows aliased imports and exports in JavaScript, TypeScript and Python.
- `review_changes` reviews new files that git does not track yet, and reports removed or renamed functions and exports with the code that still names them.
- `review_changes` and `sync_after_edit` report imports broken by deleting or renaming a file.

### Fixed
- Impact analysis missed dependents: npm, pnpm and yarn workspace packages; `use` of another Cargo workspace crate; Java wildcard imports and same-package classes; Go files of one package; C and C++ implementation files.
- Type-only TypeScript imports, `if TYPE_CHECKING:` imports and Python package re-exports were reported as circular imports.
- Barrel files and `__init__.py` re-exports showed no exports.
- `find_references` and `analyze_impact` listed other types' methods as uses of `Type.method`. Uses whose type cannot be told are marked "matched by name only".
- `analyze_impact` reported "low risk" for a symbol that does not exist.
- Hard-coded passwords shorter than 16 characters, several injection patterns and multi-line empty `catch` blocks were missed; returned Go resources and non-security hashes were flagged.
- `review_changes` marked untouched neighbouring functions as modified, and showed the base branch's new files as deleted.
- Renamed files appeared twice in hotspots and as added plus deleted in commits.
- `init` could delete text between RepoQuiver markers quoted in a code block, corrupted UTF-16 rule files and dropped your additions to its server entry.
- A session over 64 MiB could not be read again. An index too large to load was still saved.
- The server did not start when it could not create `.repoquiver`.
- With `--refresh-interval off`, renaming a directory could leave its old files in the index.
- Large Python comment blocks made later symbols disappear.
- `notifications/cancelled` was ignored, and one slow call blocked all others.

### Security
- Hard-coded secrets are redacted in symbol signatures and doc comments, such as in the repository map.
- `review_changes`, searches with very long queries and `find_references` on very common names could run out of memory.

### Performance
- On 9,000 files: peak memory after queries fell from about 1,030 MB to 600 MB, the CPU cost of one edit from 7.3 s to 0.44 s, a restart from 0.8 s to 0.6 s and the first index from 8.4 s to 6.4 s. Some reference and context queries are 5 to 30 ms slower.
- `repoquiver sync` no longer parses the whole project again while a server is running.

### Changed
- Existing indexes are parsed again once.
- Running `init` again keeps `--lsp` and `--tools core` in an existing entry.
- Replies can arrive in a different order from requests, and say when a result was cut short or the project has more than 50,000 source files.

## [2.1.0] - 2026-12-28

### Added
- Type-aware references for Swift (sourcekit-lsp). RepoQuiver compiles a copy of the sources itself, so `Package.swift`, plugins and macros never run.

### Security
- Language servers no longer receive environment variables whose names mark them as credentials.

### Fixed
- Saving project history could time out on a slow disk when several sessions wrote at once.
- SQL declarations are found when they span lines, share a line, or use MySQL `DEFINER`, Oracle packages, templated schema names and other dialect forms. Added: domains, sequences, schemas, synonyms, packages and events. Routines end at their `END`.
- Token estimates were off by 12% on average and by more than 40% on TOML and dense JSON. They are now within about 5% on average of common tokenizers on source code.

### Performance
- The first index is about a third faster on an 8-CPU machine, and the index file about a quarter smaller. The default number of parser threads is now the CPU count, at most 8, instead of 4; this uses somewhat more memory.

### Changed
- Updated tree-sitter-c-sharp to 0.25, tree-sitter-graphql to 0.3, mimalloc to 3.7, sha2 to 0.11 and signal-hook to 0.4.

## [2.0.0] - 2026-12-28

RepoQuiver is rewritten in Rust. Tool names, resources, prompts and CLI commands are unchanged. See [docs/upgrading.md](docs/upgrading.md).

### Breaking
- `go install` cannot install 2.x. Use a release binary, `cargo install --git`, or the installer scripts. Building from source needs Rust 1.91 or newer and a C compiler.
- The index is now one file, `.repoquiver/index.bin`. Projects are indexed once more; `.repoquiver/index/` can be deleted.
- Removed the web workbench (`server.ts`, the React UI, Bun/npm) and `REPOQUIVER_BIN`.
- Removed the HTTP transport. `init --transport http` is rejected.

### Security
- A project could run commands when opened, through a directory Git treats as a repository or through the repository's Git configuration. **This affects every 1.x release; upgrade.**
- Committed links to devices, and a `tsconfig.json` that extends itself, could hang the server or exhaust its memory. This also affects 1.x.
- The stored index is authenticated with a per-user key, so a committed `.repoquiver` directory cannot replace file contents in tool results.

### Added
- `--tools core` (`REPOQUIVER_TOOLS=core`, `init --tools core`) offers agents ten tools instead of 40.
- Type-aware references for C and C++ (clangd), Java (jdtls) and Kotlin (kotlin-language-server). Java and Kotlin servers see only a copy of the source files, so build tools and annotation processors never run.
- Dependency links for C#, PHP and Swift.

### Performance
- The index is read and written on all cores, and searches no longer rebuild name variants on every query. Restarting with an index on disk, symbol search and context packing are several times faster. The first index of a C, C++ or Java project is slower than in 1.x.

### Changed
- `find_references`, `analyze_impact` and `review_changes` no longer hold up other tools while a language server loads.
- `review_changes` uses language servers when they are enabled.
- Git filters configured only in the repository are not run, and bare repositories have no Git tools.
- All languages except SQL are parsed from tree-sitter syntax trees, including Go and Java, C, C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf and GraphQL. Symbols and references in these languages differ from 1.x.
- Kotlin and Ruby dependencies are inferred from the names a file uses.
- Linux release binaries are statically linked against musl; Windows binaries do not need the Visual C++ redistributable.

## [1.8.2] - 2026-12-27

Version 1.8.1 was not published; its fixes are included here.

### Fixed
- Type-aware Python references could come back empty when asked before Pyright had listed the project's files.
- Windows: type-aware Go references failed when the project path contained a short name such as `RUNNER~1`.
- The TypeScript install hint now names version 5; version 7 has no `tsserver`.

## [1.8.0] - 2026-12-27

### Added
- Type-aware references for Go, TypeScript, JavaScript, Python and Rust through installed language servers (`gopls`, `typescript-language-server`, `pyright`, `rust-analyzer`). `find_references` and symbol-level `analyze_impact` use them when enabled with `--lsp`, `REPOQUIVER_LSP=1`, `lsp: true`, or `repoquiver init --lsp`.
- Name matches that a server did not report are listed separately as "matched by name only", because a server sees only what the project's settings include.
- `repoquiver doctor` lists the language servers it can use.

### Security
- Type-aware references are off by default: language servers can execute code from the project. Enable them only for projects you trust.

## [1.7.0] - 2026-12-27

### Changed
- JavaScript, TypeScript, Python and Rust are parsed from Tree-sitter syntax trees (pure-Go `gotreesitter`, so binaries remain CGO-free). Line-based parsing remains as the fallback for files with syntax errors.
- `find_references` uses the same trees to skip comments and string literals.
- Existing indexes are re-parsed once after upgrading.

### Added
- Rust items inside macros such as `cfg_rt! { ... }`, `macro_rules!` definitions and associated types.
- `.pyi` stub files.

### Fixed
- Local variables inside loops and conditionals, and names from minified bundles, are no longer listed as symbols.

## [1.6.0] - 2026-12-27

### Security
- Symlinks can no longer expose `.env` files or files outside the project to search, context or pattern tools.
- `get_diff`, `review_changes` and `get_git_blame` no longer return the contents of secret files.
- Git tools in a subdirectory project no longer read the rest of the parent repository.
- Harness writes and the data directory refuse links that leave the project. Generated hook commands are shell-quoted.

### Fixed
- `repoquiver init` no longer erases configuration files it cannot parse, or deletes user hooks and text.
- Concurrent processes no longer overwrite each other's session messages.
- Search, `find_references`, symbol extraction and import resolution: many wrong or missing results across Python, TypeScript, Rust, Java and C/C++.
- `get_task_context` stays within its token budget. `optimize_context` no longer deletes code.
- Workbench: workspace switching, the Audit view, Code Explorer symbols and the sync journal work; placeholder data was removed.

### Changed
- Non-Git projects honor `.gitignore`.
- `analyze_impact` reports `UNKNOWN` for languages without import resolution instead of `LOW`.
- Existing indexes are re-parsed once after upgrading.

## [1.5.0] - 2026-12-27

### Security
- The optional workbench now listens on `127.0.0.1` instead of `0.0.0.0`, rejects unknown `Host` headers, and refuses cross-origin state-changing requests.

### Changed
- Upgraded `mcp-go` 0.25.0 → 1.10.0, BadgerDB 4.2.0 → 4.9.6, `fsnotify` 1.7.0 → 1.10.1 and `golang.org/x/sys`. This clears the `govulncheck` findings in `klauspost/compress` and `glog`.
- **Breaking for remote or proxied workbench setups:** set `HOST` to listen on another interface and `ALLOWED_HOSTS` (comma-separated hostnames) to serve other names.
- Minimum Go version is now 1.26 (1.23 no longer receives security fixes).

### Fixed
- `gofmt` and `golangci-lint` failures in CI.
- Dependabot updates for the Bun lockfile.

## [1.4.0] - 2026-12-11

### Added
- **Authoritative Go Core MCP Parity (40 Tools · 5 Live Resources · 3 Workflow Prompts)**:
  - Completed Go MCP parity by adding `repoquiver://audit`, `repoquiver://sync-history`, and `repoquiver://git-status` resources plus `autonomous-start`, `safe-change-workflow`, and `post-edit-sync` workflow prompts in `internal/mcp`.
  - Added deterministic local import cycle detection (`internal/indexer/audit.go`) and thread-safe sync event history tracking in the Go core.
  - Added reversible `uninstall` subcommand and `--dry-run` preview mode in both Go (`internal/harness`, `cmd/repoquiver`) and Node (`server/harnessConfig.ts`, `server/cli.ts`), plus installer script flags (`--dry-run`, `--uninstall` in `install.sh`; `-DryRun`, `-Uninstall` in `install.ps1`).
  - Expanded `doctor` diagnostics with Go runtime version, OS/arch, storage persistence status, local import cycle count, and full 40/5/3 MCP surface counts.
- **Security Hardening**:
  - Secret and credential file denylist (`IsSecretFile` / `isSecretFile`) excluding `.env`, private keys, and auth configs from indexing and direct file reads.
  - Automatic `[REDACTED]` value redaction for `HardcodedSecret` static findings in both Go and TypeScript.
  - Symlink realpath escape validation (`fs.realpathSync`) in TypeScript workspace path resolution matching Go's `filepath.EvalSymlinks`.
  - Strict SSRF protection on optional workbench Git cloning (`validateGitRepoUrl`) blocking private/RFC 1918 IPs, link-local metadata, loopback, embedded credentials, and non-HTTPS schemes, plus `GIT_TERMINAL_PROMPT=0`.
- **Architecture, Engineering, Security & Brand Documentation**:
  - Formalized ADR 0001 designating Go as the single authoritative intelligence engine and the React workbench as an optional thin local client.
  - Created original geometric vector SVG brand assets (`brand/` and `public/favicon.svg`) and brand guidelines.
  - Added engineering audit, language support matrix (Tier 1–3), feature completeness, benchmark methodology, threat model, privacy, path confinement, architecture deep-dives, per-harness integration guides, release process, and automated GitHub release workflow (`.github/workflows/release.yml`).

### Changed
- **Optional Workbench Thin-Client Delegation**: `server/mcpBridge.ts` now auto-discovers `repoquiver` on `PATH` / `./bin/repoquiver` / `REPOQUIVER_BIN`, delegates `resources/read` and `prompts/get` to the Go core when active, and transparently displays the active runtime mode (`Go Authoritative Core` vs `TS Fallback Preview`) in the workbench sidebar.
- **Honest Engineering Disclosures**: Explicitly surfaced approximate token estimation (`~4 chars/token`, not BPE), concept-expanded lexical search (not vector embeddings), Tier 1–3 parser boundaries, heuristic static analysis disclaimers, and `DEGRADED (memory-only)` storage warnings when BadgerDB falls back to memory.

## [1.3.0] - 2026-12-10

### Added
- Zero-touch AI harness bootstrapper (`init`, `sync`, `doctor`), `llms.txt`, `/.well-known/mcp.json`, offline `PostToolUse` hooks, `get_harness_brief`, `sync_after_edit`, Streamable HTTP `/mcp`, and interactive 9-view React workbench.
- Enabled live filesystem watching (`--watch=true`) by default.

## [1.2.0] - 2026-12-06

### Added
- Architectural navigation, impact, and review tools: `get_repo_map`, `find_symbol`, `find_references`, `analyze_impact`, `review_changes`, `get_git_blame`, and `get_code_hotspots`.
- Expanded multi-language parser coverage to 16 languages plus `tsconfig.json` path alias resolution.

## [1.1.0] - 2026-11-28

### Added
- Token-budgeted `get_task_context` packer with 1-hop import graph expansion, automatic staleness refresh (`--refresh-interval`), persistent sessions, and cross-project history.

## [1.0.0] - 2026-11-15

### Added
- Initial Go MCP stdio server with BadgerDB storage, BM25 search, local import graph, git history tools, and monorepo detection.
