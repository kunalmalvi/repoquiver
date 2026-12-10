#!/usr/bin/env node
import readline from 'node:readline';
import { RepoQuiverRuntime } from './mcpBridge.ts';
import { handleMcpJsonRpc } from './mcpProtocol.ts';
import type { McpJsonRpcRequest } from './mcpProtocol.ts';

function resolveProjectArg(argv: string[]): string {
  for (let i = 0; i < argv.length; i++) {
    if ((argv[i] === '--project' || argv[i] === '-p') && argv[i + 1]) {
      return argv[i + 1];
    }
    if (argv[i].startsWith('--project=')) {
      return argv[i].slice('--project='.length);
    }
  }
  return process.env.PROJECT_PATH || process.cwd();
}

async function main() {
  const projectDir = resolveProjectArg(process.argv.slice(2));
  const runtime = new RepoQuiverRuntime(projectDir);
  await runtime.ensureReady();

  process.stderr.write(
    `[RepoQuiver] Autonomous MCP stdio server ready for ${runtime.getActiveRoot()} (auto-watch: ${runtime.getAutoWatchStatus().active ? 'on' : 'off'})\n`
  );

  const rl = readline.createInterface({
    input: process.stdin,
    crlfDelay: Infinity,
  });

  rl.on('line', (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;
    let parsed: McpJsonRpcRequest;
    try {
      parsed = JSON.parse(trimmed) as McpJsonRpcRequest;
    } catch {
      process.stdout.write(
        `${JSON.stringify({
          jsonrpc: '2.0',
          id: null,
          error: { code: -32700, message: 'Parse error: invalid JSON' },
        })}\n`
      );
      return;
    }

    void handleMcpJsonRpc(runtime, parsed).then((response) => {
      if (response) {
        process.stdout.write(`${JSON.stringify(response)}\n`);
      }
    });
  });

  const cleanup = () => {
    runtime.shutdown();
    process.exit(0);
  };
  rl.on('close', cleanup);
  process.on('SIGINT', cleanup);
  process.on('SIGTERM', cleanup);
}

void main().catch((err) => {
  process.stderr.write(`[RepoQuiver] Fatal error: ${err instanceof Error ? err.message : String(err)}\n`);
  process.exit(1);
});
