import express from 'express';
import type { Request, Response } from 'express';
import { spawn, execFile } from 'node:child_process';
import type { ChildProcessWithoutNullStreams } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

const PORT = Number(process.env.PORT || 3000);
const PROJECT_PATH = process.env.PROJECT_PATH || process.cwd();
const BINARY_PATH = process.env.REPOQUIVER_BIN || path.join(os.tmpdir(), 'repoquiver-bin');
const REQUEST_TIMEOUT_MS = 30_000;

interface JsonRpcResponse {
  jsonrpc: string;
  id?: number | string | null;
  result?: unknown;
  error?: {
    code: number;
    message: string;
    data?: unknown;
  };
}

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
  timer: NodeJS.Timeout;
}

interface McpServerInfo {
  name?: string;
  version?: string;
}

function findGoExecutable(): string {
  const candidates = [
    process.env.GO_BIN,
    '/tmp/go/bin/go',
    '/usr/local/go/bin/go',
    'go',
  ].filter((item): item is string => Boolean(item));

  for (const candidate of candidates) {
    if (candidate === 'go') {
      return candidate;
    }
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return 'go';
}

function augmentedPath(): string {
  const existing = process.env.PATH || '';
  const extras = ['/tmp/go/bin', '/usr/local/go/bin'].filter(
    (dir) => !existing.split(path.delimiter).includes(dir)
  );
  return extras.length > 0 ? `${extras.join(path.delimiter)}${path.delimiter}${existing}` : existing;
}

class RepoQuiverBridge {
  private proc: ChildProcessWithoutNullStreams | null = null;
  private startPromise: Promise<void> | null = null;
  private nextId = 1;
  private pending = new Map<number, PendingRequest>();
  private serverInfo: McpServerInfo = {};
  private cachedToolCount = 0;

  private async ensureBinary(): Promise<string> {
    if (fs.existsSync(BINARY_PATH)) {
      return BINARY_PATH;
    }
    const goExe = findGoExecutable();
    const env = { ...process.env, PATH: augmentedPath() };
    await execFileAsync(goExe, ['build', '-o', BINARY_PATH, './cmd/repoquiver'], {
      cwd: PROJECT_PATH,
      env,
      maxBuffer: 10 * 1024 * 1024,
    });
    return BINARY_PATH;
  }

  async ensureStarted(): Promise<void> {
    if (this.proc && !this.proc.killed && this.proc.exitCode === null) {
      return;
    }
    if (this.startPromise) {
      return this.startPromise;
    }
    this.startPromise = this.startInternal().finally(() => {
      this.startPromise = null;
    });
    return this.startPromise;
  }

  private async startInternal(): Promise<void> {
    const binPath = await this.ensureBinary();
    const child = spawn(
      binPath,
      ['--project', PROJECT_PATH, '--refresh-interval', '3s'],
      {
        cwd: PROJECT_PATH,
        env: { ...process.env, PATH: augmentedPath() },
        stdio: ['pipe', 'pipe', 'pipe'],
      }
    );

    this.proc = child;

    const rl = readline.createInterface({ input: child.stdout });
    rl.on('line', (line) => {
      const trimmed = line.trim();
      if (!trimmed) return;
      let msg: JsonRpcResponse;
      try {
        msg = JSON.parse(trimmed) as JsonRpcResponse;
      } catch {
        return;
      }
      if (typeof msg.id === 'number') {
        const entry = this.pending.get(msg.id);
        if (!entry) return;
        this.pending.delete(msg.id);
        clearTimeout(entry.timer);
        if (msg.error) {
          entry.reject(new Error(msg.error.message || 'MCP RPC error'));
        } else {
          entry.resolve(msg.result);
        }
      }
    });

    child.stderr.on('data', (chunk: Buffer) => {
      const text = chunk.toString('utf8').trim();
      if (text && process.env.VERBOSE === 'true') {
        console.error(`[repoquiver] ${text}`);
      }
    });

    child.on('exit', (code, signal) => {
      const reason = new Error(`RepoQuiver MCP process exited (code=${String(code)}, signal=${String(signal)})`);
      for (const [, entry] of this.pending) {
        clearTimeout(entry.timer);
        entry.reject(reason);
      }
      this.pending.clear();
      if (this.proc === child) {
        this.proc = null;
      }
    });

    const initResult = (await this.sendRpc('initialize', {
      protocolVersion: '2024-11-05',
      capabilities: {},
      clientInfo: { name: 'repoquiver-workbench', version: '1.0.0' },
    })) as { serverInfo?: McpServerInfo };

    if (initResult && initResult.serverInfo) {
      this.serverInfo = initResult.serverInfo;
    }

    this.sendNotification('notifications/initialized', {});

    try {
      const listed = (await this.sendRpc('tools/list', {})) as { tools?: unknown[] };
      if (Array.isArray(listed?.tools)) {
        this.cachedToolCount = listed.tools.length;
      }
    } catch {
      // Non-fatal during warm-up
    }
  }

  private sendNotification(method: string, params: Record<string, unknown>): void {
    if (!this.proc || this.proc.killed) return;
    const payload = JSON.stringify({ jsonrpc: '2.0', method, params });
    this.proc.stdin.write(`${payload}\n`);
  }

  private sendRpc(method: string, params: Record<string, unknown>): Promise<unknown> {
    if (!this.proc || this.proc.killed) {
      return Promise.reject(new Error('RepoQuiver MCP process is not running'));
    }
    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: '2.0', id, method, params });

    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`MCP request ${method} timed out after ${REQUEST_TIMEOUT_MS}ms`));
      }, REQUEST_TIMEOUT_MS);

      this.pending.set(id, { resolve, reject, timer });
      this.proc!.stdin.write(`${payload}\n`, (err) => {
        if (err) {
          this.pending.delete(id);
          clearTimeout(timer);
          reject(err);
        }
      });
    });
  }

  async listTools(): Promise<unknown[]> {
    await this.ensureStarted();
    const res = (await this.sendRpc('tools/list', {})) as { tools?: unknown[] };
    const tools = Array.isArray(res?.tools) ? res.tools : [];
    this.cachedToolCount = tools.length;
    return tools;
  }

  async callTool(
    name: string,
    args: Record<string, unknown>
  ): Promise<{ text: string; isError: boolean; durationMs: number }> {
    await this.ensureStarted();
    const started = Date.now();
    const res = (await this.sendRpc('tools/call', {
      name,
      arguments: args,
    })) as {
      content?: Array<{ type?: string; text?: string }>;
      isError?: boolean;
    };

    const parts = Array.isArray(res?.content)
      ? res.content
          .filter((item) => item && typeof item.text === 'string')
          .map((item) => item.text as string)
      : [];

    return {
      text: parts.join('\n'),
      isError: Boolean(res?.isError),
      durationMs: Date.now() - started,
    };
  }

  getStatus(): { ready: boolean; serverInfo: McpServerInfo; toolCount: number } {
    return {
      ready: Boolean(this.proc && !this.proc.killed && this.proc.exitCode === null),
      serverInfo: this.serverInfo,
      toolCount: this.cachedToolCount,
    };
  }

  shutdown(): void {
    if (this.proc && !this.proc.killed) {
      this.proc.kill('SIGTERM');
    }
    this.proc = null;
  }
}

const bridge = new RepoQuiverBridge();

async function createServer() {
  const app = express();
  app.use(express.json({ limit: '2mb' }));

  app.get('/api/health', async (_req: Request, res: Response) => {
    try {
      await bridge.ensureStarted();
      const status = bridge.getStatus();
      res.json({
        ok: true,
        ready: status.ready,
        projectPath: PROJECT_PATH,
        toolCount: status.toolCount,
        serverInfo: status.serverInfo,
      });
    } catch (err) {
      res.status(503).json({
        ok: false,
        ready: false,
        projectPath: PROJECT_PATH,
        toolCount: 0,
        error: err instanceof Error ? err.message : 'Failed to initialize RepoQuiver MCP server',
      });
    }
  });

  app.get('/api/tools', async (_req: Request, res: Response) => {
    try {
      const tools = await bridge.listTools();
      res.json({ tools });
    } catch (err) {
      res.status(500).json({
        error: err instanceof Error ? err.message : 'Failed to list MCP tools',
      });
    }
  });

  app.post('/api/tools/:name', async (req: Request, res: Response) => {
    const rawName = String(req.params.name || '');
    if (!/^[a-z0-9_]+$/.test(rawName)) {
      res.status(400).json({ error: 'Invalid tool name' });
      return;
    }
    const rawArgs = req.body && typeof req.body === 'object' ? (req.body as { arguments?: unknown }).arguments : {};
    const args =
      rawArgs && typeof rawArgs === 'object' && !Array.isArray(rawArgs)
        ? (rawArgs as Record<string, unknown>)
        : {};

    try {
      const result = await bridge.callTool(rawName, args);
      res.json({
        name: rawName,
        text: result.text,
        isError: result.isError,
        durationMs: result.durationMs,
      });
    } catch (err) {
      res.status(500).json({
        error: err instanceof Error ? err.message : `Failed to call tool ${rawName}`,
      });
    }
  });

  const isProd = process.env.NODE_ENV === 'production';
  if (!isProd) {
    const { createServer: createViteServer } = await import('vite');
    const vite = await createViteServer({
      server: { middlewareMode: true, hmr: false },
      appType: 'spa',
    });
    app.use(vite.middlewares);
  } else {
    const distDir = path.resolve(process.cwd(), 'dist');
    app.use(express.static(distDir));
    app.get('/{*splat}', (_req: Request, res: Response) => {
      res.sendFile(path.join(distDir, 'index.html'));
    });
  }

  const server = app.listen(PORT, '0.0.0.0', () => {
    console.log(`RepoQuiver workbench listening on http://localhost:${PORT}`);
    // Pre-warm the Go MCP server asynchronously so port 3000 binds immediately.
    void bridge.ensureStarted().catch((err) => {
      console.error('RepoQuiver warm-up deferred:', err instanceof Error ? err.message : err);
    });
  });

  const handleExit = () => {
    bridge.shutdown();
    server.close(() => process.exit(0));
  };
  process.on('SIGINT', handleExit);
  process.on('SIGTERM', handleExit);
}

void createServer();
