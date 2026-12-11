# Windsurf Integration

RepoQuiver configures Windsurf via `.windsurf/mcp.json` and a marked section in `.windsurfrules`.

## Automated Setup

```bash
repoquiver init --project /path/to/repo --harness windsurf --dry-run
repoquiver init --project /path/to/repo --harness windsurf
repoquiver doctor --project /path/to/repo
```

## Files Modified (Non-Destructive)

| File | Scope Managed by RepoQuiver |
|------|-----------------------------|
| `.windsurf/mcp.json` | Merges `mcpServers.repoquiver` only |
| `.windsurfrules` | Updates only the `<!-- REPOQUIVER:AUTO:START/END -->` block |

## Reversible Uninstall

```bash
repoquiver uninstall --project /path/to/repo --harness windsurf
```
