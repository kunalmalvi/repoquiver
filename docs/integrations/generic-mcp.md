# Generic MCP Client Integration (Cline, Roo Code, Claude Desktop, Custom Agents)

Any client supporting **MCP `2024-11-05`** over **stdio** or **Streamable HTTP** can connect directly to RepoQuiver.

## Stdio Transport (Recommended — Authoritative Go Binary)

```json
{
  "mcpServers": {
    "repoquiver": {
      "command": "repoquiver",
      "args": ["--project", "/absolute/path/to/repo"],
      "env": {
        "PROJECT_PATH": "/absolute/path/to/repo",
        "WATCH": "true"
      }
    }
  }
}
```

## Streamable HTTP Transport (Optional Local Workbench Server)

When running `bun run dev` (or `NODE_ENV=production bun run start`) on `http://localhost:3000`:

```json
{
  "mcpServers": {
    "repoquiver": {
      "type": "http",
      "url": "http://localhost:3000/mcp"
    }
  }
}
```

Machine-readable discovery manifests are served at `GET /llms.txt` and `GET /.well-known/mcp.json`.

## Protocol Verification

```bash
printf '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"verify","version":"1.0"}}}\n{"jsonrpc":"2.0","id":2,"method":"tools/list"}\n{"jsonrpc":"2.0","id":3,"method":"resources/list"}\n{"jsonrpc":"2.0","id":4,"method":"prompts/list"}\n' \
  | repoquiver --project /absolute/path/to/repo
```

Expected counts: **40 tools**, **5 live resources**, and **3 workflow prompts**.
