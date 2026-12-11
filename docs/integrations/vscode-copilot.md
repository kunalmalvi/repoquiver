# VS Code / GitHub Copilot Integration

RepoQuiver configures VS Code's native MCP schema (`"servers"` inside `.vscode/mcp.json`) and GitHub Copilot instructions (`.github/copilot-instructions.md`).

## Automated Setup

```bash
repoquiver init --project /path/to/repo --harness vscode --dry-run
repoquiver init --project /path/to/repo --harness vscode
repoquiver doctor --project /path/to/repo
```

## Files Modified (Non-Destructive)

| File | Scope Managed by RepoQuiver |
|------|-----------------------------|
| `.vscode/mcp.json` | Merges `servers.repoquiver` without disturbing other workspace servers |
| `.github/copilot-instructions.md` | Updates only the `<!-- REPOQUIVER:AUTO:START/END -->` block |

## Reversible Uninstall

```bash
repoquiver uninstall --project /path/to/repo --harness vscode
```
