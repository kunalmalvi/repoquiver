import express from 'express';
import type { Request, Response } from 'express';
import path from 'node:path';
import { RepoQuiverRuntime } from './server/mcpBridge.ts';

const PORT = Number(process.env.PORT || 3000);
const PROJECT_PATH = process.env.PROJECT_PATH || process.cwd();

const runtime = new RepoQuiverRuntime(PROJECT_PATH);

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
