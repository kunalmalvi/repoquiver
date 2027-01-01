<p align="center">
  <img src="assets/hero.svg" alt="RepoQuiver: give your AI coding agent a map of your codebase" width="100%" />
</p>

<p align="center">
  <a href="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml"><img src="https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI status" /></a>
  <a href="https://github.com/kunalmalvi/repoquiver/releases/latest"><img src="https://img.shields.io/github/v/release/kunalmalvi/repoquiver?color=0D9488" alt="Latest release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-0D9488" alt="License: MIT" /></a>
  <img src="https://img.shields.io/badge/built%20with-Rust-334155" alt="Built with Rust" />
  <a href="https://modelcontextprotocol.io"><img src="https://img.shields.io/badge/MCP-server-334155" alt="Model Context Protocol server" /></a>
  <a href="CONTRIBUTING.md"><img src="https://img.shields.io/badge/PRs-welcome-14B8A6" alt="Pull requests welcome" /></a>
</p>

<h3 align="center">Your agent explores your code one search at a time.<br/>Hand it the map.</h3>

<p align="center">
  RepoQuiver is a local <a href="https://modelcontextprotocol.io">MCP</a> server that tells <b>Claude Code, Cursor, Windsurf, GitHub Copilot and Codex</b><br/>
  where things are, how they connect, and what a change is about to break.
</p>

<p align="center">
  <a href="#-quick-start"><b>🚀 Quick start</b></a> &nbsp;·&nbsp;
  <a href="#-superpowers"><b>✨ Superpowers</b></a> &nbsp;·&nbsp;
  <a href="#-languages"><b>🌍 Languages</b></a> &nbsp;·&nbsp;
  <a href="#-performance"><b>⚡ Performance</b></a> &nbsp;·&nbsp;
  <a href="#-privacy-and-security"><b>🔒 Security</b></a> &nbsp;·&nbsp;
  <a href="#-faq"><b>❓ FAQ</b></a>
</p>

<p align="center">
  <img src="assets/demo.svg" alt="An AI agent asks what a change could break, whether a file is dangerous and which file is riskiest, and RepoQuiver answers" width="100%" />
</p>
<p align="center"><sub>The answers are real RepoQuiver output from a small sample app, shortened.</sub></p>

<table align="center">
  <tr>
    <td align="center" width="20%"><h2>36</h2><sub>tools for your agent</sub></td>
    <td align="center" width="20%"><h2>16</h2><sub>languages</sub></td>
    <td align="center" width="20%"><h2>0.7&nbsp;s</h2><sub>restart on<br/>10,000 files</sub></td>
    <td align="center" width="20%"><h2>0</h2><sub>API keys, accounts or<br/>network requests of its own</sub></td>
    <td align="center" width="20%"><h2>1</h2><sub>binary; no database<br/>or service</sub></td>
  </tr>
</table>
<p align="center"><sub>Git history tools need <code>git</code>. Type-aware references are optional and use language servers you install: separate programs that can use the network unless restricted.</sub></p>

---

## 🤔 Why it matters

An AI agent is only as good as what it can see. Left alone, it searches for words and opens files, spending its context on code that doesn't matter and guessing at the rest.

| Your agent needs to know | 😵 With text search | 🎯 With RepoQuiver |
|---|---|---|
| What should I read for this task? | Guess file names, open them one by one | The relevant code, ranked and packed into your token budget |
| Who calls this function? | Every line containing the word | Call sites with their enclosing functions, comments and strings skipped |
| Which `Close` is this? | All of them | The right one, using your language server |
| What breaks if I change this? | 🤷 | Callers by hop, the tests that reach it, and files that usually change with it |
| Where does the trouble live? | Read the git log by hand | Hotspots ranked by churn, complexity and fan-in |
| What did we decide yesterday? | Gone with the chat | Sessions that survive restarts |

## ✨ Superpowers

<p><sub>Every output below is real, trimmed for length.</sub></p>

<table>
  <tr>
    <td width="50%" valign="top">
      <h3><a href="#-the-right-code-in-one-call">🎯 Context in one call</a></h3>
      Describe the task. Get the code that matters, within the budget you set.
    </td>
    <td width="50%" valign="top">
      <h3><a href="#-see-the-blast-radius-first">💥 Blast radius</a></h3>
      Callers and tests, <i>before</i> the edit.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <h3><a href="#-review-a-change-in-one-call">🔍 Change review</a></h3>
      Changed symbols, outside callers and tests to run.
    </td>
    <td valign="top">
      <h3><a href="#-references-that-understand-types">🧠 Type-aware references</a></h3>
      Tells your <code>Close</code> from everyone else's, in 10 languages.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <h3><a href="#-find-the-code-that-will-bite-you">🔥 Hotspots</a></h3>
      Files that change often, are complex and have many importers.
    </td>
    <td valign="top">
      <h3><a href="#-catch-risky-code">🚨 Risk checks</a></h3>
      Secrets, injection and weak crypto, flagged as your agent edits.
    </td>
  </tr>
  <tr>
    <td valign="top" colspan="2">
      <h3><a href="#-guard-every-edit">🛂 Edit guard for Claude Code</a></h3>
      Speaks up right after an edit that breaks something, and stays quiet otherwise.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <h3><a href="#-memory-that-survives-restarts">💾 Memory</a></h3>
      What your agent records is there next session.
    </td>
    <td valign="top">
      <h3><a href="#-privacy-and-security">🔒 Safe on strangers' code</a></h3>
      Opening a cloned repository runs nothing from it, by default.
    </td>
  </tr>
</table>

### 🎯 The right code, in one call

Here RepoQuiver reads its own source: about 200 files and **790,000 tokens**. One `get_task_context` call picked out what matters in under **4,000**.

```text
# Context for: reject a session message that would push the session file over its size limit

~3974 of 4000 tokens used: 0 full, 8 excerpts, 0 outlines; 33 more candidates omitted.

1. src/session.rs (excerpt, ~1188 tokens) - matches session, message, push, size; dependency of #3 [imports: #3]
2. src/mcp/handlers/sessions.rs (excerpt, ~586 tokens) - matches session, message, push, size [imports: #7]
3. src/session/tests.rs (excerpt, ~392 tokens) - matches session, message, size, limit; dependency of #1 [imports: #1]
4. src/mcp/handlers/lifecycle.rs (excerpt, ~280 tokens) - matches session, message, push, size [imports: #5, #2, #7, #1]
... 4 more, then other files worth a look, then the code
```

**Measured, not promised.** We replayed 600 real commits from flask, gin, zod, ripgrep, express and gson: give RepoQuiver the commit message, and check whether the files that commit changed are in the answer. Within 4,000 tokens it showed **79%** of them (a plain word-count search: 11%). Run it on your own repositories with [`scripts/eval-retrieval.py`](scripts/eval-retrieval.py).

### 💥 See the blast radius first

*"I'm about to change `charge()`."* Before touching it, your agent knows who calls it and which test to run.

```text
Impact analysis for src/payments/charge.ts :: charge
Risk level: MEDIUM: 3 functions outside tests call into it (2 other files call it directly), within 2 hops

Calls into the change, hop 1 (2):
  - src/checkout.ts: checkout:4
  - src/subscriptions.ts: renew:4

Hop 2, calls into hop 1 (1):
  - src/api.ts: handle:5 → checkout

Affected tests to run (1 file):
  reach it through callers:
  - tests/checkout.test.ts

Importing src/payments/charge.ts, no call found (not counted above):
  - src/payments/index.ts
```

### 🔍 Review a change in one call

Add a `currency` parameter, then ask *"review my changes"*:

```text
# Change Review (working tree vs HEAD)

- src/payments/charge.ts [modified, +2/-5]
  Modified symbols:
    * export function charge(customerId: string, cents: number, currency = 'usd'): string (L2)
      external callers: 4 reference(s) outside changed files

## Downstream Dependents Not In This Diff (2)
  - src/checkout.ts
  - src/subscriptions.ts

## Recommended Tests To Run (1)
  - tests/checkout.test.ts
```

### 🧠 References that understand types

Two types, two methods called `Close`, and both values come from constructors: `conn := db.Open()`, `local := cache.New()`. RepoQuiver reads what those functions are declared to return, so `Conn.Close` lists only the call on `conn`:

```text
Note: not listed: 1 other lines where the name means something else (another type's member, a local, a key, another definition); search_codebase shows every match.

Usages (1):
  - main.go:11 [call in main]: defer conn.Close()
```

This works for Java, Go, Rust, TypeScript, JavaScript and Python, from what the project itself declares. Where that does not settle it, such as a value from a library call, the line is kept, marked `matched by name only`, and listed after the confirmed ones. Turn on `--lsp` to have an installed language server settle those too.

### 🛂 Guard every edit

With Claude Code, `repoquiver init` installs a hook that runs after each edit. When the edit breaks something, the agent is told at once:

```text
RepoQuiver, after your edit of src/charge.ts:
- `refund` removed; still referenced in src/checkout.ts:1, src/checkout.ts:2
- signature changed: export function charge(id: string, cents: number, currency: string): string (used in src/checkout.ts:1, src/checkout.ts:2)
- src/charge.ts:1 HardcodedSecret: const API_KEY = '[REDACTED]';
Tests to run: tests/checkout.test.ts
```

When there is nothing to act on, it says nothing and costs no context. It compares with the last commit, so it needs git. We run it inside real Claude Code to check that the note reaches the model ([`scripts/test-claude-code.py`](scripts/test-claude-code.py)).

### 🔥 Find the code that will bite you

`get_code_hotspots` combines how often a file changes, how complex it is and how much depends on it.

```text
1. src/payments/charge.ts
   churn: 4 commit(s), +8/-0 lines | size: 6 lines, 1 symbols | max complexity: 2 | used by: 2
2. src/checkout.ts
   churn: 1 commit(s), +5/-0 lines | size: 6 lines, 1 symbols | max complexity: 1 | used by: 2
```

### 🚨 Catch risky code

`detect_patterns` flags common mistakes, and never echoes the secret back in its findings.

```text
=== security (2) ===
  [warning] line 1 HardcodedSecret: const API_KEY = '[REDACTED]';
  [warning] line 4 SQLInjection: return db.query("SELECT * FROM orders WHERE id = '" + id + "'");
```

These are fast pattern checks. Keep your compiler, tests and security scanner.

### 💾 Memory that survives restarts

Sessions, messages and notes about recent work are stored on your machine. `get_harness_brief` hands a new chat the architecture, the git state and where you left off, in one call.

## 🚀 Quick start

**1. Install** with one command. It downloads the release binary for your system, checks its SHA-256 and installs it for your user, without `sudo`.

```bash
# Linux and macOS
curl -fsSL https://raw.githubusercontent.com/kunalmalvi/repoquiver/main/get.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/kunalmalvi/repoquiver/main/get.ps1 | iex
```

Prefer to build it? `cargo install --git https://github.com/kunalmalvi/repoquiver --locked`

**2. Connect your AI tool.** `init` detects what you use.

```bash
repoquiver init --project /path/to/your/repo --dry-run   # preview
repoquiver init --project /path/to/your/repo             # apply
repoquiver doctor --project /path/to/your/repo           # check
```

**3. Ask.** Restart your AI tool and try:

> Give me the RepoQuiver brief for this project.

Claude Code asks once whether to use a server that comes with a project. Choose to use it; the preselected answer is to continue without.

Changed your mind? `repoquiver uninstall --project /path/to/your/repo` removes what `init` added.

<details>
<summary><b>📦 More ways to install</b></summary>

#### Choosing a version or a folder

Set `REPOQUIVER_VERSION` or `REPOQUIVER_INSTALL_DIR` for the one-command installer. The default folder is `~/.local/bin`, or `%LOCALAPPDATA%\Programs\repoquiver` on Windows.

#### Release binary

Files are named `repoquiver-<version>-<os>-<arch>`: `linux`, `darwin` (macOS) and `windows` on `amd64` and `arm64` (`.exe` on Windows). Save the file on your `PATH` as `repoquiver` and make it executable on Linux and macOS.

Check a download against `checksums.txt` from the same release, or verify where it was built:

```bash
gh attestation verify repoquiver-<version>-<os>-<arch> --repo kunalmalvi/repoquiver
```

#### From source

Needs Rust 1.91 or newer ([rustup](https://rustup.rs)) and a C compiler for the tree-sitter grammars (on Windows, the Visual Studio Build Tools).

#### Installer scripts

From a clone, these build with Cargo and then configure your AI tools for one project:

```bash
./scripts/install.sh --project /path/to/your/repo         # macOS, Linux
.\scripts\install.ps1 -Project "C:\path\to\your\repo"     # Windows PowerShell
```

Both accept a harness name (`--harness`, `-Harness`), a preview (`--dry-run`, `-DryRun`) and removal (`--uninstall`, `-Uninstall`).

</details>

<details>
<summary><b>🔧 Manual MCP configuration</b></summary>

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

VS Code, Codex CLI, Claude Desktop and others are covered in [SETUP.md](docs/SETUP.md).

</details>

### 🤝 Works with your tools

| Tool | Set up by `repoquiver init` |
|---|---|
| **Claude Code** | ✅ server entry, [edit guard](#-guard-every-edit), `CLAUDE.md` rules |
| **Cursor** | ✅ |
| **Windsurf** | ✅ |
| **VS Code / GitHub Copilot** | ✅ |
| Agents that read `AGENTS.md` | ✅ |
| Codex CLI, Claude Desktop, Cline, Roo Code, any MCP client | ✍️ [one manual entry](docs/SETUP.md#manual-setup) |

`init` adds only its own entries and leaves the rest of your files alone.

> [!TIP]
> Claude Code loads tool definitions only when it needs them. Other clients may load all of them into every session: all 36 cost about 4,300 tokens. `--tools core` offers the ten a normal workflow needs, for about 1,900.

## 💬 What you can ask

| Say to your agent | Tool it uses |
|---|---|
| "Give me a brief of this repository." | `get_harness_brief` |
| "What do I need to read to add rate limiting?" | `get_task_context` |
| "Who calls `Conn.Close`?" | `find_references` |
| "What breaks if I change `src/auth.rs`?" | `analyze_impact` |
| "Review my changes." | `review_changes` |
| "Which files are changed most and hardest to maintain?" | `get_code_hotspots` |
| "Why is this line here?" | `get_git_blame`, `get_file_history` |

<details>
<summary><b>🧰 All 36 tools</b></summary>

| Area | Tools |
|---|---|
| Start a task | `get_harness_brief`, `get_task_context`, `get_repo_map`, `get_project_graph` |
| Navigate | `find_symbol`, `find_references`, `get_file_context`, `get_related_files`, `get_code_summary` |
| Search | `search_codebase` (ranked, glob or regex), `semantic_search` |
| Change safely | `analyze_impact`, `review_changes`, `sync_after_edit`, `analyze_code`, `detect_patterns` |
| Git history | `get_git_info`, `get_diff`, `get_changed_files`, `get_commits`, `search_commits`, `get_file_history`, `get_git_blame`, `get_contributors`, `get_code_hotspots` |
| Memory | `create_session`, `get_session`, `list_sessions`, `add_message`, `get_conversation_history` |
| Projects and monorepos | `list_projects`, `search_projects`, `get_project_activity`, `detect_monorepo` |
| Index and context | `index_project`, `get_token_stats` |

There are also 5 resources (`repoquiver://brief`, `repo-map`, `git-status`, `sync-history`, `audit`) and 3 prompts (`autonomous-start`, `safe-change-workflow`, `post-edit-sync`). [API.md](docs/API.md) documents every parameter.

</details>

## 🌍 Languages

| Language | Symbols | Files linked by imports | Type-aware references |
|---|:---:|:---:|---|
| Go | ✅ | ✅ | gopls |
| TypeScript, JavaScript (and Vue, Svelte scripts) | ✅ | ✅ | typescript-language-server |
| Python | ✅ | ✅ | Pyright |
| Rust | ✅ | ✅ | rust-analyzer |
| C, C++ | ✅ | ✅ | clangd |
| Java | ✅ | ✅ | jdtls |
| Kotlin | ✅ | ✅ | kotlin-language-server |
| Swift | ✅ | ✅ | sourcekit-lsp |
| C#, Ruby, PHP | ✅ | ✅ | by name |
| Protobuf | ✅ | ✅ | by name |
| GraphQL, SQL | ✅ | — | by name |

All except SQL are parsed from tree-sitter syntax trees. SQL has its own small reader that handles dialects a grammar tends to fail on. Details: [language support](docs/language-support.md).

> [!IMPORTANT]
> Type-aware references are off by default. Turn them on with `repoquiver init --lsp`, the `--lsp` flag or `REPOQUIVER_LSP=1`, after installing the language server you need. Use them **only on projects you trust**: language servers can run code from the project, and RepoQuiver does not sandbox them. See [type-aware references](docs/type-aware-references.md).

## ⚙️ How it works

```mermaid
flowchart LR
    agent["🤖 Your AI agent"] <-->|"MCP over stdio"| server["🏹 RepoQuiver"]
    repo["📁 Your repository"] -->|"parse and watch"| server
    git["🕰️ git history"] --> server
    server <--> index[("Local index<br/>.repoquiver/")]
    lsp["🧠 Language servers<br/>(optional)"] -.-> server
```

1. **Parse.** Source files are parsed in parallel for symbols and imports.
2. **Link.** Imports become a graph, so the most depended-on files rank first.
3. **Watch.** Edits are picked up as you work.
4. **Answer.** Each reply is sized for a model to read.

More in [ARCHITECTURE.md](docs/ARCHITECTURE.md).

## ⚡ Performance

Measured with 3.0.0 on **10,000 files** (200 MB of Rust, C, JavaScript, TypeScript, Python and Go) on a shared 8-CPU Linux machine:

| Operation | Time or size |
|---|---|
| First answer, project never indexed | **7 s** |
| Restart, index already on disk | **0.7 s** |
| Edit visible to a query | **0.3 s** |
| `find_symbol` | 40 ms |
| `find_references` | 20 ms; up to 200 ms for very common names |
| `search_codebase` | 80 ms |
| `get_task_context` | 120 ms |
| Peak memory | about 700 MB |
| Index on disk | 65 MB |

[`bench/`](bench/README.md) times eight public repositories anyone can fetch. 3.2.0 indexes 50,000 files at the same speed, memory and size as 3.0.0; lookups there are up to 10% slower than in 3.1.0. `analyze_impact` walks callers and takes 0.25 to 0.6 s for a function on 50,000 files. Results vary with your languages and hardware. In a git repository, the first search after a new commit also reads recent history, which takes up to a few hundred milliseconds.

## 🔒 Privacy and security

- **Stays local.** RepoQuiver itself opens no ports, makes no network requests and has no telemetry. What it returns goes to your AI tool, which may send it to its model provider.
- **Language servers are other programs.** They are off unless you pass `--lsp`, and may use the network. Add `--lsp-restricted` to run them without network or your credential files (Linux and macOS).
- **Built for code you didn't write.** With default settings, nothing from the project is run, including commands hidden in its git configuration.
- **Stays inside the project.** Paths and symlinks that lead outside it are refused.
- **Skips credential files.** `.env`, private keys, `.npmrc` and similar are not indexed or returned.
- **Tested against hostile repositories.** [`scripts/adversarial-test.py`](scripts/adversarial-test.py) runs in CI: deeply nested code, malformed manifests, links and secrets, and Git settings that name commands.
- **Verifiable releases.** Every binary has a checksum and a build provenance attestation.

The threat model is in [SECURITY.md](SECURITY.md).

> [!WARNING]
> Every 1.x release can be made to run commands by a hostile project. [Upgrade to 2.x](docs/upgrading.md).

## 📏 Know the limits

We would rather you hear these from us.

- **Calls are labelled by how they are known.** *Confirmed*: types, imports or a language server establish it. *Likely*: inferred from names, which is all there is for C, C++, C#, Ruby, PHP, Kotlin and Swift without `--lsp`. *Unknown*: could not be resolved. Finding no caller is never proof that there is none: reflection, names built at run time and code outside the repository are not seen.
- **Without `--lsp`**, references come from the source text. On eight open-source repositories (Go, TypeScript, JavaScript, Python, Java), checked against each language's own type checker, calls not marked `matched by name only` were **99.5 to 100% correct** and covered 83 to 100% of real calls, per repository. Treat marked lines as leads. [`bench/`](bench/README.md) reproduces every number here.
- **`analyze_impact`** found 89 to 100% of the files within two calls of a change on seven of those repositories, and 2 to 21% of the files it listed were not among them. The eighth, fastify, scored 79% and 72%, partly through [gaps in the ground truth](bench/README.md#what-the-numbers-leave-out). Call sites it labels confirmed were right 97% of the time, likely ones 71%.
- **Finding files for a task** works best in a repository with git history. Without it, ranking relies on words and imports.
- **Dependency links are read from the source text.** A Go import links to the files of the package that declare a name the file selects, or that have an `init`. Without types, a method or field name links to every such file, and within a package only when one file declares it. Names created by macros or code generators are not seen.
- **Removed functions and broken imports** in `review_changes` are found by name, so check them before acting.
- **Vue and Svelte:** script blocks are indexed; uses that appear only in a template are not.
- **Secret masking is pattern matching, not protection.** Findings and signatures mask common token formats, values given to names like `password` or `api_key`, passwords in connection strings and literals joined on one line. An unusual format, or a secret built over several lines, gets through. Search results and packed context show files as they are.
- **`semantic_search`** expands a topic into related words. It does not use embeddings.
- **Token counts** are estimates, within about 5% of common tokenizers on source code on average.
- **No limits by default, so memory is yours to watch.** Every source file is indexed, however large and however many: about 2 GB at peak for 50,000 files (440 MB of code). Huge generated files cost the most: on 5,400 files (266 MB) that include parser tables of up to 36 MB, the peak was 2.7 GB, and 0.7 GB with `--max-file-size 1MB`. Binary and minified files and whatever git ignores are skipped. [Budgets](#-configuration) set limits, and replies say what they left out.
- **Very large answers take time.** `analyze_impact` on a function with thousands of callers answers within seconds with what it has found and says what it left out. Asking for all of it (`limit` over 200) took 7 minutes for 20,000 callers in 70,000 files.

## 🎛️ Configuration

<details>
<summary><b>Flags, environment variables and YAML keys</b></summary>

Flags override environment variables, which override the YAML file given by `--config`, which overrides the defaults.

| Flag | Environment | YAML key | Default | Meaning |
|---|---|---|---|---|
| `--project` | `PROJECT_PATH` | `project_path` | `.` | Repository to index |
| `--watch` | `WATCH` | `watch` | `true` | Watch files and re-index changes |
| `--refresh-interval` | `REFRESH_INTERVAL` | `refresh_interval` | `2s` | How stale the index may be before a query rescans; `off` to scan once and rely on `--watch` ([limits](docs/API.md#conventions)) |
| `--lsp` | `REPOQUIVER_LSP` | `lsp` | `false` | Type-aware references |
| `--lsp-restricted` | `REPOQUIVER_LSP_RESTRICTED` | `lsp_restricted` | `false` | Language servers without network, credential files or other variables |
| `--tools` | `REPOQUIVER_TOOLS` | `tools` | `all` | `core` to offer ten tools instead of 36 |
| `--verbose` | `VERBOSE` | `verbose` | `false` | Debug logging to stderr |
| — | `WORKERS` | `workers` | CPU count, at most `8` | Parser threads (1–64) |
| — | `HISTORY_DIR` | `history_dir` | user config directory | Cross-project history |
| `--config` | `CONFIG_PATH` | — | — | YAML config file |

</details>

<details>
<summary><b>Resource budgets, for repositories too large or not trusted</b></summary>

All are off by default. When a budget leaves a file out, replies that draw on the index end with a note saying so, and `analyze_impact` reports unknown risk instead of low when it finds no caller.

| Flag | Environment | YAML key | What it limits |
|---|---|---|---|
| `--max-file-size` | `REPOQUIVER_MAX_FILE_SIZE` | `max_file_size` | Leave out files larger than this, such as `2MB` |
| `--max-files` | `REPOQUIVER_MAX_FILES` | `max_files` | Index at most this many files, the first in path order |
| `--max-total-size` | `REPOQUIVER_MAX_TOTAL_SIZE` | `max_total_size` | Index files in path order while their sizes add up to this, such as `500MB` |
| `--max-memory` | `REPOQUIVER_MAX_MEMORY` | `max_memory` | Add no file while the process holds more, such as `2GB`. Files being parsed finish, so the peak can go well past it; pair it with `max_file_size` |
| `--index-timeout` | `REPOQUIVER_INDEX_TIMEOUT` | `index_timeout` | Time one scan spends reading files, such as `30s`. Later scans continue where it stopped |
| `--parse-timeout` | `REPOQUIVER_PARSE_TIMEOUT` | `parse_timeout` | Parser time per file (2 s by default); a file over it stays searchable but may lack symbols |

</details>

## ❓ FAQ

<details>
<summary><b>Is it free?</b></summary>

Yes. RepoQuiver is open source under the [MIT license](LICENSE), for personal and commercial use.
</details>

<details>
<summary><b>Does my code leave my machine?</b></summary>

RepoQuiver itself makes no network requests. Your AI tool receives what RepoQuiver returns and handles it as it handles any other file it reads. If you turn on `--lsp`, the language servers are separate programs; `--lsp-restricted` cuts them off from the network.
</details>

<details>
<summary><b>Do I need an API key, a database or Docker?</b></summary>

No. It is one binary, and the index is a file inside your project. The Git history tools need `git`, and type-aware references need the language server for your language.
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

Yes. The one-command installer works on macOS as on Linux.
</details>

## 🛠️ Contributing

Issues and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to build and test, and [BUILD.md](docs/BUILD.md) covers releases.

Good places to help:

- 🧠 Type-aware references for C#, Ruby and PHP
- 🧱 Sandboxing language servers
- 🔎 Search by meaning that still runs locally
- 🐞 Trying it on your codebase and [reporting what went wrong](https://github.com/kunalmalvi/repoquiver/issues/new/choose)

Please report security problems privately, as described in [SECURITY.md](SECURITY.md). Everyone taking part is expected to follow the [code of conduct](CODE_OF_CONDUCT.md).

## 📚 Documentation

| Read | For |
|---|---|
| [SETUP.md](docs/SETUP.md) | Setting up each AI tool, and troubleshooting |
| [API.md](docs/API.md) | Tools, resources and prompts |
| [Language support](docs/language-support.md) | What is parsed and linked per language |
| [Type-aware references](docs/type-aware-references.md) | Language servers and what they may run |
| [Upgrading](docs/upgrading.md) | Moving from 1.x |
| [ARCHITECTURE.md](docs/ARCHITECTURE.md), [BUILD.md](docs/BUILD.md) | How it is built |
| [CHANGELOG.md](CHANGELOG.md) | What changed |
| [llms.txt](llms.txt) | Instructions an AI agent can follow to install it |

## 📄 License

[MIT](LICENSE). Licenses of the dependencies are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

---

<p align="center">
  <b>If RepoQuiver saves your agent some wandering, <a href="https://github.com/kunalmalvi/repoquiver">give it a ⭐</a> so others can find it.</b>
</p>
