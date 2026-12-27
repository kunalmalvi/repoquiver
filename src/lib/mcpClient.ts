export interface ToolPropertySchema {
  type?: string;
  description?: string;
  enum?: string[];
  default?: unknown;
  items?: { type?: string };
}

export interface McpToolDefinition {
  name: string;
  description?: string;
  inputSchema?: {
    type?: string;
    properties?: Record<string, ToolPropertySchema>;
    required?: string[];
  };
}

export interface WorkspaceInfo {
  id: string;
  name: string;
  path: string;
  source: 'local' | 'cloned';
  repoUrl?: string;
  warning?: string;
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

export interface HealthResponse {
  ok: boolean;
  ready: boolean;
  projectPath: string;
  engineMode?: 'go-mcp' | 'unavailable';
  engineModeLabel?: string;
  protocolVersion?: string;
  toolCount: number;
  resourceCount?: number;
  promptCount?: number;
  workspaces?: WorkspaceInfo[];
  serverInfo?: {
    name?: string;
    version?: string;
  };
  error?: string;
  diagnostics?: EngineDiagnostics;
}

export interface ToolCallResponse {
  name: string;
  text: string;
  isError: boolean;
  durationMs: number;
}

export interface SourceSymbol {
  name: string;
  qualifiedName: string;
  kind: string;
  exported: boolean;
  line: number;
  endLine: number;
  signature: string;
  doc: string;
}

export interface SourceFileResponse {
  path: string;
  language: string;
  tokens: number;
  lineCount: number;
  content: string;
  indexed: boolean;
  contextNote?: string;
  symbols: SourceSymbol[];
  imports: string[];
  exports: string[];
  dependents: string[];
}

export async function fetchHealth(): Promise<HealthResponse> {
  const res = await fetch('/api/health');
  const data = (await res.json().catch(() => ({}))) as Partial<HealthResponse>;
  if (!res.ok && res.status !== 503) {
    throw new Error(data.error || `Health check failed (${res.status})`);
  }
  return {
    ok: Boolean(data.ok),
    ready: Boolean(data.ready),
    projectPath: data.projectPath ?? '',
    engineMode: data.engineMode ?? (res.ok ? 'go-mcp' : 'unavailable'),
    engineModeLabel: data.engineModeLabel,
    protocolVersion: data.protocolVersion,
    toolCount: typeof data.toolCount === 'number' ? data.toolCount : 0,
    resourceCount: data.resourceCount,
    promptCount: data.promptCount,
    workspaces: data.workspaces,
    serverInfo: data.serverInfo,
    error: data.error,
    diagnostics: data.diagnostics,
  };
}

export async function fetchTools(): Promise<McpToolDefinition[]> {
  const res = await fetch('/api/tools');
  const data = (await res.json().catch(() => ({}))) as { tools?: McpToolDefinition[]; error?: string };
  if (!res.ok) {
    throw new Error(data.error || `Failed to load tools (${res.status})`);
  }
  return data.tools ?? [];
}

export async function callMcpTool(
  name: string,
  args: Record<string, unknown> = {}
): Promise<ToolCallResponse> {
  const res = await fetch(`/api/tools/${encodeURIComponent(name)}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ arguments: args }),
  });
  const data = (await res.json().catch(() => ({}))) as Partial<ToolCallResponse> & {
    error?: string;
  };
  if (!res.ok) {
    throw new Error(data.error || `Tool ${name} failed (${res.status})`);
  }
  return {
    name: data.name ?? name,
    text: data.text ?? '',
    isError: Boolean(data.isError),
    durationMs: typeof data.durationMs === 'number' ? data.durationMs : 0,
  };
}

export async function fetchSourceFile(filePath: string): Promise<SourceFileResponse> {
  const res = await fetch(`/api/file?path=${encodeURIComponent(filePath)}`);
  const data = (await res.json().catch(() => ({}))) as SourceFileResponse & { error?: string };
  if (!res.ok) {
    throw new Error(data.error || `Could not read ${filePath}`);
  }
  return data;
}

export async function cloneWorkspaceRepo(
  url: string,
  signal?: AbortSignal
): Promise<{ active: WorkspaceInfo; workspaces: WorkspaceInfo[] }> {
  const res = await fetch('/api/workspaces/clone', {
    method: 'POST',
    signal,
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ url }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    active?: WorkspaceInfo;
    workspaces?: WorkspaceInfo[];
    error?: string;
  };
  if (!res.ok || !data.active) {
    throw new Error(data.error || 'Failed to clone repository');
  }
  return { active: data.active, workspaces: data.workspaces ?? [] };
}

export async function switchWorkspaceDir(targetPath: string): Promise<{ active: WorkspaceInfo; workspaces: WorkspaceInfo[] }> {
  const res = await fetch('/api/workspaces/switch', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ path: targetPath }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    active?: WorkspaceInfo;
    workspaces?: WorkspaceInfo[];
    error?: string;
  };
  if (!res.ok || !data.active) {
    throw new Error(data.error || 'Failed to switch workspace');
  }
  return { active: data.active, workspaces: data.workspaces ?? [] };
}

export interface RepositoryAuditReport {
  workspace: string;
  indexedFiles: number;
  estimatedTokens: number;
  tokenEstimator: string;
  storagePersistent: boolean;
  storagePersistIssue: string;
  importCycles: string[][];
  heuristicAudit: {
    filesScanned: number;
    securityCount: number;
    qualityCount: number;
    styleCount: number;
    note: string;
  };
  largestFiles: Array<{ path: string; tokens: number }>;
}

export async function fetchRepositoryAudit(): Promise<RepositoryAuditReport> {
  const res = await fetch('/api/audit');
  const data = (await res.json().catch(() => ({}))) as RepositoryAuditReport & { error?: string };
  if (!res.ok) {
    throw new Error(data.error || `Audit failed (${res.status})`);
  }
  return data;
}

export type HarnessId = 'claude' | 'cursor' | 'windsurf' | 'vscode' | 'universal';
export type TransportMode = 'stdio-go' | 'http';

export interface HarnessFileSpec {
  relPath: string;
  exists: boolean;
  /** Edited by hand, so an install leaves it alone. */
  skipped: boolean;
}

export interface HarnessBundle {
  id: HarnessId;
  name: string;
  summary: string;
  detected: boolean;
  detectionReason: string;
  installed: boolean;
  files: HarnessFileSpec[];
  planError?: string;
}

export interface SyncEventRecord {
  timestamp: string;
  summary: string;
  touchedFiles: string[];
  findingsCount: number;
  cycleCount: number;
  affectedTests: number;
  durationMs: number;
}

export interface HarnessStatusResponse {
  projectPath: string;
  mcpEndpoint: string;
  discoveryUrl: string;
  llmsTxtUrl: string;
  stdioCommand: string;
  initCommand: string;
  aiInstallPrompt: string;
  syncEvents: SyncEventRecord[];
  syncError?: string;
  bundles: HarnessBundle[];
}

export async function fetchHarnessStatus(transport: TransportMode = 'stdio-go'): Promise<HarnessStatusResponse> {
  const res = await fetch(`/api/harness?transport=${encodeURIComponent(transport)}`);
  const data = (await res.json().catch(() => ({}))) as HarnessStatusResponse & { error?: string };
  if (!res.ok) {
    throw new Error(data.error || `Failed to load harness status (${res.status})`);
  }
  return data;
}

export async function installHarnessConfig(
  harnessId: HarnessId,
  transport: TransportMode,
  dryRun = false
): Promise<{
  writtenFiles: string[];
  skippedFiles: string[];
  bundle: { id: HarnessId; name: string };
  dryRun: boolean;
}> {
  const res = await fetch('/api/harness/install', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ harnessId, transport, dryRun }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    writtenFiles?: string[];
    skippedFiles?: string[];
    bundle?: { id: HarnessId; name: string };
    dryRun?: boolean;
    error?: string;
  };
  if (!res.ok || !data.bundle) {
    throw new Error(data.error || 'Failed to install harness configuration');
  }
  return {
    writtenFiles: data.writtenFiles ?? [],
    skippedFiles: data.skippedFiles ?? [],
    bundle: data.bundle,
    dryRun: Boolean(data.dryRun),
  };
}

export async function installAutoHarnessConfigs(
  mode: 'auto' | 'all',
  transport: TransportMode,
  dryRun = false
): Promise<{
  mode: 'auto' | 'all';
  dryRun: boolean;
  selectedHarnesses: HarnessId[];
  writtenFiles: string[];
  skippedFiles: string[];
}> {
  const res = await fetch('/api/harness/install-auto', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ mode, transport, dryRun }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    mode?: 'auto' | 'all';
    dryRun?: boolean;
    selectedHarnesses?: HarnessId[];
    writtenFiles?: string[];
    skippedFiles?: string[];
    error?: string;
  };
  if (!res.ok) {
    throw new Error(data.error || 'Failed to auto-install harness configurations');
  }
  return {
    mode: data.mode ?? mode,
    dryRun: Boolean(data.dryRun),
    selectedHarnesses: data.selectedHarnesses ?? [],
    writtenFiles: data.writtenFiles ?? [],
    skippedFiles: data.skippedFiles ?? [],
  };
}

export async function uninstallHarnessConfigs(
  transport: TransportMode,
  dryRun = false
): Promise<{
  projectRoot: string;
  dryRun: boolean;
  cleanedFiles: string[];
  removedFiles: string[];
}> {
  const res = await fetch('/api/harness/uninstall', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ transport, dryRun }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    projectRoot?: string;
    dryRun?: boolean;
    cleanedFiles?: string[];
    removedFiles?: string[];
    error?: string;
  };
  if (!res.ok) {
    throw new Error(data.error || 'Failed to uninstall harness configurations');
  }
  return {
    projectRoot: data.projectRoot ?? '',
    dryRun: Boolean(data.dryRun),
    cleanedFiles: data.cleanedFiles ?? [],
    removedFiles: data.removedFiles ?? [],
  };
}

export async function triggerHarnessSync(
  summary: string
): Promise<{ report: string; isError: boolean; durationMs: number }> {
  const res = await fetch('/api/harness/sync', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ summary }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    report?: string;
    isError?: boolean;
    durationMs?: number;
    error?: string;
  };
  if (!res.ok || typeof data.report !== 'string') {
    throw new Error(data.error || 'Post-edit sync failed');
  }
  return { report: data.report, isError: Boolean(data.isError), durationMs: data.durationMs ?? 0 };
}

export async function callLiveMcpRpc(
  method: string,
  params: Record<string, unknown> = {}
): Promise<unknown> {
  const res = await fetch('/mcp', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      jsonrpc: '2.0',
      id: Date.now(),
      method,
      params,
    }),
  });
  const data = (await res.json().catch(() => ({}))) as {
    result?: unknown;
    error?: { message?: string };
  };
  if (!res.ok || data.error) {
    throw new Error(data.error?.message || `MCP RPC ${method} failed (${res.status})`);
  }
  return data.result;
}

