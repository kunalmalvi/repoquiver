# Claude Code Integration

RepoQuiver integrates natively with Claude Code via `.mcp.json`, `.claude/settings.json` (offline-capable `PostToolUse` hook), and `CLAUDE.md`.

## Automated Setup

```bash
# Preview changes without modifying disk
repoquiver init --project /path/to/repo --harness claude --dry-run

# Apply non-destructive configuration and verify
repoquiver init --project /path/to/repo --harness claude
repoquiver doctor --project /path/to/repo
```

## Files Modified (Non-Destructive)

| File | Scope Managed by RepoQuiver |
|------|-----------------------------|
| `.mcp.json` | Adds/updates `mcpServers.repoquiver` only |
| `.claude/settings.json` | Merges RepoQuiver's `PostToolUse` command hook (`repoquiver sync ...`) without disturbing other hooks |
| `CLAUDE.md` | Updates only the block bounded by `<!-- REPOQUIVER:AUTO:START -->` and `<!-- REPOQUIVER:AUTO:END -->` |

## Reversible Uninstall

```bash
repoquiver uninstall --project /path/to/repo --harness claude
```

Removes only RepoQuiver's MCP entry, `PostToolUse` hook, and marked `CLAUDE.md` section while preserving all other user configuration.
