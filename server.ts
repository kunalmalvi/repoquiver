import express from 'express';
import type { Request, Response } from 'express';
import fs from 'node:fs';
import path from 'node:path';
import { GoEngineUnavailableError, GoMcpBridge } from './server/mcpBridge.ts';
import type { JsonRpcRequest } from './server/mcpBridge.ts';
import { checkRequest, parseAllowedHosts } from './server/requestGuard.ts';

const PORT = Number(process.env.PORT || 3000);
const PROJECT_PATH = process.env.PROJECT_PATH || process.cwd();
// Loopback by default: the workbench has no authentication.
const HOST = process.env.HOST || '127.0.0.1';
const ALLOWED_HOSTS = parseAllowedHosts(process.env.ALLOWED_HOSTS);

const bridge = new GoMcpBridge(PROJECT_PATH);

function resolveServerOrigin(req: Request): string {
  const forwardedProto = (req.headers['x-forwarded-proto'] as string)?.split(',')[0]?.trim();
  const proto = forwardedProto === 'https' || forwardedProto === 'http' ? forwardedProto : req.protocol || 'http';
  const host = (req.headers['x-forwarded-host'] as string)?.split(',')[0]?.trim() || req.get('host') || `localhost:${PORT}`;
  return `${proto}://${host}`;
}

function sendRouteError(res: Response, err: unknown, fallbackMessage: string) {
  if (err instanceof GoEngineUnavailableError) {
    res.status(503).json({
      ok: false,
      ready: false,
      code: err.code,
      engineMode: 'unavailable',
      error: err.message,
      diagnostics: err.diagnostics,
    });
    return;
  }
  res.status(500).json({
    error: err instanceof Error ? err.message : fallbackMessage,
  });
}

async function createServer() {
  const app = express();
  app.use((req, res, next) => {
    const rejection = checkRequest(req, ALLOWED_HOSTS);
    if (rejection) {
      res.status(403).json({ error: rejection });
      return;
    }
    next();
  });
  app.use(express.json({ limit: '2mb' }));

  app.get('/api/health', async (_req: Request, res: Response) => {
    try {
      await bridge.ensureReady();
      res.json(bridge.getStatus());
    } catch {
      res.status(503).json(bridge.getStatus());
    }
  });

  app.get('/api/tools', async (_req: Request, res: Response) => {
    try {
      const tools = await bridge.listTools();
      res.json({ tools });
    } catch (err) {
      sendRouteError(res, err, 'Failed to list MCP tools from Go engine');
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
      const result = await bridge.callTool(rawName, args);
      res.json({
        name: rawName,
        text: result.text,
        isError: result.isError,
        durationMs: result.durationMs,
      });
    } catch (err) {
      sendRouteError(res, err, `Failed to call Go MCP tool ${rawName}`);
    }
  });

  app.get('/api/file', async (req: Request, res: Response) => {
    const filePath = typeof req.query.path === 'string' ? req.query.path.trim() : '';
    if (!filePath) {
      res.status(400).json({ error: 'Query parameter "path" is required' });
      return;
    }
    try {
      const fileData = await bridge.readSourceFileWithContext(filePath);
      res.json(fileData);
    } catch (err) {
      if (err instanceof GoEngineUnavailableError) {
        sendRouteError(res, err, 'Go engine unavailable');
        return;
      }
      res.status(404).json({
        error: err instanceof Error ? err.message : `Could not read file ${filePath}`,
      });
    }
  });

  app.get('/api/audit', async (_req: Request, res: Response) => {
    try {
      const audit = await bridge.getAuditReport();
      res.json(audit);
    } catch (err) {
      sendRouteError(res, err, 'Go repository audit failed');
    }
  });

  app.get('/llms.txt', (req: Request, res: Response) => {
    const origin = resolveServerOrigin(req);
    const localLlmsPath = path.resolve(process.cwd(), 'llms.txt');
    const content = fs.existsSync(localLlmsPath)
      ? fs.readFileSync(localLlmsPath, 'utf8')
      : '# RepoQuiver\n\nGo-authoritative codebase intelligence MCP server.\n';
    const liveBlock = `\n## Live Server Connection\n- Go-Backed HTTP MCP Proxy: ${origin}/mcp\n- Discovery Manifest: ${origin}/.well-known/mcp.json\n- Authoritative Go CLI: repoquiver init --project "${bridge.getActiveRoot()}" --harness auto\n`;
    res.type('text/plain; charset=utf-8').send(`${content.trimEnd()}\n${liveBlock}`);
  });

  app.get('/.well-known/mcp.json', async (req: Request, res: Response) => {
    const origin = resolveServerOrigin(req);
    await bridge.ensureReady().catch(() => undefined);
    const status = bridge.getStatus();
    res.json({
      schemaVersion: status.protocolVersion,
      name: status.serverInfo.name,
      version: status.serverInfo.version,
      authoritativeEngine: 'go',
      connected: status.ready,
      description:
        'Go-authoritative codebase intelligence MCP server (40 tools, 5 resources, 3 prompts, 16 languages).',
      transports: {
        stdioGo: {
          command: 'repoquiver',
          args: ['--project', bridge.getActiveRoot()],
        },
        httpProxy: {
          type: 'http',
          url: `${origin}/mcp`,
        },
      },
      autoInstall: {
        cliGo: `repoquiver init --project "${bridge.getActiveRoot()}" --harness auto`,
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
    const origin = resolveServerOrigin(req);
    await bridge.ensureReady().catch(() => undefined);
    const status = bridge.getStatus();
    res.status(status.ready ? 200 : 503).json({
      protocol: 'MCP JSON-RPC 2.0 (Go-Backed HTTP Proxy)',
      endpoint: `${origin}/mcp`,
      method: 'POST',
      connected: status.ready,
      engineMode: status.engineMode,
      serverInfo: status.serverInfo,
      toolCount: status.toolCount,
      discovery: `${origin}/.well-known/mcp.json`,
      llmsTxt: `${origin}/llms.txt`,
      error: status.error,
    });
  });

  // Transparent JSON-RPC 2.0 HTTP-to-stdio proxy to the authoritative Go MCP binary
  app.post('/mcp', async (req: Request, res: Response) => {
    const body = req.body;
    if (!body || typeof body !== 'object') {
      res.status(400).json({
        jsonrpc: '2.0',
        id: null,
        error: { code: -32600, message: 'Invalid JSON-RPC request body' },
      });
      return;
    }

    try {
      await bridge.ensureReady();
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Authoritative Go MCP engine unavailable';
      res.status(503).json({
        jsonrpc: '2.0',
        id: !Array.isArray(body) ? ((body as JsonRpcRequest).id ?? null) : null,
        error: { code: -32001, message: msg },
      });
      return;
    }

    res.setHeader('MCP-Protocol-Version', bridge.getStatus().protocolVersion);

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
        body.map((item) => bridge.forwardJsonRpc(item as JsonRpcRequest))
      );
      const nonNull = results.filter((r) => r !== null);
      if (nonNull.length === 0) {
        res.status(202).end();
        return;
      }
      res.json(nonNull);
      return;
    }

    const rpcRes = await bridge.forwardJsonRpc(body as JsonRpcRequest);
    if (rpcRes === null) {
      res.status(202).end();
      return;
    }
    res.json(rpcRes);
  });

  app.delete('/mcp', (_req: Request, res: Response) => {
    res.status(204).end();
  });

  // Go-delegated Harness Configuration & Diagnostics API
  app.get('/api/harness', async (req: Request, res: Response) => {
    try {
      await bridge.ensureReady();
      const rawTransport = typeof req.query.transport === 'string' ? req.query.transport : 'stdio-go';
      const transport = rawTransport === 'http' ? 'http' : 'stdio-go';
      const origin = resolveServerOrigin(req);
      const activeRoot = bridge.getActiveRoot();

      const [{ stdout: doctorOut }, syncHistRes] = await Promise.all([
        bridge.runGoCli(['doctor', '--project', activeRoot, '--json']),
        bridge.readResource('repoquiver://sync-history').catch(() => ({ contents: [] })),
      ]);

      const doctor = JSON.parse(doctorOut) as {
        detectedHarnesses?: string[];
        installedHarnesses?: string[];
      };
      const detectedSet = new Set(doctor.detectedHarnesses ?? []);
      const installedSet = new Set(doctor.installedHarnesses ?? []);

      let syncEvents: unknown[] = [];
      try {
        const rawText = syncHistRes.contents?.[0]?.text ?? '[]';
        const parsed = JSON.parse(rawText);
        if (Array.isArray(parsed)) syncEvents = parsed;
      } catch {
        syncEvents = [];
      }

      const harnessCatalog: Array<{ id: 'claude' | 'cursor' | 'windsurf' | 'vscode' | 'universal'; name: string; summary: string }> = [
        { id: 'claude', name: 'Claude Code', summary: '.mcp.json, .claude/settings.json PostToolUse hook, CLAUDE.md rules' },
        { id: 'cursor', name: 'Cursor', summary: '.cursor/mcp.json and .cursor/rules/repoquiver.mdc' },
        { id: 'windsurf', name: 'Windsurf', summary: '.windsurf/mcp.json and .windsurfrules' },
        { id: 'vscode', name: 'VS Code / Copilot', summary: '.vscode/mcp.json and .github/copilot-instructions.md' },
        { id: 'universal', name: 'Universal / Codex / Cline / OpenCode', summary: 'AGENTS.md and standard .mcp.json' },
      ];

      const bundles = harnessCatalog.map((item) => ({
        id: item.id,
        name: item.name,
        summary: item.summary,
        detected: detectedSet.has(item.id),
        detectionReason: detectedSet.has(item.id)
          ? 'Detected by authoritative Go doctor'
          : 'Not detected in workspace or home directory',
        installed: installedSet.has(item.id),
        installedFiles: [],
        files: [],
      }));

      res.json({
        projectPath: activeRoot,
        mcpEndpoint: `${origin}/mcp`,
        discoveryUrl: `${origin}/.well-known/mcp.json`,
        llmsTxtUrl: `${origin}/llms.txt`,
        stdioCommand: `repoquiver --project "${activeRoot}"`,
        initCommand:
          transport === 'http'
            ? `repoquiver init --project "${activeRoot}" --harness auto --transport http --server-url "${origin}"`
            : `repoquiver init --project "${activeRoot}" --harness auto --transport stdio-go`,
        aiInstallPrompt: `Read llms.txt, run \`repoquiver init --project "${activeRoot}" --harness auto --json\` and \`repoquiver doctor --project "${activeRoot}" --json\`, then use RepoQuiver autonomously.`,
        autoWatch: { active: true, watchedDirs: 0, lastScanAt: null },
        syncEvents,
        bundles,
      });
    } catch (err) {
      sendRouteError(res, err, 'Failed to query Go harness status');
    }
  });

  app.post('/api/harness/install', async (req: Request, res: Response) => {
    const body = (req.body && typeof req.body === 'object' ? req.body : {}) as {
      harnessId?: string;
      transport?: string;
      dryRun?: boolean;
    };
    const validIds = ['claude', 'cursor', 'windsurf', 'vscode', 'universal'];
    if (!body.harnessId || !validIds.includes(body.harnessId)) {
      res.status(400).json({ error: 'Valid harnessId (claude, cursor, windsurf, vscode, universal) is required.' });
      return;
    }
    const transport = body.transport === 'http' ? 'http' : 'stdio-go';
    try {
      const cliArgs = [
        'init',
        '--project',
        bridge.getActiveRoot(),
        '--harness',
        body.harnessId,
        '--transport',
        transport,
        '--server-url',
        resolveServerOrigin(req),
        '--json',
      ];
      if (body.dryRun) cliArgs.push('--dry-run');
      const { stdout } = await bridge.runGoCli(cliArgs);
      const parsed = JSON.parse(stdout) as { writtenFiles?: string[]; dryRun?: boolean };
      res.json({
        writtenFiles: parsed.writtenFiles ?? [],
        dryRun: Boolean(parsed.dryRun),
        bundle: { id: body.harnessId, name: body.harnessId },
      });
    } catch (err) {
      sendRouteError(res, err, 'Failed to install harness via Go CLI');
    }
  });

  app.post('/api/harness/install-auto', async (req: Request, res: Response) => {
    const body = (req.body && typeof req.body === 'object' ? req.body : {}) as {
      mode?: string;
      transport?: string;
      dryRun?: boolean;
    };
    const mode = body.mode === 'all' ? 'all' : 'auto';
    const transport = body.transport === 'http' ? 'http' : 'stdio-go';
    try {
      const cliArgs = [
        'init',
        '--project',
        bridge.getActiveRoot(),
        '--harness',
        mode,
        '--transport',
        transport,
        '--server-url',
        resolveServerOrigin(req),
        '--json',
      ];
      if (body.dryRun) cliArgs.push('--dry-run');
      const { stdout } = await bridge.runGoCli(cliArgs);
      const parsed = JSON.parse(stdout) as {
        selectedHarnesses?: string[];
        writtenFiles?: string[];
        dryRun?: boolean;
      };
      res.json({
        mode,
        dryRun: Boolean(parsed.dryRun),
        selectedHarnesses: parsed.selectedHarnesses ?? [],
        writtenFiles: parsed.writtenFiles ?? [],
        bundles: [],
      });
    } catch (err) {
      sendRouteError(res, err, 'Failed to auto-install harnesses via Go CLI');
    }
  });

  app.post('/api/harness/uninstall', async (req: Request, res: Response) => {
    const body = (req.body && typeof req.body === 'object' ? req.body : {}) as { dryRun?: boolean };
    try {
      const cliArgs = ['uninstall', '--project', bridge.getActiveRoot(), '--harness', 'all', '--json'];
      if (body.dryRun) cliArgs.push('--dry-run');
      const { stdout } = await bridge.runGoCli(cliArgs);
      const parsed = JSON.parse(stdout) as {
        projectRoot?: string;
        dryRun?: boolean;
        cleanedFiles?: string[];
        removedFiles?: string[];
      };
      res.json({
        projectRoot: parsed.projectRoot ?? bridge.getActiveRoot(),
        dryRun: Boolean(parsed.dryRun),
        cleanedFiles: parsed.cleanedFiles ?? [],
        removedFiles: parsed.removedFiles ?? [],
        bundles: [],
      });
    } catch (err) {
      sendRouteError(res, err, 'Failed to uninstall harnesses via Go CLI');
    }
  });

  app.post('/api/harness/sync', async (req: Request, res: Response) => {
    const body = (req.body && typeof req.body === 'object' ? req.body : {}) as {
      files?: string[] | string;
      summary?: string;
      recordMemory?: boolean;
      runChecks?: boolean;
    };
    const filesStr = Array.isArray(body.files)
      ? body.files.filter((f): f is string => typeof f === 'string').join(',')
      : typeof body.files === 'string'
        ? body.files
        : '';
    try {
      const result = await bridge.callTool('sync_after_edit', {
        files: filesStr,
        summary: typeof body.summary === 'string' ? body.summary : 'Workbench manual sync',
        record_memory: body.recordMemory !== false,
        run_checks: body.runChecks !== false,
      });
      res.json({
        report: result.text,
        event: {
          id: `sync_${Date.now()}`,
          projectPath: bridge.getActiveRoot(),
          timestamp: new Date().toISOString(),
          trigger: 'manual',
          filesChanged: filesStr ? filesStr.split(',').map((s) => s.trim()).filter(Boolean) : [],
          added: 0,
          updated: 0,
          removed: 0,
          symbolsIndexed: 0,
          issuesFound: 0,
          cyclesFound: 0,
          affectedTests: 0,
          summary: typeof body.summary === 'string' ? body.summary : 'Workbench manual sync',
          memoryRecorded: body.recordMemory !== false,
          durationMs: result.durationMs,
        },
      });
    } catch (err) {
      sendRouteError(res, err, 'Go post-edit sync failed');
    }
  });

  app.get('/api/workspaces', (_req: Request, res: Response) => {
    res.json({
      activePath: bridge.getActiveRoot(),
      workspaces: bridge.listWorkspaces(),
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
      const active = await bridge.switchWorkspace(targetPath);
      res.json({ active, workspaces: bridge.listWorkspaces() });
    } catch (err) {
      if (err instanceof GoEngineUnavailableError) {
        sendRouteError(res, err, 'Go engine unavailable');
        return;
      }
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
      const active = await bridge.cloneAndActivateRepo(repoUrl);
      res.json({ active, workspaces: bridge.listWorkspaces() });
    } catch (err) {
      if (err instanceof GoEngineUnavailableError) {
        sendRouteError(res, err, 'Go engine unavailable');
        return;
      }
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

  const server = app.listen(PORT, HOST, () => {
    console.log(`RepoQuiver optional workbench listening on http://localhost:${PORT}`);
    void bridge.ensureReady().catch((err) => {
      console.warn('Authoritative Go engine not connected yet:', err instanceof Error ? err.message : err);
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
