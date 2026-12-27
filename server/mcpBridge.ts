import { execFile, spawn } from 'node:child_process';
import type { ChildProcessWithoutNullStreams } from 'node:child_process';
import { createHash } from 'node:crypto';
import dns from 'node:dns';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { promisify } from 'node:util';
import { parseAuditReport, parseFileContext } from './goOutput.ts';
import type { RepositoryAuditReport, SourceSymbol } from './goOutput.ts';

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
  /** The process the request was written to, so one child's exit never fails another's requests. */
  child: ChildProcessWithoutNullStreams;
}

export interface WorkspaceEntry {
  id: string;
  name: string;
  path: string;
  source: 'local' | 'cloned';
  repoUrl?: string;
  /** Set on a clone response when the existing clone could not be updated. */
  warning?: string;
}

export interface BridgeDependencies {
  lookup?: (hostname: string) => Promise<Array<{ address: string }>>;
  runGit?: (
    args: string[],
    options: { cwd?: string; timeout: number; signal?: AbortSignal }
  ) => Promise<{ stdout: string }>;
}

const defaultLookup: NonNullable<BridgeDependencies['lookup']> = (hostname) =>
  dns.promises.lookup(hostname, { all: true });

const defaultRunGit: NonNullable<BridgeDependencies['runGit']> = async (args, options) => {
  const { stdout } = await execFileAsync('git', args, {
    ...options,
    maxBuffer: 10 * 1024 * 1024,
    env: { ...process.env, GIT_TERMINAL_PROMPT: '0' },
  });
  return { stdout: String(stdout) };
};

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

const SAFE_ENV_TEMPLATES = new Set(['.env.example', '.env.sample', '.env.template']);
const SECRET_EXACT_NAMES = new Set([
  '.npmrc',
  '.netrc',
  '.pypirc',
  '.pgpass',
  '.dockercfg',
  '.htpasswd',
  'credentials.json',
  'secrets.json',
  'secrets.yaml',
  'secrets.yml',
  'secrets.toml',
  'id_rsa',
  'id_dsa',
  'id_ecdsa',
  'id_ed25519',
]);
const SECRET_EXTENSIONS = new Set(['.pem', '.key', '.p12', '.pfx', '.jks', '.keystore', '.kdbx']);
/** Repository metadata and the index itself: remotes can embed tokens, the index holds file contents. */
const PRIVATE_DIRECTORIES = new Set(['.git', '.repoquiver']);

/**
 * Covers everything Go internal/indexer/discover.go IsSecretFile rejects, so the
 * optional local file viewer never exposes credentials or private keys.
 */
export function isSecretFile(relPath: string): boolean {
  const normalized = relPath.trim().replace(/\\/g, '/').toLowerCase();
  const base = path.posix.basename(normalized);
  if (!base) return false;
  if (normalized.split('/').some((segment) => PRIVATE_DIRECTORIES.has(segment))) return true;
  if (SAFE_ENV_TEMPLATES.has(base)) return false;
  if (base === '.env' || base.startsWith('.env.')) return true;
  if (SECRET_EXACT_NAMES.has(base)) return true;
  if (base.startsWith('id_rsa.') || base.startsWith('id_ed25519.')) return true;
  if (base.startsWith('id_rsa') || base.startsWith('id_ed25519') || base.startsWith('id_ecdsa')) {
    return !base.endsWith('.pub');
  }
  if (base.startsWith('service-account') && base.endsWith('.json')) {
    return true;
  }
  return SECRET_EXTENSIONS.has(path.posix.extname(base));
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
  const host = hostname.toLowerCase().replace(/^\[|\]$/g, '').replace(/\.+$/, '');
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

const PRIVATE_ADDRESSES = new net.BlockList();
for (const [network, prefix] of [
  ['0.0.0.0', 8],
  ['10.0.0.0', 8],
  ['100.64.0.0', 10],
  ['127.0.0.0', 8],
  ['169.254.0.0', 16],
  ['172.16.0.0', 12],
  ['192.0.0.0', 24],
  ['192.168.0.0', 16],
  ['198.18.0.0', 15],
  ['224.0.0.0', 4],
  ['240.0.0.0', 4],
] as const) {
  PRIVATE_ADDRESSES.addSubnet(network, prefix, 'ipv4');
}
for (const [network, prefix] of [
  ['::', 128],
  ['::1', 128],
  ['64:ff9b:1::', 48],
  ['100::', 64],
  ['fc00::', 7],
  ['fe80::', 10],
  ['fec0::', 10],
  ['ff00::', 8],
] as const) {
  PRIVATE_ADDRESSES.addSubnet(network, prefix, 'ipv6');
}

/** True for loopback, private, link-local and reserved addresses, including IPv4-mapped forms. */
export function isPrivateAddress(address: string): boolean {
  const family = net.isIP(address);
  if (family === 0) return true;
  return PRIVATE_ADDRESSES.check(address, family === 4 ? 'ipv4' : 'ipv6');
}

/** A public-looking name can still point at an internal service, so check what it resolves to. */
export async function assertPublicHost(
  hostname: string,
  lookup: NonNullable<BridgeDependencies['lookup']> = defaultLookup
): Promise<void> {
  let addresses: Array<{ address: string }>;
  try {
    addresses = await lookup(hostname);
  } catch {
    throw new Error(`Could not resolve repository host: ${hostname}`);
  }
  if (addresses.length === 0 || addresses.some((entry) => isPrivateAddress(entry.address))) {
    throw new Error(`Public remote repository host is required: ${hostname} resolves to a private address.`);
  }
}

/** Identity of a remote: two URLs naming the same repository on the same host compare equal. */
function canonicalRepoUrl(raw: string): string {
  try {
    const url = new URL(raw.trim());
    const repoPath = url.pathname.replace(/\/+$/, '').replace(/\.git$/, '');
    const port = url.port ? `:${url.port}` : '';
    return `${url.protocol}//${url.hostname.replace(/\.+$/, '')}${port}${repoPath}`;
  } catch {
    return raw.trim();
  }
}

export function validateGitRepoUrl(raw: string): {
  valid: boolean;
  normalized: string;
  slug: string;
  host: string;
  dirName: string;
  error?: string;
} {
  const invalid = (error: string) => ({ valid: false, normalized: '', slug: '', host: '', dirName: '', error });
  const trimmed = raw.trim();
  if (!trimmed) {
    return invalid('Repository URL is required.');
  }
  if (/[\r\n\0]/.test(trimmed)) {
    return invalid('Repository URL contains invalid characters.');
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return invalid('Enter a valid https:// Git repository URL.');
  }
  if (parsed.protocol !== 'https:') {
    return invalid('Only https:// Git repository URLs are supported.');
  }
  if (parsed.username || parsed.password) {
    return invalid('Embedded credentials in repository URLs are not allowed.');
  }
  const host = parsed.hostname.replace(/\.+$/, '');
  if (isPrivateOrBlockedHost(host)) {
    return invalid('Public remote repository host is required.');
  }
  const cleanPath = parsed.pathname.replace(/\/+$/, '').replace(/\.git$/, '');
  const parts = cleanPath.split('/').filter(Boolean);
  if (parts.length < 2) {
    return invalid('URL must include owner and repository name.');
  }
  const slug = `${parts[parts.length - 2]}-${parts[parts.length - 1]}`
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '-')
    .slice(0, 64);
  const port = parsed.port ? `:${parsed.port}` : '';
  const normalized = `https://${host}${port}${parsed.pathname.replace(/\/+$/, '')}`;
  const urlHash = createHash('sha256').update(canonicalRepoUrl(normalized)).digest('hex').slice(0, 12);
  const dirName = `${host.replace(/[^a-z0-9.-]+/g, '-').slice(0, 64)}-${slug}-${urlHash}`;
  return { valid: true, normalized, slug, host, dirName };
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

  private serverInfo: { name: string; version: string } = { name: 'RepoQuiver', version: '1.8.1' };
  private negotiatedProtocolVersion = '2024-11-05';
  private cachedTools: ToolSchemaDefinition[] = [];
  private cachedResourceCount = 0;
  private cachedPromptCount = 0;

  /** Tail of the workspace-switch chain: switches run one at a time so a rollback cannot undo a later one. */
  private switchQueue: Promise<unknown> = Promise.resolve();
  private cloneQueue: Promise<unknown> = Promise.resolve();
  private lookup: NonNullable<BridgeDependencies['lookup']>;
  private runGit: NonNullable<BridgeDependencies['runGit']>;

  constructor(initialRoot: string, dependencies: BridgeDependencies = {}) {
    this.lookup = dependencies.lookup ?? defaultLookup;
    this.runGit = dependencies.runGit ?? defaultRunGit;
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
    // The child counts as connected once spawned, so wait for an in-flight handshake first.
    if (this.startPromise) {
      return this.startPromise;
    }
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

    const started: Promise<void> = this.startGoProcess(binaryPath, this.activeRoot).finally(() => {
      if (this.startPromise === started) this.startPromise = null;
    });
    this.startPromise = started;
    await started;
  }

  private async startGoProcess(binPath: string, rootDir: string): Promise<void> {
    this.stopGoProcess();
    let stderrTail = '';

    // Language servers can run project code, so never for a repository cloned by URL.
    const trust = rootDir.startsWith(WORKSPACES_ROOT + path.sep) ? ['--lsp=false'] : [];
    const child = spawn(binPath, ['--project', rootDir, '--watch', '--refresh-interval', '2s', ...trust], {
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
      const message = `Failed to launch Go binary (${binPath}): ${err.message}`;
      if (this.proc === child) this.forgetProcess(message);
      this.failPending(child, message);
    });

    child.on('exit', (code, signal) => {
      const exitDetail = signal ? `signal ${signal}` : `code ${code ?? 'unknown'}`;
      const message = `Authoritative Go MCP process exited (${exitDetail}).${stderrTail.trim() ? ` ${stderrTail.trim()}` : ''}`;
      if (this.proc === child) this.forgetProcess(message);
      this.failPending(child, message);
    });

    // Writing to a child that has gone away raises EPIPE, which crashes the server if unhandled.
    child.stdin.on('error', (err) => {
      this.failPending(child, `Could not write to the Go MCP process: ${err.message}`);
    });

    try {
      const initRes = (await this.sendRpc('initialize', {
        protocolVersion: '2024-11-05',
        capabilities: {},
        clientInfo: { name: 'repoquiver-workbench', version: '1.8.1' },
      })) as { protocolVersion?: string; serverInfo?: { name?: string; version?: string } };

      if (initRes?.protocolVersion) {
        this.negotiatedProtocolVersion = initRes.protocolVersion;
      }
      if (initRes?.serverInfo?.name) {
        this.serverInfo = {
          name: initRes.serverInfo.name,
          version: initRes.serverInfo.version || '1.8.1',
        };
      }
      if (this.proc !== child) throw new Error('Superseded by a workspace switch.');
      this.sendNotification('notifications/initialized', {});

      const [toolsRes, resourcesRes, promptsRes] = await Promise.all([
        this.sendRpc('tools/list', {}) as Promise<{ tools?: ToolSchemaDefinition[] }>,
        this.sendRpc('resources/list', {}).catch(() => ({ resources: [] })) as Promise<{ resources?: unknown[] }>,
        this.sendRpc('prompts/list', {}).catch(() => ({ prompts: [] })) as Promise<{ prompts?: unknown[] }>,
      ]);

      if (this.proc !== child) throw new Error('Superseded by a workspace switch.');
      this.cachedTools = Array.isArray(toolsRes?.tools) ? toolsRes.tools : [];
      this.cachedResourceCount = Array.isArray(resourcesRes?.resources) ? resourcesRes.resources.length : 0;
      this.cachedPromptCount = Array.isArray(promptsRes?.prompts) ? promptsRes.prompts.length : 0;
      this.lastError = '';
    } catch (err) {
      const superseded = this.proc !== null && this.proc !== child;
      if (this.proc === child) this.stopGoProcess();
      else child.kill('SIGTERM');
      const msg = err instanceof Error ? err.message : 'Failed to initialize authoritative Go MCP engine';
      if (!superseded) this.lastError = msg;
      throw this.createUnavailableError(msg);
    }
  }

  private forgetProcess(reason: string): void {
    this.lastError = reason;
    this.proc = null;
    this.procRoot = '';
  }

  private failPending(child: ChildProcessWithoutNullStreams, reason: string): void {
    for (const [id, entry] of this.pending) {
      if (entry.child !== child) continue;
      this.pending.delete(id);
      clearTimeout(entry.timer);
      entry.reject(this.createUnavailableError(reason));
    }
  }

  private sendNotification(method: string, params: Record<string, unknown>): void {
    if (!this.proc || this.proc.killed) return;
    this.proc.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method, params })}\n`);
  }

  private sendRpc(method: string, params: Record<string, unknown> = {}): Promise<unknown> {
    const child = this.proc;
    if (!child || child.killed) {
      return Promise.reject(this.createUnavailableError(this.lastError || 'Go MCP process is not running.'));
    }
    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: '2.0', id, method, params });
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`Go MCP request "${method}" timed out after ${REQUEST_TIMEOUT_MS}ms`));
      }, REQUEST_TIMEOUT_MS);
      this.pending.set(id, { resolve, reject, timer, child });
      child.stdin.write(`${payload}\n`, (err) => {
        if (err) {
          this.pending.delete(id);
          clearTimeout(timer);
          reject(err);
        }
      });
    });
  }

  private stopGoProcess(): void {
    const child = this.proc;
    this.proc = null;
    this.procRoot = '';
    if (!child) return;
    this.failPending(child, 'The Go MCP process was stopped (workspace switch or shutdown).');
    if (!child.killed) child.kill('SIGTERM');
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
    /** False when the Go index has no entry for the file, so the lists below are unknown, not empty. */
    indexed: boolean;
    contextNote?: string;
    symbols: SourceSymbol[];
    imports: string[];
    exports: string[];
    dependents: string[];
  }> {
    await this.ensureReady();
    const raw = readConfinedSourceFile(this.activeRoot, relPath);
    const ctxRes = await this.callTool('get_file_context', { file_path: raw.path, context_type: 'all' });
    const context = parseFileContext(ctxRes.isError ? '' : ctxRes.text);

    return {
      path: raw.path,
      language: context.language || path.extname(raw.path).replace(/^\./, '').toUpperCase() || 'Text',
      tokens: Math.max(1, Math.ceil(raw.sizeBytes / 4)),
      lineCount: raw.lineCount,
      content: raw.content,
      indexed: !ctxRes.isError,
      contextNote: ctxRes.isError ? ctxRes.text : undefined,
      symbols: context.symbols,
      imports: context.imports,
      exports: context.exports,
      dependents: context.dependents,
    };
  }

  async getAuditReport(): Promise<RepositoryAuditReport> {
    const res = await this.readResource('repoquiver://audit');
    return parseAuditReport(res.contents?.[0]?.text ?? '');
  }

  /** Resolves once no workspace switch is in progress, so status reflects the final root. */
  async whenIdle(): Promise<void> {
    await this.switchQueue;
  }

  switchWorkspace(targetPath: string): Promise<WorkspaceEntry> {
    return this.enqueueSwitch(() => this.performSwitch(targetPath));
  }

  private enqueueSwitch(task: () => Promise<WorkspaceEntry>): Promise<WorkspaceEntry> {
    const run = this.switchQueue.then(task);
    this.switchQueue = run.catch(() => undefined);
    return run;
  }

  private activateRoot(root: string): void {
    this.activeRoot = root;
    this.stopGoProcess();
    this.startPromise = null;
  }

  private async performSwitch(
    targetPath: string,
    signal?: AbortSignal,
    newEntry?: WorkspaceEntry
  ): Promise<WorkspaceEntry> {
    signal?.throwIfAborted();
    const resolved = path.resolve(targetPath);
    if (!fs.existsSync(resolved) || !fs.statSync(resolved).isDirectory()) {
      throw new Error(`Directory not found: ${targetPath}`);
    }
    // Compare real paths: a symlink inside an allowed directory must not lead out of it.
    const realTarget = fs.realpathSync(resolved);
    const isAllowed = [this.defaultRoot, WORKSPACES_ROOT]
      .filter((base) => fs.existsSync(base))
      .map((base) => fs.realpathSync(base))
      .some((base) => realTarget === base || realTarget.startsWith(base + path.sep));
    if (!isAllowed) {
      throw new Error('Workspace path must be within the current project or cloned repositories.');
    }

    const previousRoot = this.activeRoot;
    this.activateRoot(resolved);
    try {
      await this.ensureReady();
      signal?.throwIfAborted();
    } catch (err) {
      this.activateRoot(previousRoot);
      await this.ensureReady().catch(() => undefined);
      throw err;
    }

    const entry = newEntry ??
      this.workspaces.get(resolved) ?? {
        id: resolved,
        name: path.basename(resolved) || resolved,
        path: resolved,
        source: 'local' as const,
      };
    this.workspaces.set(resolved, entry);
    return entry;
  }

  async cloneAndActivateRepo(repoUrl: string, signal?: AbortSignal): Promise<WorkspaceEntry> {
    const check = validateGitRepoUrl(repoUrl);
    if (!check.valid) {
      throw new Error(check.error || 'Invalid repository URL');
    }
    await assertPublicHost(check.host, this.lookup);

    const targetDir = path.join(WORKSPACES_ROOT, check.dirName);
    // Git operations run one at a time so two requests never write the same directory.
    const fetched = this.cloneQueue.then(() => this.fetchClone(check.normalized, targetDir, signal));
    this.cloneQueue = fetched.catch(() => undefined);
    const warning = await fetched;

    const nameTaken = this.listWorkspaces().some((w) => w.name === check.slug && w.path !== targetDir);
    const entry: WorkspaceEntry = {
      id: targetDir,
      name: nameTaken ? `${check.slug} (${check.host})` : check.slug,
      path: targetDir,
      source: 'cloned',
      repoUrl: check.normalized,
    };
    const active = await this.enqueueSwitch(() => this.performSwitch(targetDir, signal, entry));
    return warning ? { ...active, warning } : active;
  }

  /** Clones or updates `targetDir`. Returns a warning when an existing clone could not be updated. */
  private async fetchClone(url: string, targetDir: string, signal?: AbortSignal): Promise<string | undefined> {
    signal?.throwIfAborted();
    fs.mkdirSync(WORKSPACES_ROOT, { recursive: true });

    if (fs.existsSync(path.join(targetDir, '.git'))) {
      const { stdout } = await this.runGit(['config', '--get', 'remote.origin.url'], {
        cwd: targetDir,
        timeout: 10_000,
        signal,
      });
      const origin = stdout.trim();
      if (canonicalRepoUrl(origin) !== canonicalRepoUrl(url)) {
        throw new Error(
          `The existing clone at ${targetDir} has a different origin than ${url}. Remove that directory and retry.`
        );
      }
      try {
        await this.runGit(['pull', '--ff-only'], { cwd: targetDir, timeout: 45_000, signal });
      } catch (err) {
        signal?.throwIfAborted();
        const detail = err instanceof Error ? err.message.trim() : String(err);
        return `Could not update the existing clone, so the previously cloned copy is shown. ${detail}`;
      }
      return undefined;
    }

    fs.rmSync(targetDir, { recursive: true, force: true });
    try {
      await this.runGit(['clone', '--depth', '50', '--', url, targetDir], { timeout: 60_000, signal });
    } catch (err) {
      fs.rmSync(targetDir, { recursive: true, force: true });
      throw err;
    }
    return undefined;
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
