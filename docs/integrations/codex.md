# OpenAI Codex CLI Integration

RepoQuiver supports Codex CLI and universal MCP agents via `.mcp.json` and `AGENTS.md`.

## Automated Setup

```bash
repoquiver init --project /path/to/repo --harness universal
repoquiver doctor --project /path/to/repo
```

## Files Modified (Non-Destructive)

| File | Scope Managed by RepoQuiver |
|------|-----------------------------|
| `.mcp.json` | Registers `mcpServers.repoquiver` over stdio (`repoquiver --project <abs-path>`) |
| `AGENTS.md` | Appends/updates the marked autonomous operating protocol (`get_harness_brief`, `analyze_impact`, `sync_after_edit`) |

## Reversible Uninstall

```bash
repoquiver uninstall --project /path/to/repo --harness universal
```
