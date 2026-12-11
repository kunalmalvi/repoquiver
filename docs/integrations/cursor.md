# Cursor Integration

RepoQuiver configures Cursor via `.cursor/mcp.json` and an always-applied workspace rule at `.cursor/rules/repoquiver.mdc`.

## Automated Setup

```bash
repoquiver init --project /path/to/repo --harness cursor --dry-run
repoquiver init --project /path/to/repo --harness cursor
repoquiver doctor --project /path/to/repo
```

## Files Modified (Non-Destructive)

| File | Scope Managed by RepoQuiver |
|------|-----------------------------|
| `.cursor/mcp.json` | Merges `mcpServers.repoquiver` while preserving other MCP servers |
| `.cursor/rules/repoquiver.mdc` | Dedicated `alwaysApply: true` rule instructing Cursor to orient with `get_harness_brief`, check `analyze_impact`, and finish with `sync_after_edit` |

## Reversible Uninstall

```bash
repoquiver uninstall --project /path/to/repo --harness cursor
```
