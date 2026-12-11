import { execFile, spawn } from 'node:child_process';
import type { ChildProcessWithoutNullStreams } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);
const REQUEST_TIMEOUT_MS = 30_000;
const MAX_VIEW_FILE_BYTES = 512 * 1024;
const WORKSPACES_ROOT = path.join(os.tmpdir(), 'repoquiver-workspaces');

export interface ToolPropertySchema {
  type?: string;
  description?: string;
  enum?: string[];
  default?: unknown;
  items?: { type?: string };
}

export interface ToolSchemaDefinition {
  name: string;
  description?: string;
  inputSchema?: {
    type?: string;
    properties?: Record<string, ToolPropertySchema>;
    required?: string[];
  };
}

export interface JsonRpcRequest {
  jsonrpc?: string;
  id?: string | number | null;
  method?: string;
  params?: Record<string, unknown>;
}

export interface JsonRpcResponse {
  jsonrpc: '2.0';
  id: string | number | null;
  result?: unknown;
  error?: { code: number; message: string; data?: unknown };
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

export interface EngineDiagnostics {
  binaryPath: string | null;
  checkedPaths: string[];
  envVar: string;
  installCommands: {
    goInstall: string;
    localBuild: string;
    installerUnix: string;
    installerWindows: string;
  };
}

export class GoEngineUnavailableError extends Error {
  readonly code = 'GO_ENGINE_UNAVAILABLE';
  readonly diagnostics: EngineDiagnostics;

  constructor(message: string, diagnostics: EngineDiagnostics) {
    super(message);
    this.name = 'GoEngineUnavailableError';
    this.diagnostics = diagnostics;
  }
}

const SAFE_ENV_TEMPLATE_SUFFIXES = ['.example', '.sample', '.template', '.dist'];
const SECRET_EXACT_NAMES = new Set([
  '.env',
  '.npmrc',
  '.netrc',
  '.pypirc',
  '.pgpass',
  '.htpasswd',
  'credentials.json',
  'secrets.json',
  'secrets.yaml',
  'secrets.yml',
  'id_rsa',
  'id_dsa',
  'id_ecdsa',
  'id_ed25519',
]);
const SECRET_EXTENSIONS = new Set(['.pem', '.key', '.p12', '.pfx', '.jks', '.keystore', '.kdbx']);

/**
 * Matches Go internal/indexer/discover.go IsSecretFile policy so the optional
 * local file viewer never exposes credentials or private keys.
 */
export function isSecretFile(relPath: string): boolean {
  const normalized = relPath.replace(/\\/g, '/').toLowerCase();
  const base = path.posix.basename(normalized);
  if (!base) return false;
  if (SECRET_EXACT_NAMES.has(base)) return true;
  if (base.startsWith('.env.')) {
    return !SAFE_ENV_TEMPLATE_SUFFIXES.some((s) => base.endsWith(s));
  }
  if (base.startsWith('id_rsa') || base.startsWith('id_ed25519') || base.startsWith('id_ecdsa')) {
    return !base.endsWith('.pub');
  }
  if (base.startsWith('service-account') && base.endsWith('.json')) {
    return true;
  }
  const ext = path.posix.extname(base);
  if (SECRET_EXTENSIONS.has(ext)) return true;
  return false;
}

/**
 * Safely reads a source file strictly confined to rootDir (canonical + symlink realpath check)
 * and guarded by the secret-file denylist. Performs zero code parsing or indexing.
 */
export function readConfinedSourceFile(
  rootDir: string,
  relPath: string
): { path: string; content: string; lineCount: number; sizeBytes: number } {
  const trimmed = relPath.trim();
  if (!trimmed || trimmed.includes('\0')) {
    throw new Error('Invalid file path');
  }
  const canonicalRoot = fs.realpathSync(path.resolve(rootDir));
  const candidate = path.resolve(canonicalRoot, trimmed);
  const rel = path.relative(canonicalRoot, candidate);
  if (!rel || rel === '..' || rel.startsWith(`..${path.sep}`) || path.isAbsolute(rel)) {
    throw new Error(`Path must stay inside the active repository: ${relPath}`);
  }
  const posixRel = rel.split(path.sep).join('/');
  if (isSecretFile(posixRel)) {
    throw new Error(`Refusing to read sensitive/secret file: ${posixRel}`);
  }
  if (!fs.existsSync(candidate)) {
    throw new Error(`File not found: ${posixRel}`);
  }
  const realCandidate = fs.realpathSync(candidate);
  const realRel = path.relative(canonicalRoot, realCandidate);
  if (!realRel || realRel === '..' || realRel.startsWith(`..${path.sep}`) || path.isAbsolute(realRel)) {
    throw new Error(`Path resolves outside the active repository: ${relPath}`);
  }
  const realPosixRel = realRel.split(path.sep).join('/');
  if (isSecretFile(realPosixRel)) {
    throw new Error(`Refusing to read sensitive/secret file: ${realPosixRel}`);
  }
  const stat = fs.statSync(realCandidate);
  if (!stat.isFile()) {
    throw new Error(`Not a regular file: ${posixRel}`);
  }
  if (stat.size > MAX_VIEW_FILE_BYTES) {
    throw new Error(`File exceeds ${MAX_VIEW_FILE_BYTES} byte preview limit: ${posixRel}`);
  }
  const content = fs.readFileSync(realCandidate, 'utf8');
  return {
    path: realPosixRel,
    content,
    lineCount: content.split(/\r?\n/).length,
    sizeBytes: stat.size,
  };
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
  if (host.includes(':')) {
    return true;
  }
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

export function findAvailableGoBinary(env: NodeJS.ProcessEnv = process.env): {
  binaryPath: string | null;
  checkedPaths: string[];
} {
  const checkedPaths: string[] = [];
  const binName = process.platform === 'win32' ? 'repoquiver.exe' : 'repoquiver';

  const explicitBin = env.REPOQUIVER_BIN?.trim();
  if (explicitBin) {
    checkedPaths.push(explicitBin);
    try {
      if (fs.existsSync(explicitBin) && fs.statSync(explicitBin).isFile()) {
        return { binaryPath: explicitBin, checkedPaths };
      }
    } catch {
      // continue searching
    }
  }

  const candidates = [
    path.join(process.cwd(), 'bin', binName),
    path.join(process.cwd(), binName),
    path.join(os.homedir(), 'go', 'bin', binName),
  ];
  if (env.GOPATH?.trim()) {
    candidates.push(path.join(env.GOPATH.trim(), 'bin', binName));
  }

  for (const candidate of candidates) {
    if (!checkedPaths.includes(candidate)) checkedPaths.push(candidate);
    try {
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
        return { binaryPath: candidate, checkedPaths };
      }
    } catch {
      // ignore
    }
  }

  const pathDirs = (env.PATH || '').split(path.delimiter).filter(Boolean);
  for (const dir of pathDirs) {
    const candidate = path.join(dir, binName);
    try {
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
        checkedPaths.push(candidate);
        return { binaryPath: candidate, checkedPaths };
      }
    } catch {
      // ignore
    }
  }
  checkedPaths.push(`$PATH/${binName}`);

  return { binaryPath: null, checkedPaths };
}

function buildDiagnostics(binaryPath: string | null, checkedPaths: string[]): EngineDiagnostics {
  return {
    binaryPath,
    checkedPaths,
    envVar: 'REPOQUIVER_BIN',
    installCommands: {
      goInstall: 'go install github.com/kunalmalvi/repoquiver/cmd/repoquiver@latest',
      localBuild: 'go build -o ./bin/repoquiver ./cmd/repoquiver',
      installerUnix: './install.sh --project . --harness auto',
      installerWindows: '.\\install.ps1 -Project "." -Harness auto',
    },
  };
}

/**
 * Thin, strictly Go-authoritative MCP client for the optional React workbench.
 * Never falls back to an independent TypeScript intelligence engine.
 */
export class GoMcpBridge {
  private defaultRoot: string;
  private activeRoot: string;
  private workspaces = new Map<string, WorkspaceEntry>();

  private proc: ChildProcessWithoutNullStreams | null = null;
  private procRoot = '';
  private activeBinaryPath: string | null = null;
  private lastCheckedPaths: string[] = [];
  private lastError = '';
  private startPromise: Promise<void> | null = null;
  private nextId = 1;
  private pending = new Map<number, PendingRequest>();

  private serverInfo: { name: string; version: string } = { name: 'RepoQuiver', version: '1.4.0' };
  private negotiatedProtocolVersion = '2024-11-05';
  private cachedTools: ToolSchemaDefinition[] = [];
  private cachedResourceCount = 0;
  private cachedPromptCount = 0;

  constructor(initialRoot: string) {
    this.defaultRoot = path.resolve(initialRoot);
    this.activeRoot = this.defaultRoot;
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

  getBinaryPath(): string | null {
    return this.activeBinaryPath;
  }

  listWorkspaces(): WorkspaceEntry[] {
    return Array.from(this.workspaces.values());
  }

  isConnected(): boolean {
    return Boolean(this.proc && !this.proc.killed && this.proc.exitCode === null && this.procRoot === this.activeRoot);
  }

  private createUnavailableError(reason: string): GoEngineUnavailableError {
    const diag = buildDiagnostics(this.activeBinaryPath, this.lastCheckedPaths);
    return new GoEngineUnavailableError(reason, diag);
  }

  async ensureReady(): Promise<void> {
    if (this.isConnected()) {
      return;
    }
    const { binaryPath, checkedPaths } = findAvailableGoBinary();
    this.lastCheckedPaths = checkedPaths;
    this.activeBinaryPath = binaryPath;

    if (!binaryPath) {
      this.lastError =
        'Authoritative Go binary "repoquiver" was not found. Build or install the Go binary (or set REPOQUIVER_BIN) so the workbench can connect without inconsistent fallback data.';
      throw this.createUnavailableError(this.lastError);
    }

    if (!this.startPromise) {
      this.startPromise = this.startGoProcess(binaryPath, this.activeRoot).finally(() => {
        this.startPromise = null;
      });
    }
    await this.startPromise;
  }

  private async startGoProcess(binPath: string, rootDir: string): Promise<void> {
    this.stopGoProcess();
    let stderrTail = '';

    const child = spawn(binPath, ['--project', rootDir, '--watch', '--refresh-interval', '2s'], {
      cwd: rootDir,
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    this.proc = child;
    this.procRoot = rootDir;
    this.activeBinaryPath = binPath;

    child.stderr.on('data', (chunk: Buffer) => {
      stderrTail = `${stderrTail}${chunk.toString('utf8')}`.slice(-2000);
    });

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
          entry.reject(new Error(msg.error.message || `MCP RPC error (${msg.error.code})`));
        } else {
          entry.resolve(msg.result);
        }
      }
    });

    child.on('error', (err) => {
      this.lastError = `Failed to launch Go binary (${binPath}): ${err.message}`;
      for (const [, entry] of this.pending) {
        clearTimeout(entry.timer);
        entry.reject(this.createUnavailableError(this.lastError));
      }
      this.pending.clear();
      if (this.proc === child) {
        this.proc = null;
        this.procRoot = '';
      }
    });

    child.on('exit', (code, signal) => {
      const exitDetail = signal ? `signal ${signal}` : `code ${code ?? 'unknown'}`;
      this.lastError = `Authoritative Go MCP process exited (${exitDetail}).${stderrTail.trim() ? ` ${stderrTail.trim()}` : ''}`;
      for (const [, entry] of this.pending) {
        clearTimeout(entry.timer);
        entry.reject(this.createUnavailableError(this.lastError));
      }
      this.pending.clear();
      if (this.proc === child) {
        this.proc = null;
        this.procRoot = '';
      }
    });

    try {
      const initRes = (await this.sendRpc('initialize', {
        protocolVersion: '2024-11-05',
        capabilities: {},
        clientInfo: { name: 'repoquiver-workbench', version: '1.4.0' },
      })) as { protocolVersion?: string; serverInfo?: { name?: string; version?: string } };

      if (initRes?.protocolVersion) {
        this.negotiatedProtocolVersion = initRes.protocolVersion;
      }
      if (initRes?.serverInfo?.name) {
        this.serverInfo = {
          name: initRes.serverInfo.name,
          version: initRes.serverInfo.version || '1.4.0',
        };
      }
      this.sendNotification('notifications/initialized', {});

      const [toolsRes, resourcesRes, promptsRes] = await Promise.all([
        this.sendRpc('tools/list', {}) as Promise<{ tools?: ToolSchemaDefinition[] }>,
        this.sendRpc('resources/list', {}).catch(() => ({ resources: [] })) as Promise<{ resources?: unknown[] }>,
        this.sendRpc('prompts/list', {}).catch(() => ({ prompts: [] })) as Promise<{ prompts?: unknown[] }>,
      ]);

      this.cachedTools = Array.isArray(toolsRes?.tools) ? toolsRes.tools : [];
      this.cachedResourceCount = Array.isArray(resourcesRes?.resources) ? resourcesRes.resources.length : 0;
      this.cachedPromptCount = Array.isArray(promptsRes?.prompts) ? promptsRes.prompts.length : 0;
      this.lastError = '';
    } catch (err) {
      this.stopGoProcess();
      const msg = err instanceof Error ? err.message : 'Failed to initialize authoritative Go MCP engine';
      this.lastError = msg;
      throw this.createUnavailableError(msg);
    }
  }

  private sendNotification(method: string, params: Record<string, unknown>): void {
    if (!this.proc || this.proc.killed) return;
    this.proc.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method, params })}\n`);
  }

  private sendRpc(method: string, params: Record<string, unknown> = {}): Promise<unknown> {
    if (!this.proc || this.proc.killed) {
      return Promise.reject(this.createUnavailableError(this.lastError || 'Go MCP process is not running.'));
    }
    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: '2.0', id, method, params });
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`Go MCP request "${method}" timed out after ${REQUEST_TIMEOUT_MS}ms`));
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
    const res = (await this.sendRpc('tools/list', {})) as { tools?: ToolSchemaDefinition[] };
    if (Array.isArray(res?.tools)) {
      this.cachedTools = res.tools;
    }
    return this.cachedTools;
  }

  async callTool(
    name: string,
    args: Record<string, unknown> = {}
  ): Promise<{ text: string; isError: boolean; durationMs: number }> {
    await this.ensureReady();
    const started = Date.now();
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
    return {
      text,
      isError: Boolean(res?.isError),
      durationMs: Date.now() - started,
    };
  }

  async readResource(uri: string): Promise<{ contents: Array<{ uri: string; mimeType?: string; text?: string }> }> {
    await this.ensureReady();
    return (await this.sendRpc('resources/read', { uri })) as {
      contents: Array<{ uri: string; mimeType?: string; text?: string }>;
    };
  }

  async forwardJsonRpc(req: JsonRpcRequest): Promise<JsonRpcResponse | null> {
    if (!req || typeof req !== 'object' || req.jsonrpc !== '2.0' || typeof req.method !== 'string' || !req.method.trim()) {
      return {
        jsonrpc: '2.0',
        id: req?.id ?? null,
        error: { code: -32600, message: 'Invalid JSON-RPC 2.0 Request' },
      };
    }

    const isNotification = req.id === undefined || req.method.startsWith('notifications/');
    await this.ensureReady();

    if (isNotification) {
      this.sendNotification(req.method, req.params ?? {});
      return null;
    }

    if (req.method === 'initialize') {
      return {
        jsonrpc: '2.0',
        id: req.id ?? null,
        result: {
          protocolVersion: this.negotiatedProtocolVersion,
          capabilities: {
            tools: { listChanged: true },
            resources: { subscribe: false, listChanged: true },
            prompts: { listChanged: true },
          },
          serverInfo: this.serverInfo,
        },
      };
    }

    if (req.method === 'ping') {
      return { jsonrpc: '2.0', id: req.id ?? null, result: {} };
    }

    try {
      const result = await this.sendRpc(req.method, req.params ?? {});
      return { jsonrpc: '2.0', id: req.id ?? null, result };
    } catch (err) {
      if (err instanceof GoEngineUnavailableError) {
        return {
          jsonrpc: '2.0',
          id: req.id ?? null,
          error: { code: -32001, message: err.message, data: err.diagnostics },
        };
      }
      return {
        jsonrpc: '2.0',
        id: req.id ?? null,
        error: { code: -32603, message: err instanceof Error ? err.message : 'Go MCP request failed' },
      };
    }
  }

  async runGoCli(args: string[]): Promise<{ stdout: string; stderr: string }> {
    await this.ensureReady();
    if (!this.activeBinaryPath) {
      throw this.createUnavailableError('Authoritative Go binary is unavailable.');
    }
    const { stdout, stderr } = await execFileAsync(this.activeBinaryPath, args, {
      cwd: this.activeRoot,
      timeout: REQUEST_TIMEOUT_MS,
      maxBuffer: 8 * 1024 * 1024,
    });
    return { stdout: String(stdout), stderr: String(stderr) };
  }

  async readSourceFileWithContext(relPath: string): Promise<{
    path: string;
    language: string;
    tokens: number;
    lineCount: number;
    content: string;
    symbols: Array<{
      name: string;
      qualifiedName: string;
      kind: string;
      exported: boolean;
      line: number;
      endLine: number;
      signature: string;
      doc: string;
    }>;
    imports: string[];
    dependents: string[];
  }> {
    await this.ensureReady();
    const raw = readConfinedSourceFile(this.activeRoot, relPath);
    const ctxRes = await this.callTool('get_file_context', { file_path: raw.path, context_type: 'all' });

    const imports: string[] = [];
    const dependents: string[] = [];
    let language = path.extname(raw.path).replace(/^\./, '').toUpperCase() || 'Text';
    let section = '';

    if (!ctxRes.isError && ctxRes.text) {
      for (const line of ctxRes.text.split(/\r?\n/)) {
        const trimmed = line.trim();
        const langMatch = trimmed.match(/^Language:\s*([^|]+)/i);
        if (langMatch) language = langMatch[1].trim();
        if (/^Local dependencies|^Dependencies:/i.test(trimmed)) {
          section = 'imports';
          continue;
        }
        if (/^Used by|^Dependents:/i.test(trimmed)) {
          section = 'dependents';
          continue;
        }
        if (/^(Symbols|Exports|Recent commits|Imports):/i.test(trimmed)) {
          section = '';
          continue;
        }
        const bullet = trimmed.match(/^[-*]\s+([^\s(]+)/);
        if (bullet) {
          if (section === 'imports') imports.push(bullet[1]);
          if (section === 'dependents') dependents.push(bullet[1]);
        }
      }
    }

    return {
      path: raw.path,
      language,
      tokens: Math.max(1, Math.ceil(raw.sizeBytes / 4)),
      lineCount: raw.lineCount,
      content: raw.content,
      symbols: [],
      imports,
      dependents,
    };
  }

  async getAuditReport(): Promise<Record<string, unknown>> {
    const res = await this.readResource('repoquiver://audit');
    const text = res.contents?.[0]?.text ?? '';
    try {
      const parsed = JSON.parse(text) as Record<string, unknown>;
      return parsed;
    } catch {
      return {
        scannedFiles: 0,
        durationMs: 0,
        findings: [],
        countsBySeverity: { error: 0, warning: 0, info: 0 },
        complexityHotspots: [],
        circularDependencies: [],
        orphanFiles: [],
        directories: [],
        rawText: text,
      };
    }
  }

  async switchWorkspace(targetPath: string): Promise<WorkspaceEntry> {
    const resolved = path.resolve(targetPath);
    if (!fs.existsSync(resolved) || !fs.statSync(resolved).isDirectory()) {
      throw new Error(`Directory not found: ${targetPath}`);
    }
    const allowedBases = [this.defaultRoot, WORKSPACES_ROOT];
    const isAllowed = allowedBases.some((base) => resolved === base || resolved.startsWith(base + path.sep));
    if (!isAllowed) {
      throw new Error('Workspace path must be within the current project or cloned repositories.');
    }

    this.activeRoot = resolved;
    this.stopGoProcess();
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
    await this.ensureReady();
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
        env: { ...process.env, GIT_TERMINAL_PROMPT: '0' },
      }).catch(() => {
        // Keep existing clone if offline or detached
      });
    } else {
      if (fs.existsSync(targetDir)) {
        fs.rmSync(targetDir, { recursive: true, force: true });
      }
      await execFileAsync('git', ['clone', '--depth', '50', '--', check.normalized, targetDir], {
        timeout: 60_000,
        maxBuffer: 10 * 1024 * 1024,
        env: { ...process.env, GIT_TERMINAL_PROMPT: '0' },
      });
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
    const connected = this.isConnected();
    const diagnostics = buildDiagnostics(this.activeBinaryPath, this.lastCheckedPaths);
    return {
      ok: connected,
      ready: connected,
      projectPath: this.activeRoot,
      engineMode: connected ? ('go-mcp' as const) : ('unavailable' as const),
      engineModeLabel: connected
        ? 'Go Authoritative Core (stdio)'
        : 'Authoritative Go Engine Unavailable',
      protocolVersion: this.negotiatedProtocolVersion,
      toolCount: connected ? this.cachedTools.length : 0,
      resourceCount: connected ? this.cachedResourceCount : 0,
      promptCount: connected ? this.cachedPromptCount : 0,
      serverInfo: this.serverInfo,
      workspaces: this.listWorkspaces(),
      error: connected ? undefined : this.lastError || 'Authoritative Go binary "repoquiver" is not connected.',
      diagnostics,
    };
  }

  shutdown(): void {
    this.stopGoProcess();
  }
}
