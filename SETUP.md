# Setup

Install the `repoquiver` binary first ([README](README.md#-quick-start)). Then configure your AI tool for a project.

## Automatic setup

```bash
repoquiver init --project /path/to/repo --dry-run   # list the files that would change
repoquiver init --project /path/to/repo             # write them
repoquiver doctor --project /path/to/repo           # check index, git and configs
```

`--harness` chooses what to configure:

| Value | Configures | Files |
|---|---|---|
| `claude` | Claude Code | `.mcp.json`, `.claude/settings.json`, `CLAUDE.md` |
| `cursor` | Cursor | `.cursor/mcp.json`, `.cursor/rules/repoquiver.mdc` |
| `windsurf` | Windsurf | `.windsurf/mcp.json`, `.windsurfrules` |
| `vscode` | VS Code / GitHub Copilot | `.vscode/mcp.json`, `.github/copilot-instructions.md` |
| `universal` | Agents that read `AGENTS.md` | `AGENTS.md`, `.mcp.json` |
| `all` | All of the above | |
| `auto` (default) | The tools detected in the project or your home directory, plus `universal` | |

Add `--lsp` to turn on [type-aware references](docs/type-aware-references.md), only for projects you trust.

The server entry that `init` writes uses the absolute path of the binary and of the project. Run `init` again after moving either.

### What `init` and `uninstall` change

- **JSON files:** only the `repoquiver` server entry, and in `.claude/settings.json` RepoQuiver's `PostToolUse` hook. Other servers and hooks stay. If a file cannot be parsed, no file is changed.
- **Markdown files:** only the block between `<!-- REPOQUIVER:AUTO:START -->` and `<!-- REPOQUIVER:AUTO:END -->`. Markers quoted in a code block are ignored, and files that are not UTF-8 are not edited.
- **Your additions** to the `repoquiver` entry, such as `--lsp` or extra environment variables, are kept and reported.
- **Cursor rule:** a rule file you have edited is left alone and reported.

```bash
repoquiver uninstall --project /path/to/repo                    # everything
repoquiver uninstall --project /path/to/repo --harness cursor   # one tool
```

The installer scripts (`install.sh`, `install.ps1`) build the binary with Cargo and then run these commands for you.

## Manual setup

Use absolute paths. If `repoquiver` is not on the `PATH` your AI tool sees, give the full path to the binary as the command.

### Claude Code

The first time it opens the project, Claude Code asks whether to use the `repoquiver` server it found in `.mcp.json`. The preselected answer is not to; choose **Use this MCP server**. The server's prompts are slash commands such as `/mcp__repoquiver__autonomous-start "add a retry"`; quote an argument of more than one word.

`.mcp.json` in the project:

```json
{
  "mcpServers": {
    "repoquiver": {
      "command": "repoquiver",
      "args": ["--project", "/absolute/path/to/repo"],
      "env": { "PROJECT_PATH": "/absolute/path/to/repo", "WATCH": "true" }
    }
  }
}
```

Or `claude mcp add repoquiver -- repoquiver --project /absolute/path/to/repo`.

Optionally, check each edit as it is made, in `.claude/settings.json`. The hook re-indexes the edited file and, only when there is something to act on, tells the agent: definitions removed while still in use, changed signatures and their callers, risky lines, and tests to run.

```json
{
  "hooks": {
    "PostToolUse": [
      {
        "matcher": "Edit|Write|MultiEdit",
        "hooks": [
          {
            "type": "command",
            "command": "repoquiver sync --hook --project \"/absolute/path/to/repo\" --summary \"PostToolUse auto-sync\" 2>/dev/null || true"
          }
        ]
      }
    ]
  }
}
```

### Cursor, Windsurf, Claude Desktop, Cline, Roo Code and others

The same `mcpServers` entry as above goes into:

- Cursor: `.cursor/mcp.json`
- Windsurf: `.windsurf/mcp.json`
- Claude Desktop: `claude_desktop_config.json` (macOS `~/Library/Application Support/Claude/`, Windows `%APPDATA%\Claude\`, Linux `~/.config/Claude/`)
- Other clients: their MCP server settings

### VS Code / GitHub Copilot

`.vscode/mcp.json` uses `servers`:

```json
{
  "servers": {
    "repoquiver": {
      "command": "repoquiver",
      "args": ["--project", "${workspaceFolder}"]
    }
  }
}
```

### Codex CLI

Codex keeps MCP servers in `~/.codex/config.toml`:

```toml
[mcp_servers.repoquiver]
command = "repoquiver"
args = ["--project", "/absolute/path/to/repo"]
```

`repoquiver init --harness universal` adds the usage rules to `AGENTS.md`.

## Checking the connection

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"check","version":"1"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
  | repoquiver --project /absolute/path/to/repo
```

The first reply names the server `RepoQuiver` and its version; the second lists 36 tools.

## Troubleshooting

| Problem | What to do |
|---|---|
| The client cannot start `repoquiver` | Use the full path of the binary as the command. |
| Old behaviour after upgrading | Check `repoquiver --version`. A 1.x binary from `go install` may come first on `PATH`; see [upgrading](docs/upgrading.md). |
| No or few files indexed | Check `--project`. Files ignored by `.gitignore`, in hidden, `node_modules` or `vendor` directories, larger than 1 MiB, binary or minified are skipped. Outside git, `dist`, `build`, `target`, `out`, `coverage`, `venv` and `env` are skipped too. |
| Git tools fail | `git` must be on `PATH` and the project inside a git repository. |
| `doctor` reports memory-only storage | Another RepoQuiver process holds this project's index. The second one still works but does not save its index. |
| File watch limit reached | Start with `--watch=false`; queries still rescan changed files. |
| Anything else | Run with `--verbose`. Logs go to stderr; stdout carries only the protocol. |
