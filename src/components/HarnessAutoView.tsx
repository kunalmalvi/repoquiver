import { useCallback, useEffect, useState } from 'react';
import { Check, Download, Eye, Play, RefreshCw, Terminal, Trash2, Wand2 } from 'lucide-react';
import {
  callLiveMcpRpc,
  fetchHarnessStatus,
  installAutoHarnessConfigs,
  installHarnessConfig,
  triggerHarnessSync,
  uninstallHarnessConfigs,
} from '../lib/mcpClient';
import type {
  HarnessId,
  HarnessStatusResponse,
  TransportMode,
} from '../lib/mcpClient';
import { formatNumber } from '../utils/mcpParsers';
import { CopyButton } from './CopyButton';

interface HarnessAutoViewProps {
  workspaceKey: string;
  toolCount: number;
}

export function HarnessAutoView({ workspaceKey, toolCount }: HarnessAutoViewProps) {
  const [transport, setTransport] = useState<TransportMode>('stdio-node');
  const [status, setStatus] = useState<HarnessStatusResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');

  const [selectedHarness, setSelectedHarness] = useState<HarnessId>('claude');
  const [installing, setInstalling] = useState(false);
  const [autoInstalling, setAutoInstalling] = useState<'auto' | 'all' | 'dry-run' | 'uninstall' | null>(null);
  const [installNotice, setInstallNotice] = useState('');
  const [uninstallConfirm, setUninstallConfirm] = useState(false);

  const [rpcLoading, setRpcLoading] = useState(false);
  const [rpcLabel, setRpcLabel] = useState('');
  const [rpcOutput, setRpcOutput] = useState('');
  const [rpcError, setRpcError] = useState('');

  const loadStatus = useCallback(async () => {
    setLoading(true);
    setError('');
    try {
      const data = await fetchHarnessStatus(transport);
      setStatus(data);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load AI harness status');
    } finally {
      setLoading(false);
    }
  }, [transport]);

  useEffect(() => {
    void loadStatus();
  }, [loadStatus, workspaceKey]);

  async function handleInstall() {
    setInstalling(true);
    setInstallNotice('');
    setError('');
    try {
      const res = await installHarnessConfig(selectedHarness, transport);
      setInstallNotice(`Configured ${res.bundle.name}: ${res.writtenFiles.join(', ')}`);
      await loadStatus();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to install harness configuration');
    } finally {
      setInstalling(false);
    }
  }

  async function handleAutoInstall(mode: 'auto' | 'all', dryRun = false) {
    setAutoInstalling(dryRun ? 'dry-run' : mode);
    setInstallNotice('');
    setUninstallConfirm(false);
    setError('');
    try {
      const res = await installAutoHarnessConfigs(mode, transport, dryRun);
      const prefix = res.dryRun ? '[Dry-run preview — no files modified] Would configure' : 'Configured';
      setInstallNotice(
        `${prefix} ${res.selectedHarnesses.join(', ')} (${res.writtenFiles.length} files): ${res.writtenFiles.join(', ')}`
      );
      if (!dryRun) {
        await loadStatus();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to auto-install harness configurations');
    } finally {
      setAutoInstalling(null);
    }
  }

  async function handleUninstall(dryRun = false) {
    setAutoInstalling('uninstall');
    setInstallNotice('');
    setError('');
    try {
      const res = await uninstallHarnessConfigs(transport, dryRun);
      const total = res.cleanedFiles.length + res.removedFiles.length;
      if (dryRun) {
        setInstallNotice(
          total === 0
            ? '[Dry-run uninstall] No RepoQuiver harness files found in this workspace.'
            : `[Dry-run uninstall — no files modified] Would clean ${res.cleanedFiles.length} file(s) and remove ${res.removedFiles.length} file(s): ${[...res.cleanedFiles, ...res.removedFiles].join(', ')}`
        );
      } else {
        setUninstallConfirm(false);
        setInstallNotice(
          total === 0
            ? 'No RepoQuiver harness files needed removal.'
            : `Removed RepoQuiver integration (cleaned ${res.cleanedFiles.length}, removed ${res.removedFiles.length}): ${[...res.cleanedFiles, ...res.removedFiles].join(', ')}`
        );
        await loadStatus();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to uninstall harness configurations');
    } finally {
      setAutoInstalling(null);
    }
  }

  async function handleRpcProbe(kind: 'initialize' | 'brief' | 'sync') {
    setRpcLoading(true);
    setRpcError('');
    try {
      if (kind === 'initialize') {
        setRpcLabel('POST /mcp -> initialize');
        const res = await callLiveMcpRpc('initialize', {
          protocolVersion: '2024-11-05',
          capabilities: {},
          clientInfo: { name: 'ai-harness-check', version: '1.3.0' },
        });
        setRpcOutput(JSON.stringify(res, null, 2));
      } else if (kind === 'brief') {
        setRpcLabel('POST /mcp -> resources/read (repoquiver://brief)');
        const res = (await callLiveMcpRpc('resources/read', {
          uri: 'repoquiver://brief',
        })) as { contents?: Array<{ text?: string }> };
        const text = res?.contents?.[0]?.text ?? JSON.stringify(res, null, 2);
        setRpcOutput(text);
      } else {
        setRpcLabel('POST /api/harness/sync -> sync_after_edit');
        const res = await triggerHarnessSync({
          trigger: 'mcp-harness',
          summary: 'Verified index, dependency graph, and security health via autonomous post-edit sync',
        });
        setRpcOutput(res.report);
        await loadStatus();
      }
    } catch (err) {
      setRpcError(err instanceof Error ? err.message : 'MCP verification failed');
    } finally {
      setRpcLoading(false);
    }
  }

  const bundles = status?.bundles ?? [];
  const activeBundle = bundles.find((b) => b.id === selectedHarness) ?? bundles[0] ?? null;
  const installedCount = bundles.filter((b) => b.installed).length;
  const detectedCount = bundles.filter((b) => b.detected).length;

  return (
    <div className="space-y-6">
      {/* Top 4-KPI Autonomous Lifecycle Strip */}
      <section
        aria-label="Autonomous MCP metrics"
        className="rounded-lg border border-slate-200 bg-white"
      >
        <div className="grid grid-cols-1 divide-y divide-slate-200 sm:grid-cols-2 sm:divide-y-0 lg:grid-cols-4 lg:divide-x">
          <div className="p-5">
            <p className="text-xs font-medium text-slate-500">Auto-Watch Directories</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {loading && !status ? '—' : formatNumber(status?.autoWatch.watchedDirs ?? 0)}
            </p>
            <p className="mt-1 text-xs text-slate-500">
              {status?.autoWatch.active
                ? 'Live filesystem auto-sync active'
                : 'On-demand incremental refresh'}
            </p>
          </div>

          <div className="p-5 sm:border-l sm:border-slate-200 lg:border-l-0">
            <p className="text-xs font-medium text-slate-500">MCP Capabilities</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {toolCount > 0 ? `${toolCount} tools` : '—'}
            </p>
            <p className="mt-1 text-xs text-slate-500">
              5 live resources · 3 autonomous prompts
            </p>
          </div>

          <div className="p-5 sm:border-t sm:border-slate-200 lg:border-t-0">
            <p className="text-xs font-medium text-slate-500">Post-Edit Syncs</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {loading && !status ? '—' : formatNumber(status?.syncEvents.length ?? 0)}
            </p>
            <p className="mt-1 text-xs text-slate-500">
              Watcher, MCP tool & hook updates
            </p>
          </div>

          <div className="p-5 sm:border-l sm:border-t sm:border-slate-200 lg:border-l-0 lg:border-t-0">
            <p className="text-xs font-medium text-slate-500">Workspace Harnesses</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {loading && !status ? '—' : `${installedCount} / ${bundles.length || 5}`}
            </p>
            <p className="mt-1 text-xs text-slate-500 tabular-nums">
              {detectedCount} detected on this machine
            </p>
          </div>
        </div>
      </section>

      {error && (
        <div role="alert" className="rounded-lg border border-red-200 bg-red-50 px-4 py-3 text-xs text-red-700">
          {error}
        </div>
      )}

      {/* Automatic AI Self-Installation & CLI Bootstrap */}
      <section
        aria-label="Automatic AI harness bootstrap"
        className="rounded-lg border border-slate-200 bg-white"
      >
        <div className="flex flex-wrap items-center justify-between gap-4 border-b border-slate-200 px-5 py-4">
          <div className="min-w-0 max-w-2xl">
            <h2 className="text-sm font-semibold text-slate-900">
              Automatic AI Harness Bootstrap
            </h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Auto-detect installed editors and install MCP configs, agent rules, and offline-capable post-edit hooks in one step—or hand the self-install prompt directly to your AI agent.
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            <div className="flex items-center gap-2 mr-1">
              <label htmlFor="harness-transport" className="text-xs text-slate-500">
                Transport
              </label>
              <select
                id="harness-transport"
                value={transport}
                onChange={(e) => {
                  setInstallNotice('');
                  setTransport(e.target.value as TransportMode);
                }}
                className="h-9 rounded-md border border-slate-200 bg-white px-2.5 text-xs text-slate-800 focus:border-blue-600 focus:outline-none"
              >
                <option value="stdio-node">Node Stdio (zero deps)</option>
                <option value="stdio-go">Go Binary Stdio</option>
                <option value="http">HTTP MCP (/mcp)</option>
              </select>
            </div>

            <button
              type="button"
              onClick={() => void handleAutoInstall('auto', true)}
              disabled={autoInstalling !== null || installing}
              className="inline-flex h-9 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-700 transition-colors hover:bg-slate-50 disabled:opacity-50 whitespace-nowrap"
            >
              <Eye className="h-3.5 w-3.5 text-slate-500" />
              <span>{autoInstalling === 'dry-run' ? 'Previewing...' : 'Dry-Run Preview'}</span>
            </button>

            <button
              type="button"
              onClick={() => void handleAutoInstall('auto', false)}
              disabled={autoInstalling !== null || installing}
              className="inline-flex h-9 items-center gap-1.5 rounded-md bg-blue-700 px-3.5 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap"
            >
              <Wand2 className="h-3.5 w-3.5" />
              <span>{autoInstalling === 'auto' ? 'Installing...' : 'Auto-Detect & Install'}</span>
            </button>

            <button
              type="button"
              onClick={() => void handleAutoInstall('all', false)}
              disabled={autoInstalling !== null || installing}
              className="inline-flex h-9 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-800 transition-colors hover:bg-slate-50 disabled:opacity-50 whitespace-nowrap"
            >
              <Download className="h-3.5 w-3.5 text-slate-500" />
              <span>{autoInstalling === 'all' ? 'Installing...' : 'Install All 5'}</span>
            </button>

            {installedCount > 0 && !uninstallConfirm && (
              <button
                type="button"
                onClick={() => setUninstallConfirm(true)}
                disabled={autoInstalling !== null || installing}
                className="inline-flex h-9 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-red-700 transition-colors hover:border-red-200 hover:bg-red-50 disabled:opacity-50 whitespace-nowrap"
              >
                <Trash2 className="h-3.5 w-3.5" />
                <span>Uninstall</span>
              </button>
            )}
          </div>
        </div>

        {uninstallConfirm && (
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-red-200 bg-red-50/70 px-5 py-3 text-xs">
            <span className="text-red-800">
              Remove only RepoQuiver MCP entries, hooks, and managed rule blocks from this workspace while preserving your other settings?
            </span>
            <div className="flex items-center gap-2 shrink-0">
              <button
                type="button"
                onClick={() => void handleUninstall(true)}
                disabled={autoInstalling !== null}
                className="h-7 rounded border border-red-200 bg-white px-2.5 text-xs font-medium text-red-800 hover:bg-red-50"
              >
                Preview removal
              </button>
              <button
                type="button"
                onClick={() => void handleUninstall(false)}
                disabled={autoInstalling !== null}
                className="h-7 rounded bg-red-700 px-2.5 text-xs font-medium text-white hover:bg-red-800"
              >
                {autoInstalling === 'uninstall' ? 'Removing...' : 'Confirm uninstall'}
              </button>
              <button
                type="button"
                onClick={() => setUninstallConfirm(false)}
                className="h-7 rounded border border-slate-200 bg-white px-2.5 text-xs font-medium text-slate-700 hover:bg-slate-50"
              >
                Cancel
              </button>
            </div>
          </div>
        )}

        {installNotice && (
          <div
            role="status"
            className="border-b border-emerald-200 bg-emerald-50 px-5 py-2.5 text-xs text-emerald-800 font-mono"
          >
            {installNotice}
          </div>
        )}

        <div className="grid grid-cols-1 divide-y divide-slate-200 lg:grid-cols-2 lg:divide-x lg:divide-y-0">
          {/* One-command CLI + Discovery URLs */}
          <div className="p-5 space-y-3.5 min-w-0">
            <div className="flex items-center justify-between gap-2">
              <div className="min-w-0">
                <p className="text-xs font-semibold text-slate-900">One-Command CLI Setup</p>
                <p className="text-xs text-slate-500">
                  Run in any repository or let your AI agent execute it directly.
                </p>
              </div>
              <CopyButton text={status?.initCommand ?? ''} label="Copy command" />
            </div>
            <pre className="overflow-x-auto rounded-md border border-slate-200 bg-slate-50 px-3.5 py-2.5 font-mono text-xs text-slate-800">
              {status?.initCommand ?? 'node server/cli.ts init --harness auto'}
            </pre>

            <div className="pt-2 space-y-2 border-t border-slate-100 text-xs">
              <div className="flex items-center justify-between gap-3">
                <div className="flex items-center gap-1.5 min-w-0">
                  <span className="shrink-0 font-medium text-slate-600">Agent Self-Install Spec</span>
                  <span className="shrink-0 text-slate-300" aria-hidden="true">·</span>
                  <a
                    href={status?.llmsTxtUrl ?? '/llms.txt'}
                    target="_blank"
                    rel="noreferrer"
                    title={status?.llmsTxtUrl ?? '/llms.txt'}
                    className="min-w-0 truncate font-mono text-blue-700 hover:underline"
                  >
                    {status?.llmsTxtUrl ?? '/llms.txt'}
                  </a>
                </div>
                <CopyButton text={status?.llmsTxtUrl ?? ''} label="Copy" />
              </div>
              <div className="flex items-center justify-between gap-3">
                <div className="flex items-center gap-1.5 min-w-0">
                  <span className="shrink-0 font-medium text-slate-600">MCP Discovery Manifest</span>
                  <span className="shrink-0 text-slate-300" aria-hidden="true">·</span>
                  <a
                    href={status?.discoveryUrl ?? '/.well-known/mcp.json'}
                    target="_blank"
                    rel="noreferrer"
                    title={status?.discoveryUrl ?? '/.well-known/mcp.json'}
                    className="min-w-0 truncate font-mono text-blue-700 hover:underline"
                  >
                    {status?.discoveryUrl ?? '/.well-known/mcp.json'}
                  </a>
                </div>
                <CopyButton text={status?.discoveryUrl ?? ''} label="Copy" />
              </div>
            </div>
          </div>

          {/* Copyable AI Agent Self-Install Prompt */}
          <div className="p-5 space-y-3 min-w-0">
            <div className="flex items-center justify-between gap-2">
              <div className="min-w-0">
                <p className="text-xs font-semibold text-slate-900">AI Agent Self-Install Prompt</p>
                <p className="text-xs text-slate-500">
                  Paste into Claude Code, Cursor, Windsurf, Copilot, or Codex so the agent installs and activates RepoQuiver itself.
                </p>
              </div>
              <CopyButton text={status?.aiInstallPrompt ?? ''} label="Copy prompt" />
            </div>
            <pre className="max-h-40 overflow-auto rounded-md border border-slate-200 bg-slate-50 px-3.5 py-2.5 font-mono text-[11px] leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
              {status?.aiInstallPrompt ?? 'Loading self-install prompt...'}
            </pre>
          </div>
        </div>
      </section>

      {/* Per-Harness Configuration Inspector */}
      <section
        aria-label="Per-harness configuration files"
        className="rounded-lg border border-slate-200 bg-white"
      >
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-200 bg-slate-50/60 px-5 py-3">
          <div
            role="tablist"
            aria-label="Supported AI harnesses"
            className="inline-flex flex-wrap rounded-lg border border-slate-200 bg-white p-1"
          >
            {bundles.map((b) => {
              const active = b.id === selectedHarness;
              return (
                <button
                  key={b.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={() => {
                    setSelectedHarness(b.id);
                    setInstallNotice('');
                  }}
                  className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-colors whitespace-nowrap ${
                    active
                      ? 'bg-slate-900 text-white'
                      : 'text-slate-600 hover:bg-slate-50 hover:text-slate-900'
                  }`}
                >
                  <span>{b.name}</span>
                  {b.installed && (
                    <Check
                      className={`h-3.5 w-3.5 ${active ? 'text-emerald-300' : 'text-emerald-600'}`}
                      aria-label="Installed"
                    />
                  )}
                </button>
              );
            })}
          </div>

          <button
            type="button"
            onClick={() => void handleInstall()}
            disabled={installing || autoInstalling !== null || !activeBundle}
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-slate-300 bg-white px-3 text-xs font-medium text-slate-800 transition-colors hover:bg-slate-50 disabled:opacity-50 whitespace-nowrap shrink-0"
          >
            <Download className="h-3.5 w-3.5 text-slate-500" />
            <span>
              {installing
                ? 'Installing...'
                : activeBundle?.installed
                  ? `Update ${activeBundle.name} files`
                  : `Install ${activeBundle?.name ?? 'harness'}`}
            </span>
          </button>
        </div>

        {activeBundle && (
          <div className="p-5 space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <p className="text-slate-600">{activeBundle.summary}</p>
              <div className="flex items-center gap-2 text-slate-500">
                <span>{activeBundle.detectionReason}</span>
                {activeBundle.installed && (
                  <>
                    <span aria-hidden="true">·</span>
                    <span className="font-medium text-emerald-700">Configured in workspace</span>
                  </>
                )}
              </div>
            </div>

            <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
              {activeBundle.files.map((file, idx) => {
                const spanFull =
                  activeBundle.files.length % 2 === 1 && idx === activeBundle.files.length - 1;
                return (
                  <div
                    key={file.relPath}
                    className={`flex flex-col rounded-lg border border-slate-200 bg-slate-50/40 min-w-0 ${
                      spanFull ? 'lg:col-span-2' : ''
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2 border-b border-slate-200 bg-white px-3.5 py-2.5 rounded-t-lg">
                      <div className="min-w-0">
                        <p className="font-mono text-xs font-semibold text-slate-900 truncate">
                          {file.relPath}
                        </p>
                        <p className="text-xs text-slate-500 truncate">{file.purpose}</p>
                      </div>
                      <CopyButton text={file.content} label="Copy" />
                    </div>
                    <pre
                      className={`max-h-56 flex-1 overflow-auto p-3.5 font-mono text-[11px] leading-relaxed text-slate-800 ${
                        file.format === 'markdown' ? 'whitespace-pre-wrap break-words' : ''
                      }`}
                    >
                      {file.content}
                    </pre>
                  </div>
                );
              })}
            </div>
          </div>
        )}
      </section>

      {/* Live Protocol Verifier + Auto-Sync Journal */}
      <div className="grid grid-cols-1 gap-6 lg:grid-cols-12">
        {/* Live MCP Endpoint & Handshake Tester */}
        <section
          aria-label="Live MCP endpoint verification"
          className="flex flex-col rounded-lg border border-slate-200 bg-white lg:col-span-6 min-w-0"
        >
          <div className="border-b border-slate-200 px-5 py-3.5">
            <h2 className="text-sm font-semibold text-slate-900">
              Live MCP Protocol Verification
            </h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Exercise the JSON-RPC 2.0 handshake, autonomous brief resource, and post-edit sync directly against the active runtime.
            </p>
          </div>

          <div className="p-5 space-y-4">
            <div className="space-y-2.5 rounded-md border border-slate-200 bg-slate-50 p-3.5">
              <div className="flex items-center justify-between gap-2">
                <div className="min-w-0">
                  <span className="text-xs font-medium text-slate-500">Streamable HTTP MCP</span>
                  <p className="font-mono text-xs text-slate-800 truncate">
                    {status?.mcpEndpoint ?? '/mcp'}
                  </p>
                </div>
                <CopyButton text={status?.mcpEndpoint ?? ''} label="Copy URL" />
              </div>
              <div className="border-t border-slate-200 pt-2.5 flex items-center justify-between gap-2">
                <div className="min-w-0">
                  <span className="text-xs font-medium text-slate-500">Local Stdio Server</span>
                  <p className="font-mono text-xs text-slate-700 truncate">
                    {status?.stdioCommand ?? 'node server/mcpStdio.ts'}
                  </p>
                </div>
                <CopyButton text={status?.stdioCommand ?? ''} label="Copy cmd" />
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => void handleRpcProbe('initialize')}
                disabled={rpcLoading}
                className="inline-flex h-8 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-800 hover:bg-slate-50 disabled:opacity-50 whitespace-nowrap"
              >
                <Terminal className="h-3.5 w-3.5 text-slate-500" />
                <span>Test initialize</span>
              </button>
              <button
                type="button"
                onClick={() => void handleRpcProbe('brief')}
                disabled={rpcLoading}
                className="inline-flex h-8 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-800 hover:bg-slate-50 disabled:opacity-50 whitespace-nowrap"
              >
                <Play className="h-3.5 w-3.5 text-slate-500" />
                <span>Read repoquiver://brief</span>
              </button>
              <button
                type="button"
                onClick={() => void handleRpcProbe('sync')}
                disabled={rpcLoading}
                className="inline-flex h-8 items-center gap-1.5 rounded-md bg-slate-900 px-3 text-xs font-medium text-white hover:bg-slate-800 disabled:opacity-50 whitespace-nowrap"
              >
                <RefreshCw className={`h-3.5 w-3.5 ${rpcLoading ? 'animate-spin' : ''}`} />
                <span>Run sync_after_edit</span>
              </button>
            </div>

            {rpcError && (
              <div role="alert" className="rounded-md border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-700">
                {rpcError}
              </div>
            )}

            {rpcOutput && (
              <div className="space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-mono text-xs font-medium text-slate-500">
                    {rpcLabel}
                  </span>
                  <CopyButton text={rpcOutput} label="Copy response" />
                </div>
                <pre className="max-h-72 overflow-auto rounded-md border border-slate-200 bg-slate-50 p-3.5 font-mono text-[11px] leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                  {rpcOutput}
                </pre>
              </div>
            )}
          </div>
        </section>

        {/* Autonomous Sync & Post-Edit History */}
        <section
          aria-label="Autonomous sync history"
          className="flex flex-col rounded-lg border border-slate-200 bg-white lg:col-span-6 min-w-0"
        >
          <div className="flex items-center justify-between gap-3 border-b border-slate-200 px-5 py-3.5">
            <div>
              <h2 className="text-sm font-semibold text-slate-900">
                Post-Edit & Auto-Watch Journal
              </h2>
              <p className="mt-0.5 text-xs text-slate-500">
                Automatic re-indexes, graph updates, and memory writes triggered by disk changes or AI harnesses.
              </p>
            </div>
            <button
              type="button"
              onClick={() => void loadStatus()}
              disabled={loading}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-slate-200 bg-white px-2.5 text-xs font-medium text-slate-700 hover:bg-slate-50 whitespace-nowrap shrink-0"
            >
              <RefreshCw className={`h-3 w-3 ${loading ? 'animate-spin' : ''}`} />
              <span>Refresh</span>
            </button>
          </div>

          <div className="max-h-[420px] flex-1 overflow-y-auto divide-y divide-slate-100">
            {!status || status.syncEvents.length === 0 ? (
              <div className="px-5 py-12 text-center text-xs text-slate-500">
                No automatic sync events recorded for this workspace yet. Edit any source file on disk or select <span className="font-mono text-slate-700">Run sync_after_edit</span> to verify the post-edit pipeline.
              </div>
            ) : (
              status.syncEvents.map((ev) => (
                <div key={ev.id} className="px-5 py-3.5 space-y-1">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="font-mono text-xs font-semibold text-slate-900">
                      {ev.trigger}
                    </span>
                    <span className="font-mono text-xs text-slate-400 tabular-nums">
                      {ev.timestamp.slice(0, 19).replace('T', ' ')} · {ev.durationMs}ms
                    </span>
                  </div>
                  <p className="text-xs text-slate-700">{ev.summary}</p>
                  <div className="flex flex-wrap items-center gap-3 text-xs text-slate-500 tabular-nums">
                    <span>
                      +{ev.added} / ~{ev.updated} / -{ev.removed} files
                    </span>
                    <span>{formatNumber(ev.symbolsIndexed)} symbols</span>
                    <span className={ev.issuesFound > 0 ? 'text-red-700 font-medium' : 'text-emerald-700'}>
                      {ev.issuesFound} alert{ev.issuesFound === 1 ? '' : 's'}
                    </span>
                    {ev.cyclesFound > 0 && (
                      <span className="text-red-700 font-medium">
                        {ev.cyclesFound} cycle{ev.cyclesFound === 1 ? '' : 's'}
                      </span>
                    )}
                    {ev.memoryRecorded && <span>memory updated</span>}
                  </div>
                </div>
              ))
            )}
          </div>
        </section>
      </div>
    </div>
  );
}
