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

function writeJsonLine(payload: unknown): void {
  process.stdout.write(`${JSON.stringify(payload)}\n`);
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

  const inFlight = new Set<Promise<void>>();
  let closing = false;

  const finalizeExit = () => {
    if (closing) return;
    closing = true;
    void Promise.allSettled(Array.from(inFlight)).then(() => {
      runtime.shutdown();
      process.exit(0);
    });
  };

  rl.on('line', (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;

    let parsed: unknown;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      writeJsonLine({
        jsonrpc: '2.0',
        id: null,
        error: { code: -32700, message: 'Parse error: invalid JSON' },
      });
      return;
    }

    const task = (async () => {
      if (Array.isArray(parsed)) {
        if (parsed.length === 0) {
          writeJsonLine({
            jsonrpc: '2.0',
            id: null,
            error: { code: -32600, message: 'Invalid Request: empty batch' },
          });
          return;
        }
        const results = await Promise.all(
          parsed.map((item) => handleMcpJsonRpc(runtime, item as McpJsonRpcRequest))
        );
        const nonNull = results.filter((r) => r !== null);
        if (nonNull.length > 0) {
          writeJsonLine(nonNull);
        }
        return;
      }

      const response = await handleMcpJsonRpc(runtime, parsed as McpJsonRpcRequest);
      if (response) {
        writeJsonLine(response);
      }
    })();

    inFlight.add(task);
    void task.finally(() => {
      inFlight.delete(task);
    });
  });

  rl.on('close', finalizeExit);
  process.on('SIGINT', () => {
    runtime.shutdown();
    process.exit(0);
  });
  process.on('SIGTERM', () => {
    runtime.shutdown();
    process.exit(0);
  });
}

void main().catch((err) => {
  process.stderr.write(`[RepoQuiver] Fatal error: ${err instanceof Error ? err.message : String(err)}\n`);
  process.exit(1);
});
