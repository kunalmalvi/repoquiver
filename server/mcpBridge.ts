import { execFile, spawn } from 'node:child_process';
import type { ChildProcessWithoutNullStreams } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { promisify } from 'node:util';
import { NativeRepoQuiverEngine } from './engine.ts';
import { MCP_TOOL_SCHEMAS } from './toolSchemas.ts';
import type { ToolSchemaDefinition } from './toolSchemas.ts';

const execFileAsync = promisify(execFile);
const REQUEST_TIMEOUT_MS = 30_000;
const WORKSPACES_ROOT = path.join(os.tmpdir(), 'repoquiver-workspaces');

interface JsonRpcResponse {
  jsonrpc: string;
  id?: number | string | null;
  result?: unknown;
  error?: { code: number; message: string };
}

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
  timer: NodeJS.Timeout;
}

export interface WorkspaceEntry {
  id: string;
  name: string;
  path: string;
  source: 'local' | 'cloned';
  repoUrl?: string;
}

function isPrivateOrBlockedHost(hostname: string): boolean {
  const host = hostname.toLowerCase().replace(/^\[|\]$/g, '');
  if (!host) return true;
  if (
    host === 'localhost' ||
    host === '0.0.0.0' ||
    host === '::' ||
    host === '::1' ||
    host.endsWith('.localhost') ||
    host.endsWith('.local') ||
    host.endsWith('.internal') ||
    host.endsWith('.arpa')
  ) {
    return true;
  }

  // IPv6 private/link-local/mapped ranges
  if (host.includes(':')) {
    if (
      host.startsWith('fc') ||
      host.startsWith('fd') ||
      host.startsWith('fe8') ||
      host.startsWith('fe9') ||
      host.startsWith('fea') ||
      host.startsWith('feb') ||
      host.startsWith('::ffff:')
    ) {
      return true;
    }
    return true; // Reject raw IPv6 literals for public git repository cloning
  }

  // IPv4 literal check (decimal or dotted-quad)
  if (/^\d+$/.test(host)) return true;
  const ipv4Match = host.match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/);
  if (ipv4Match) {
    const octets = ipv4Match.slice(1).map((n) => Number(n));
    if (octets.some((n) => n > 255)) return true;
    const [a, b] = octets;
    if (
      a === 0 ||
      a === 10 ||
      a === 127 ||
      (a === 169 && b === 254) ||
      (a === 172 && b >= 16 && b <= 31) ||
      (a === 192 && b === 168) ||
      (a === 100 && b >= 64 && b <= 127) ||
      a >= 224
    ) {
      return true;
    }
  }

  // Require a valid public domain name with a TLD
  if (!host.includes('.')) return true;
  return false;
}

export function validateGitRepoUrl(raw: string): { valid: boolean; normalized: string; slug: string; error?: string } {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { valid: false, normalized: '', slug: '', error: 'Repository URL is required.' };
  }
  if (/[\r\n\0]/.test(trimmed)) {
    return { valid: false, normalized: '', slug: '', error: 'Repository URL contains invalid characters.' };
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { valid: false, normalized: '', slug: '', error: 'Enter a valid https:// Git repository URL.' };
  }
  if (parsed.protocol !== 'https:') {
    return { valid: false, normalized: '', slug: '', error: 'Only https:// Git repository URLs are supported.' };
  }
  if (parsed.username || parsed.password) {
    return { valid: false, normalized: '', slug: '', error: 'Embedded credentials in repository URLs are not allowed.' };
  }
  if (isPrivateOrBlockedHost(parsed.hostname)) {
    return { valid: false, normalized: '', slug: '', error: 'Public remote repository host is required.' };
  }
  const cleanPath = parsed.pathname.replace(/\/+$/, '').replace(/\.git$/, '');
  const parts = cleanPath.split('/').filter(Boolean);
  if (parts.length < 2) {
    return { valid: false, normalized: '', slug: '', error: 'URL must include owner and repository name.' };
  }
  const slug = `${parts[parts.length - 2]}-${parts[parts.length - 1]}`
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '-')
    .slice(0, 64);
  return { valid: true, normalized: trimmed, slug };
}

function findAvailableGoBinary(): string | null {
  const explicitBin = process.env.REPOQUIVER_BIN;
  if (explicitBin && fs.existsSync(explicitBin)) return explicitBin;

  const localCandidates = [
    path.join(process.cwd(), 'bin', process.platform === 'win32' ? 'repoquiver.exe' : 'repoquiver'),
    path.join(process.cwd(), process.platform === 'win32' ? 'repoquiver.exe' : 'repoquiver'),
    path.join(os.tmpdir(), 'repoquiver-bin'),
  ];
  for (const candidate of localCandidates) {
    try {
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
        return candidate;
      }
    } catch {
      // ignore
    }
  }

  const binName = process.platform === 'win32' ? 'repoquiver.exe' : 'repoquiver';
  const pathDirs = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
  for (const dir of pathDirs) {
    const candidate = path.join(dir, binName);
    try {
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
        return candidate;
      }
    } catch {
      // ignore
    }
  }
  return null;
}

export class RepoQuiverRuntime {
  private defaultRoot: string;
  private activeRoot: string;
  private nativeEngine: NativeRepoQuiverEngine;
  private workspaces = new Map<string, WorkspaceEntry>();

  // Optional Go stdio MCP bridge when precompiled Go binary exists
  private proc: ChildProcessWithoutNullStreams | null = null;
  private procRoot = '';
  private startPromise: Promise<boolean> | null = null;
  private nextId = 1;
  private pending = new Map<number, PendingRequest>();
  private serverInfo: { name: string; version: string } = { name: 'RepoQuiver', version: '1.4.0' };
  private cachedTools: ToolSchemaDefinition[] = MCP_TOOL_SCHEMAS;
  private engineMode: 'go-mcp' | 'native-engine' = 'native-engine';

  constructor(initialRoot: string) {
    this.defaultRoot = path.resolve(initialRoot);
    this.activeRoot = this.defaultRoot;
    this.nativeEngine = new NativeRepoQuiverEngine(this.activeRoot);
    this.workspaces.set(this.defaultRoot, {
      id: this.defaultRoot,
      name: path.basename(this.defaultRoot) || 'workspace',
      path: this.defaultRoot,
      source: 'local',
    });
  }

  getActiveRoot(): string {
    return this.activeRoot;
  }

  listWorkspaces(): WorkspaceEntry[] {
    return Array.from(this.workspaces.values());
  }

  async ensureReady(): Promise<void> {
    this.nativeEngine.ensureIndexed();
    if (!this.nativeEngine.getAutoWatchStatus().active) {
      this.nativeEngine.startAutoWatch();
    }
    const goBin = findAvailableGoBinary();
    if (!goBin) {
      this.engineMode = 'native-engine';
      return;
    }
    if (this.proc && !this.proc.killed && this.proc.exitCode === null && this.procRoot === this.activeRoot) {
      this.engineMode = 'go-mcp';
      return;
    }
    if (!this.startPromise) {
      this.startPromise = this.tryStartGoBinary(goBin, this.activeRoot).finally(() => {
        this.startPromise = null;
      });
    }
    const started = await this.startPromise;
    this.engineMode = started ? 'go-mcp' : 'native-engine';
  }

  private async tryStartGoBinary(binPath: string, rootDir: string): Promise<boolean> {
    this.stopGoProcess();
    try {
      const child = spawn(binPath, ['--project', rootDir, '--watch', '--refresh-interval', '2s'], {
        cwd: rootDir,
        stdio: ['pipe', 'pipe', 'pipe'],
      });
      this.proc = child;
      this.procRoot = rootDir;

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
          if (msg.error) entry.reject(new Error(msg.error.message || 'MCP RPC error'));
          else entry.resolve(msg.result);
        }
      });

      child.on('exit', () => {
        for (const [, entry] of this.pending) {
          clearTimeout(entry.timer);
          entry.reject(new Error('Go MCP subprocess exited'));
        }
        this.pending.clear();
        if (this.proc === child) {
          this.proc = null;
          this.engineMode = 'native-engine';
        }
      });

      const initRes = (await this.sendRpc('initialize', {
        protocolVersion: '2024-11-05',
        capabilities: {},
        clientInfo: { name: 'repoquiver-workbench', version: '1.4.0' },
      })) as { serverInfo?: { name?: string; version?: string } };

      if (initRes?.serverInfo?.name) {
        this.serverInfo = {
          name: initRes.serverInfo.name,
          version: initRes.serverInfo.version || '1.4.0',
        };
      }
      this.sendNotification('notifications/initialized', {});
      const listRes = (await this.sendRpc('tools/list', {})) as { tools?: ToolSchemaDefinition[] };
      if (Array.isArray(listRes?.tools) && listRes.tools.length > 0) {
        this.cachedTools = listRes.tools;
      }
      return true;
    } catch {
      this.stopGoProcess();
      return false;
    }
  }

  private sendNotification(method: string, params: Record<string, unknown>): void {
    if (!this.proc || this.proc.killed) return;
    this.proc.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method, params })}\n`);
  }

  private sendRpc(method: string, params: Record<string, unknown>): Promise<unknown> {
    if (!this.proc || this.proc.killed) {
      return Promise.reject(new Error('Go MCP process not running'));
    }
    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: '2.0', id, method, params });
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`MCP request ${method} timed out`));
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

  private stopGoProcess(): void {
    if (this.proc && !this.proc.killed) {
      this.proc.kill('SIGTERM');
    }
    this.proc = null;
    this.procRoot = '';
  }

  async listTools(): Promise<ToolSchemaDefinition[]> {
    await this.ensureReady();
    return this.cachedTools;
  }

  async callTool(
    name: string,
    args: Record<string, unknown>
  ): Promise<{ text: string; isError: boolean; durationMs: number }> {
    await this.ensureReady();
    const started = Date.now();
    if (this.engineMode === 'go-mcp' && this.proc && !this.proc.killed) {
      try {
        const res = (await this.sendRpc('tools/call', { name, arguments: args })) as {
          content?: Array<{ type?: string; text?: string }>;
          isError?: boolean;
        };
        const text = Array.isArray(res?.content)
          ? res.content
              .filter((c) => c && typeof c.text === 'string')
              .map((c) => c.text as string)
              .join('\n')
          : '';
        return { text, isError: Boolean(res?.isError), durationMs: Date.now() - started };
      } catch {
        // Seamlessly fall back to native real engine if Go subprocess unexpectedly closed
        this.engineMode = 'native-engine';
      }
    }

    const res = await this.nativeEngine.callTool(name, args);
    return {
      text: res.text,
      isError: res.isError,
      durationMs: Date.now() - started,
    };
  }

  async readGoResource(uri: string): Promise<{ contents: Array<{ uri: string; mimeType?: string; text?: string }> } | null> {
    await this.ensureReady();
    if (this.engineMode !== 'go-mcp' || !this.proc || this.proc.killed) {
      return null;
    }
    try {
      return (await this.sendRpc('resources/read', { uri })) as {
        contents: Array<{ uri: string; mimeType?: string; text?: string }>;
      };
    } catch {
      return null;
    }
  }

  async getGoPrompt(
    name: string,
    args: Record<string, string>
  ): Promise<{ description?: string; messages: Array<{ role: string; content: { type: string; text: string } }> } | null> {
    await this.ensureReady();
    if (this.engineMode !== 'go-mcp' || !this.proc || this.proc.killed) {
      return null;
    }
    try {
      return (await this.sendRpc('prompts/get', { name, arguments: args })) as {
        description?: string;
        messages: Array<{ role: string; content: { type: string; text: string } }>;
      };
    } catch {
      return null;
    }
  }

  readSourceFile(relPath: string) {
    return this.nativeEngine.readSourceFile(relPath);
  }

  runRepositoryAudit() {
    return this.nativeEngine.runRepositoryAudit();
  }

  getAutoWatchStatus() {
    return this.nativeEngine.getAutoWatchStatus();
  }

  getSyncEvents(limit = 25) {
    return this.nativeEngine.getSyncEvents(limit);
  }

  async syncAfterEdit(opts: {
    files?: string[];
    summary?: string;
    recordMemory?: boolean;
    runChecks?: boolean;
    trigger?: 'auto-watch' | 'mcp-harness' | 'post-edit-hook' | 'manual';
  } = {}) {
    await this.ensureReady();
    return this.nativeEngine.syncAfterEdit(opts);
  }

  async getHarnessBrief(maxTokens = 2500) {
    await this.ensureReady();
    return this.nativeEngine.getHarnessBrief(maxTokens);
  }

  async switchWorkspace(targetPath: string): Promise<WorkspaceEntry> {
    const resolved = path.resolve(targetPath);
    if (!fs.existsSync(resolved) || !fs.statSync(resolved).isDirectory()) {
      throw new Error(`Directory not found: ${targetPath}`);
    }
    const allowedBases = [this.defaultRoot, WORKSPACES_ROOT];
    const isAllowed = allowedBases.some(
      (base) => resolved === base || resolved.startsWith(base + path.sep)
    );
    if (!isAllowed) {
      throw new Error('Workspace path must be within the current project or cloned repositories.');
    }

    this.nativeEngine.stopAutoWatch();
    this.activeRoot = resolved;
    this.nativeEngine = new NativeRepoQuiverEngine(resolved);
    this.nativeEngine.ensureIndexed(true);
    this.nativeEngine.startAutoWatch();
    this.stopGoProcess();
    await this.ensureReady();

    let entry = this.workspaces.get(resolved);
    if (!entry) {
      entry = {
        id: resolved,
        name: path.basename(resolved) || resolved,
        path: resolved,
        source: 'local',
      };
      this.workspaces.set(resolved, entry);
    }
    return entry;
  }

  async cloneAndActivateRepo(repoUrl: string): Promise<WorkspaceEntry> {
    const check = validateGitRepoUrl(repoUrl);
    if (!check.valid) {
      throw new Error(check.error || 'Invalid repository URL');
    }

    fs.mkdirSync(WORKSPACES_ROOT, { recursive: true });
    const targetDir = path.join(WORKSPACES_ROOT, check.slug);

    if (fs.existsSync(path.join(targetDir, '.git'))) {
      await execFileAsync('git', ['pull', '--ff-only'], {
        cwd: targetDir,
        timeout: 45_000,
      }).catch(() => {
        // Keep existing clone if offline or detached
      });
    } else {
      if (fs.existsSync(targetDir)) {
        fs.rmSync(targetDir, { recursive: true, force: true });
      }
      await execFileAsync(
        'git',
        ['clone', '--depth', '50', '--', check.normalized, targetDir],
        {
          timeout: 60_000,
          maxBuffer: 10 * 1024 * 1024,
          env: { ...process.env, GIT_TERMINAL_PROMPT: '0' },
        }
      );
    }

    const entry: WorkspaceEntry = {
      id: targetDir,
      name: check.slug,
      path: targetDir,
      source: 'cloned',
      repoUrl: check.normalized,
    };
    this.workspaces.set(targetDir, entry);
    return this.switchWorkspace(targetDir);
  }

  getStatus() {
    return {
      ok: true,
      ready: true,
      projectPath: this.activeRoot,
      engineMode: this.engineMode,
      engineModeLabel:
        this.engineMode === 'go-mcp'
          ? 'Go Authoritative Core (stdio)'
          : 'Local TypeScript Fallback (Go binary not on PATH)',
      toolCount: this.cachedTools.length,
      resourceCount: 5,
      promptCount: 3,
      serverInfo: this.serverInfo,
      autoWatch: this.nativeEngine.getAutoWatchStatus(),
      workspaces: this.listWorkspaces(),
    };
  }

  shutdown(): void {
    this.nativeEngine.stopAutoWatch();
    this.stopGoProcess();
  }
}
