import express from 'express';
import type { Request, Response } from 'express';
import fs from 'node:fs';
import path from 'node:path';
import { RepoQuiverRuntime } from './server/mcpBridge.ts';
import { handleMcpJsonRpc } from './server/mcpProtocol.ts';
import type { McpJsonRpcRequest } from './server/mcpProtocol.ts';
import {
  buildAiSelfInstallPrompt,
  generateHarnessBundles,
  installAutoHarnesses,
  installHarnessBundle,
  uninstallHarnesses,
} from './server/harnessConfig.ts';
import type { HarnessId, TransportMode } from './server/harnessConfig.ts';

const PORT = Number(process.env.PORT || 3000);
const PROJECT_PATH = process.env.PROJECT_PATH || process.cwd();
const STDIO_SCRIPT_PATH = path.resolve(process.cwd(), 'server', 'mcpStdio.ts');
const CLI_SCRIPT_PATH = path.resolve(process.cwd(), 'server', 'cli.ts');

const runtime = new RepoQuiverRuntime(PROJECT_PATH);

function resolveServerOrigin(req: Request): string {
  const proto = (req.headers['x-forwarded-proto'] as string)?.split(',')[0]?.trim() || req.protocol || 'http';
  const host = (req.headers['x-forwarded-host'] as string)?.split(',')[0]?.trim() || req.get('host') || `localhost:${PORT}`;
  return `${proto}://${host}`;
}

async function createServer() {
  const app = express();
  app.use(express.json({ limit: '2mb' }));

  app.get('/api/health', async (_req: Request, res: Response) => {
    try {
      await runtime.ensureReady();
      res.json(runtime.getStatus());
    } catch (err) {
      res.status(503).json({
        ok: false,
        ready: false,
        projectPath: runtime.getActiveRoot(),
        toolCount: 0,
        error: err instanceof Error ? err.message : 'Failed to initialize RepoQuiver',
      });
    }
  });

  app.get('/api/tools', async (_req: Request, res: Response) => {
    try {
      const tools = await runtime.listTools();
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
    const rawArgs =
      req.body && typeof req.body === 'object'
        ? (req.body as { arguments?: unknown }).arguments
        : {};
    const args =
      rawArgs && typeof rawArgs === 'object' && !Array.isArray(rawArgs)
        ? (rawArgs as Record<string, unknown>)
        : {};

    try {
      const result = await runtime.callTool(rawName, args);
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

  app.get('/api/file', async (req: Request, res: Response) => {
    const filePath = typeof req.query.path === 'string' ? req.query.path.trim() : '';
    if (!filePath) {
      res.status(400).json({ error: 'Query parameter "path" is required' });
      return;
    }
    try {
      await runtime.ensureReady();
      const fileData = runtime.readSourceFile(filePath);
      res.json(fileData);
    } catch (err) {
      res.status(404).json({
        error: err instanceof Error ? err.message : `Could not read file ${filePath}`,
      });
    }
  });

  app.get('/api/audit', async (_req: Request, res: Response) => {
    try {
      await runtime.ensureReady();
      res.json(runtime.runRepositoryAudit());
    } catch (err) {
      res.status(500).json({
        error: err instanceof Error ? err.message : 'Repository audit failed',
      });
    }
  });

  // Machine-readable AI agent self-install & MCP discovery endpoints
  app.get('/llms.txt', async (req: Request, res: Response) => {
    const origin = resolveServerOrigin(req);
    const localLlmsPath = path.resolve(process.cwd(), 'llms.txt');
    let content = '';
    if (fs.existsSync(localLlmsPath)) {
      content = fs.readFileSync(localLlmsPath, 'utf8');
    } else {
      content = `# RepoQuiver\n\nAutonomous codebase intelligence MCP server.\n`;
    }
    const liveBlock = `\n## Live Server Connection\n- Streamable HTTP MCP: ${origin}/mcp\n- Discovery Manifest: ${origin}/.well-known/mcp.json\n- Auto-Install CLI: node "${CLI_SCRIPT_PATH}" init --project "${runtime.getActiveRoot()}" --harness auto\n`;
    res.type('text/plain; charset=utf-8').send(`${content.trimEnd()}\n${liveBlock}`);
  });

  app.get('/.well-known/mcp.json', async (req: Request, res: Response) => {
    await runtime.ensureReady();
    const origin = resolveServerOrigin(req);
    const status = runtime.getStatus();
    res.json({
      schemaVersion: '2024-11-05',
      name: status.serverInfo.name,
      version: status.serverInfo.version,
      description:
        'Autonomous, self-managing codebase intelligence MCP server (40 tools, 5 resources, 3 prompts, 16 languages).',
      transports: {
        http: {
          type: 'http',
          url: `${origin}/mcp`,
        },
        stdioNode: {
          command: 'node',
          args: [STDIO_SCRIPT_PATH, '--project', runtime.getActiveRoot()],
        },
        stdioGo: {
          command: 'repoquiver',
          args: ['--project', runtime.getActiveRoot()],
        },
      },
      autoInstall: {
        cliNode: `node "${CLI_SCRIPT_PATH}" init --project "${runtime.getActiveRoot()}" --harness auto`,
        cliGo: `repoquiver init --project "${runtime.getActiveRoot()}" --harness auto`,
        llmsTxt: `${origin}/llms.txt`,
      },
      capabilities: {
        tools: status.toolCount,
        resources: [
          'repoquiver://brief',
          'repoquiver://repo-map',
          'repoquiver://audit',
          'repoquiver://sync-history',
          'repoquiver://git-status',
        ],
        prompts: ['autonomous-start', 'safe-change-workflow', 'post-edit-sync'],
      },
    });
  });

  app.get('/mcp', async (req: Request, res: Response) => {
    await runtime.ensureReady();
    const origin = resolveServerOrigin(req);
    const status = runtime.getStatus();
    res.json({
      protocol: 'MCP JSON-RPC 2.0 (Streamable HTTP)',
      endpoint: `${origin}/mcp`,
      method: 'POST',
      serverInfo: status.serverInfo,
      toolCount: status.toolCount,
      discovery: `${origin}/.well-known/mcp.json`,
      llmsTxt: `${origin}/llms.txt`,
    });
  });

  // Live Streamable HTTP MCP JSON-RPC 2.0 endpoint for autonomous AI harnesses
  app.post('/mcp', async (req: Request, res: Response) => {
    res.setHeader('MCP-Protocol-Version', '2025-03-26');
    const body = req.body;
    if (!body || typeof body !== 'object') {
      res.status(400).json({
        jsonrpc: '2.0',
        id: null,
        error: { code: -32600, message: 'Invalid JSON-RPC request body' },
      });
      return;
    }

    if (Array.isArray(body)) {
      if (body.length === 0) {
        res.status(400).json({
          jsonrpc: '2.0',
          id: null,
          error: { code: -32600, message: 'Invalid Request: empty JSON-RPC batch' },
        });
        return;
      }
      const results = await Promise.all(
        body.map((item) => handleMcpJsonRpc(runtime, item as McpJsonRpcRequest))
      );
      const nonNull = results.filter((r) => r !== null);
      if (nonNull.length === 0) {
        res.status(202).end();
        return;
      }
      res.json(nonNull);
      return;
    }

    const rpcReq = body as McpJsonRpcRequest;
    if (typeof rpcReq.method !== 'string' || !rpcReq.method.trim()) {
      res.status(400).json({
        jsonrpc: '2.0',
        id: rpcReq.id ?? null,
        error: { code: -32600, message: 'Missing JSON-RPC method' },
      });
      return;
    }

    const rpcRes = await handleMcpJsonRpc(runtime, rpcReq);
    if (rpcRes === null) {
      res.status(202).end();
      return;
    }
    res.json(rpcRes);
  });

  app.delete('/mcp', (_req: Request, res: Response) => {
    res.status(204).end();
  });

  // Autonomous Harness Status, Generated Configs/Hooks & Sync Journal
  app.get('/api/harness', async (req: Request, res: Response) => {
    try {
      await runtime.ensureReady();
      const rawTransport = typeof req.query.transport === 'string' ? req.query.transport : 'stdio-node';
      const transport: TransportMode =
        rawTransport === 'http' || rawTransport === 'stdio-go' ? rawTransport : 'stdio-node';
      const origin = resolveServerOrigin(req);
      const activeRoot = runtime.getActiveRoot();
      const bundles = generateHarnessBundles({
        projectRoot: activeRoot,
        serverOrigin: origin,
        stdioScriptPath: STDIO_SCRIPT_PATH,
        cliScriptPath: CLI_SCRIPT_PATH,
        transport,
      });
      const initCommand =
        transport === 'stdio-go'
          ? `repoquiver init --project "${activeRoot}" --harness auto --transport stdio-go`
          : transport === 'http'
            ? `node "${CLI_SCRIPT_PATH}" init --project "${activeRoot}" --harness auto --transport http --server-url "${origin}"`
            : `node "${CLI_SCRIPT_PATH}" init --project "${activeRoot}" --harness auto --transport stdio-node`;

      res.json({
        projectPath: activeRoot,
        mcpEndpoint: `${origin}/mcp`,
        discoveryUrl: `${origin}/.well-known/mcp.json`,
        llmsTxtUrl: `${origin}/llms.txt`,
        stdioCommand: `node ${STDIO_SCRIPT_PATH} --project ${activeRoot}`,
        initCommand,
        aiInstallPrompt: buildAiSelfInstallPrompt({
          projectRoot: activeRoot,
          serverOrigin: origin,
          cliScriptPath: CLI_SCRIPT_PATH,
          transport,
        }),
        autoWatch: runtime.getAutoWatchStatus(),
        syncEvents: runtime.getSyncEvents(25),
        bundles,
      });
    } catch (err) {
      res.status(500).json({
        error: err instanceof Error ? err.message : 'Failed to load harness status',
      });
    }
  });

  app.post('/api/harness/install', async (req: Request, res: Response) => {
    const body = (req.body && typeof req.body === 'object' ? req.body : {}) as {
      harnessId?: string;
      transport?: string;
      dryRun?: boolean;
    };
    const validIds: HarnessId[] = ['claude', 'cursor', 'windsurf', 'vscode', 'universal'];
    if (!body.harnessId || !validIds.includes(body.harnessId as HarnessId)) {
      res.status(400).json({ error: 'Valid harnessId (claude, cursor, windsurf, vscode, universal) is required.' });
      return;
    }
    const transport: TransportMode =
      body.transport === 'http' || body.transport === 'stdio-go' ? body.transport : 'stdio-node';
    try {
      await runtime.ensureReady();
      const result = installHarnessBundle({
        projectRoot: runtime.getActiveRoot(),
        harnessId: body.harnessId as HarnessId,
        serverOrigin: resolveServerOrigin(req),
        stdioScriptPath: STDIO_SCRIPT_PATH,
        cliScriptPath: CLI_SCRIPT_PATH,
        transport,
        dryRun: Boolean(body.dryRun),
      });
      res.json(result);
    } catch (err) {
      res.status(400).json({
        error: err instanceof Error ? err.message : 'Failed to install harness configuration',
      });
    }
  });

  app.post('/api/harness/install-auto', async (req: Request, res: Response) => {
    const body = (req.body && typeof req.body === 'object' ? req.body : {}) as {
      mode?: string;
      transport?: string;
      dryRun?: boolean;
    };
    const mode: 'auto' | 'all' = body.mode === 'all' ? 'all' : 'auto';
    const transport: TransportMode =
      body.transport === 'http' || body.transport === 'stdio-go' ? body.transport : 'stdio-node';
    try {
      await runtime.ensureReady();
      const result = installAutoHarnesses({
        projectRoot: runtime.getActiveRoot(),
        serverOrigin: resolveServerOrigin(req),
        stdioScriptPath: STDIO_SCRIPT_PATH,
        cliScriptPath: CLI_SCRIPT_PATH,
        transport,
        mode,
        dryRun: Boolean(body.dryRun),
      });
      res.json(result);
    } catch (err) {
      res.status(400).json({
        error: err instanceof Error ? err.message : 'Failed to auto-install harness configurations',
      });
    }
  });

  app.post('/api/harness/uninstall', async (req: Request, res: Response) => {
    const body = (req.body && typeof req.body === 'object' ? req.body : {}) as {
      dryRun?: boolean;
      transport?: string;
    };
    const transport: TransportMode =
      body.transport === 'http' || body.transport === 'stdio-go' ? body.transport : 'stdio-node';
    try {
      await runtime.ensureReady();
      const activeRoot = runtime.getActiveRoot();
      const result = uninstallHarnesses({
        projectRoot: activeRoot,
        dryRun: Boolean(body.dryRun),
      });
      const bundles = generateHarnessBundles({
        projectRoot: activeRoot,
        serverOrigin: resolveServerOrigin(req),
        stdioScriptPath: STDIO_SCRIPT_PATH,
        cliScriptPath: CLI_SCRIPT_PATH,
        transport,
      });
      res.json({ ...result, bundles });
    } catch (err) {
      res.status(400).json({
        error: err instanceof Error ? err.message : 'Failed to uninstall harness configurations',
      });
    }
  });

  app.post('/api/harness/sync', async (req: Request, res: Response) => {
    const body = (req.body && typeof req.body === 'object' ? req.body : {}) as {
      files?: string[] | string;
      summary?: string;
      trigger?: 'auto-watch' | 'mcp-harness' | 'post-edit-hook' | 'manual';
      recordMemory?: boolean;
      runChecks?: boolean;
    };
    const files = Array.isArray(body.files)
      ? body.files.filter((f): f is string => typeof f === 'string')
      : typeof body.files === 'string'
        ? body.files
            .split(',')
            .map((s) => s.trim())
            .filter(Boolean)
        : [];
    try {
      const result = await runtime.syncAfterEdit({
        files,
        summary: typeof body.summary === 'string' ? body.summary : undefined,
        trigger: body.trigger ?? 'post-edit-hook',
        recordMemory: body.recordMemory !== false,
        runChecks: body.runChecks !== false,
      });
      res.json(result);
    } catch (err) {
      res.status(500).json({
        error: err instanceof Error ? err.message : 'Post-edit sync failed',
      });
    }
  });

  app.get('/api/workspaces', async (_req: Request, res: Response) => {
    await runtime.ensureReady();
    res.json({
      activePath: runtime.getActiveRoot(),
      workspaces: runtime.listWorkspaces(),
    });
  });

  app.post('/api/workspaces/switch', async (req: Request, res: Response) => {
    const targetPath =
      req.body && typeof req.body === 'object' && typeof (req.body as { path?: unknown }).path === 'string'
        ? (req.body as { path: string }).path
        : '';
    if (!targetPath.trim()) {
      res.status(400).json({ error: 'Workspace path is required' });
      return;
    }
    try {
      const active = await runtime.switchWorkspace(targetPath);
      res.json({ active, workspaces: runtime.listWorkspaces() });
    } catch (err) {
      res.status(400).json({
        error: err instanceof Error ? err.message : 'Failed to switch workspace',
      });
    }
  });

  app.post('/api/workspaces/clone', async (req: Request, res: Response) => {
    const repoUrl =
      req.body && typeof req.body === 'object' && typeof (req.body as { url?: unknown }).url === 'string'
        ? (req.body as { url: string }).url
        : '';
    if (!repoUrl.trim()) {
      res.status(400).json({ error: 'Repository URL is required' });
      return;
    }
    try {
      const active = await runtime.cloneAndActivateRepo(repoUrl);
      res.json({ active, workspaces: runtime.listWorkspaces() });
    } catch (err) {
      res.status(400).json({
        error: err instanceof Error ? err.message : 'Failed to clone repository',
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
    void runtime.ensureReady().catch((err) => {
      console.error('RepoQuiver warm-up warning:', err instanceof Error ? err.message : err);
    });
  });

  const handleExit = () => {
    runtime.shutdown();
    server.close(() => process.exit(0));
  };
  process.on('SIGINT', handleExit);
  process.on('SIGTERM', handleExit);
}

void createServer();
