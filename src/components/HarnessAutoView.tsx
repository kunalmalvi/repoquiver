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
  resourceCount: number;
  promptCount: number;
}

function leftAlone(files: string[]): string {
  return files.length > 0 ? `. Left unchanged because they were edited by hand: ${files.join(', ')}` : '';
}

export function HarnessAutoView({
  workspaceKey,
  toolCount,
  resourceCount,
  promptCount,
}: HarnessAutoViewProps) {
  const [transport, setTransport] = useState<TransportMode>('stdio-go');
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
      setInstallNotice(
        `Configured ${res.bundle.name}: ${res.writtenFiles.join(', ') || 'no files'}${leftAlone(res.skippedFiles)}`
      );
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
        `${prefix} ${res.selectedHarnesses.join(', ')} (${res.writtenFiles.length} files): ${res.writtenFiles.join(', ')}${leftAlone(res.skippedFiles)}`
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

  async function handleRpcProbe(kind: 'tools' | 'brief' | 'sync') {
    setRpcLoading(true);
    setRpcError('');
    try {
      if (kind === 'tools') {
        // `initialize` and `ping` are answered by the HTTP proxy; `tools/list` reaches the Go binary.
        setRpcLabel('POST /mcp -> tools/list');
        const res = await callLiveMcpRpc('tools/list');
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
        const res = await triggerHarnessSync('Manual post-edit sync from the workbench');
        if (res.isError) {
          setRpcOutput('');
          setRpcError(res.report);
        } else {
          setRpcOutput(res.report);
        }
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
        <div className="grid grid-cols-1 divide-y divide-slate-200 sm:grid-cols-3 sm:divide-x sm:divide-y-0">
          <div className="p-5">
            <p className="text-xs font-medium text-slate-500">MCP Capabilities</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {toolCount > 0 ? `${toolCount} tools` : '—'}
            </p>
            <p className="mt-1 text-xs text-slate-500 tabular-nums">
              {toolCount > 0 ? `${resourceCount} resources · ${promptCount} prompts` : 'Not connected'}
            </p>
          </div>

          <div className="p-5">
            <p className="text-xs font-medium text-slate-500">Post-Edit Syncs</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {!status || status.syncError ? '—' : formatNumber(status.syncEvents.length)}
            </p>
            <p className="mt-1 text-xs text-slate-500">
              Recent runs recorded by this engine
            </p>
          </div>

          <div className="p-5">
            <p className="text-xs font-medium text-slate-500">Workspace Harnesses</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {status ? `${installedCount} / ${bundles.length}` : '—'}
            </p>
            <p className="mt-1 text-xs text-slate-500 tabular-nums">
              {status ? `${detectedCount} detected on this machine` : 'Not available'}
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
                <option value="stdio-go">Go Binary Stdio (Authoritative)</option>
                <option value="http">Go-Backed HTTP Proxy (/mcp)</option>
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
              <span>{autoInstalling === 'all' ? 'Installing...' : 'Install All'}</span>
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
              {status?.initCommand ?? (loading ? 'Loading...' : 'Unavailable')}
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
              {status?.aiInstallPrompt ?? (loading ? 'Loading...' : 'Unavailable')}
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

            <div>
              <p className="text-xs font-medium text-slate-500">Files covered by this install</p>
              {activeBundle.planError && (
                <p role="alert" className="mt-1.5 text-xs text-red-700 break-words">
                  {activeBundle.planError}
                </p>
              )}
              <ul className="mt-1.5 divide-y divide-slate-100 rounded-lg border border-slate-200">
                {activeBundle.files.map((file) => (
                  <li key={file.relPath} className="flex items-center justify-between gap-3 px-3.5 py-2">
                    <span className="min-w-0 truncate font-mono text-xs text-slate-900" title={file.relPath}>
                      {file.relPath}
                    </span>
                    <span
                      className={`shrink-0 text-[11px] ${file.exists ? 'text-emerald-700' : 'text-slate-500'}`}
                    >
                      {file.skipped ? 'Edited by hand, left unchanged' : file.exists ? 'File exists' : 'Not present'}
                    </span>
                  </li>
                ))}
              </ul>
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
              List tools, read the brief resource, and run a post-edit sync against the active Go engine.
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
                    {status?.stdioCommand ?? (loading ? 'Loading...' : 'Unavailable')}
                  </p>
                </div>
                <CopyButton text={status?.stdioCommand ?? ''} label="Copy cmd" />
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => void handleRpcProbe('tools')}
                disabled={rpcLoading}
                className="inline-flex h-8 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-800 hover:bg-slate-50 disabled:opacity-50 whitespace-nowrap"
              >
                <Terminal className="h-3.5 w-3.5 text-slate-500" />
                <span>Test tools/list</span>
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
                Post-Edit Sync Journal
              </h2>
              <p className="mt-0.5 text-xs text-slate-500">
                sync_after_edit runs held in the engine's memory; the list clears when the engine restarts.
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
            {status?.syncError ? (
              <div role="alert" className="px-5 py-8 text-center text-xs text-red-700">
                {status.syncError}
              </div>
            ) : !status || status.syncEvents.length === 0 ? (
              <div className="px-5 py-12 text-center text-xs text-slate-500">
                No sync events recorded yet. Select{' '}
                <span className="font-mono text-slate-700">Run sync_after_edit</span> to verify the post-edit
                pipeline.
              </div>
            ) : (
              status.syncEvents.map((ev, idx) => (
                <div key={`${ev.timestamp}-${idx}`} className="px-5 py-3.5 space-y-1">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-xs text-slate-700">{ev.summary}</span>
                    <span className="font-mono text-xs text-slate-400 tabular-nums">
                      {ev.timestamp.slice(0, 19).replace('T', ' ')} · {ev.durationMs}ms
                    </span>
                  </div>
                  {ev.touchedFiles.length > 0 && (
                    <p className="font-mono text-[11px] text-slate-500 break-all">{ev.touchedFiles.join(', ')}</p>
                  )}
                  <div className="flex flex-wrap items-center gap-3 text-xs text-slate-500 tabular-nums">
                    <span className={ev.findingsCount > 0 ? 'text-red-700 font-medium' : 'text-emerald-700'}>
                      {ev.findingsCount} alert{ev.findingsCount === 1 ? '' : 's'}
                    </span>
                    {ev.cycleCount > 0 && (
                      <span className="text-red-700 font-medium">
                        {ev.cycleCount} cycle{ev.cycleCount === 1 ? '' : 's'}
                      </span>
                    )}
                    <span>
                      {ev.affectedTests} affected test{ev.affectedTests === 1 ? '' : 's'}
                    </span>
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
