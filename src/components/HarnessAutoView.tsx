import { useCallback, useEffect, useState } from 'react';
import { Check, Download, Play, RefreshCw, Terminal } from 'lucide-react';
import {
  callLiveMcpRpc,
  fetchHarnessStatus,
  installHarnessConfig,
  triggerHarnessSync,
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
  const [installNotice, setInstallNotice] = useState('');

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
      setInstallNotice(`Installed into workspace: ${res.writtenFiles.join(', ')}`);
      await loadStatus();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to install harness configuration');
    } finally {
      setInstalling(false);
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
          clientInfo: { name: 'ai-harness-check', version: '1.0.0' },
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
                ? 'Live filesystem auto-sync enabled'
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
            <p className="mt-1 text-xs text-slate-500">
              Configs, rules & post-edit hooks
            </p>
          </div>
        </div>
      </section>

      {error && (
        <div role="alert" className="rounded-lg border border-red-200 bg-red-50 px-4 py-3 text-xs text-red-700">
          {error}
        </div>
      )}

      {/* Zero-Touch AI Harness Integration */}
      <section
        aria-label="Zero-touch AI harness setup"
        className="rounded-lg border border-slate-200 bg-white"
      >
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-200 px-5 py-4">
          <div className="min-w-0">
            <h2 className="text-sm font-semibold text-slate-900">
              Zero-Touch AI Harness Integration
            </h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Install MCP server registration, always-on agent rules, and PostToolUse hooks so your AI harness manages RepoQuiver and runs post-edit updates automatically.
            </p>
          </div>

          <div className="flex items-center gap-2 shrink-0">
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
              className="h-8 rounded-md border border-slate-200 bg-white px-2.5 text-xs text-slate-800 focus:border-blue-600 focus:outline-none"
            >
              <option value="stdio-node">Node Stdio (zero deps)</option>
              <option value="stdio-go">Go Binary Stdio</option>
              <option value="http">HTTP MCP (/mcp)</option>
            </select>
          </div>
        </div>

        {/* Harness Tabs */}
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
            disabled={installing || !activeBundle}
            className="inline-flex h-8 items-center gap-1.5 rounded-md bg-blue-700 px-3.5 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
          >
            <Download className="h-3.5 w-3.5" />
            <span>
              {installing
                ? 'Installing...'
                : activeBundle?.installed
                  ? 'Update workspace files'
                  : 'Install into workspace'}
            </span>
          </button>
        </div>

        {activeBundle && (
          <div className="p-5 space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <p className="text-xs text-slate-600">{activeBundle.summary}</p>
              {activeBundle.installed && (
                <span className="text-xs font-medium text-emerald-700">
                  Configured in active workspace
                </span>
              )}
            </div>

            {installNotice && (
              <div
                role="status"
                className="rounded-md border border-emerald-200 bg-emerald-50 px-3.5 py-2 text-xs text-emerald-800 font-mono"
              >
                {installNotice}
              </div>
            )}

            <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
              {activeBundle.files.map((file, idx) => {
                const spanFull =
                  activeBundle.files.length % 2 === 1 && idx === activeBundle.files.length - 1;
                return (
                  <div
                    key={file.relPath}
                    className={`flex flex-col rounded-lg border border-slate-200 bg-slate-50/50 min-w-0 ${
                      spanFull ? 'lg:col-span-2' : ''
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2 border-b border-slate-200 bg-white px-3.5 py-2.5 rounded-t-lg">
                      <div className="min-w-0">
                        <p className="font-mono text-xs font-semibold text-slate-900 truncate">
                          {file.relPath}
                        </p>
                        <p className="text-[11px] text-slate-500 truncate">{file.purpose}</p>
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
              Live MCP Protocol Endpoint
            </h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Test the exact JSON-RPC 2.0 handshake, autonomous brief resource, and post-edit sync used by connected AI harnesses.
            </p>
          </div>

          <div className="p-5 space-y-4">
            <div className="space-y-2 rounded-md border border-slate-200 bg-slate-50 p-3">
              <div className="flex items-center justify-between gap-2">
                <div className="min-w-0">
                  <span className="text-[11px] font-medium uppercase tracking-wider text-slate-400">
                    Streamable HTTP MCP
                  </span>
                  <p className="font-mono text-xs text-slate-800 truncate">
                    {status?.mcpEndpoint ?? '/mcp'}
                  </p>
                </div>
                <CopyButton text={status?.mcpEndpoint ?? ''} label="Copy URL" />
              </div>
              <div className="border-t border-slate-200 pt-2 flex items-center justify-between gap-2">
                <div className="min-w-0">
                  <span className="text-[11px] font-medium uppercase tracking-wider text-slate-400">
                    Local Stdio Command
                  </span>
                  <p className="font-mono text-[11px] text-slate-700 truncate">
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
                className="inline-flex h-8 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-800 hover:bg-slate-50 disabled:opacity-50"
              >
                <Terminal className="h-3.5 w-3.5 text-slate-500" />
                <span>Test initialize</span>
              </button>
              <button
                type="button"
                onClick={() => void handleRpcProbe('brief')}
                disabled={rpcLoading}
                className="inline-flex h-8 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-800 hover:bg-slate-50 disabled:opacity-50"
              >
                <Play className="h-3.5 w-3.5 text-slate-500" />
                <span>Read repoquiver://brief</span>
              </button>
              <button
                type="button"
                onClick={() => void handleRpcProbe('sync')}
                disabled={rpcLoading}
                className="inline-flex h-8 items-center gap-1.5 rounded-md bg-slate-900 px-3 text-xs font-medium text-white hover:bg-slate-800 disabled:opacity-50"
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
                  <span className="font-mono text-[11px] font-medium text-slate-500">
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
              className="inline-flex h-7 items-center gap-1 rounded-md border border-slate-200 bg-white px-2.5 text-xs font-medium text-slate-700 hover:bg-slate-50"
            >
              <RefreshCw className={`h-3 w-3 ${loading ? 'animate-spin' : ''}`} />
              <span>Refresh</span>
            </button>
          </div>

          <div className="max-h-[420px] flex-1 overflow-y-auto divide-y divide-slate-100">
            {!status || status.syncEvents.length === 0 ? (
              <div className="px-5 py-12 text-center text-xs text-slate-500">
                No automatic sync events recorded for this workspace yet. Edit any source file on disk or click <span className="font-mono text-slate-700">Run sync_after_edit</span> to verify the full post-edit pipeline.
              </div>
            ) : (
              status.syncEvents.map((ev) => (
                <div key={ev.id} className="px-5 py-3.5 space-y-1">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="font-mono text-[11px] font-semibold text-slate-900">
                      {ev.trigger}
                    </span>
                    <span className="font-mono text-[11px] text-slate-400 tabular-nums">
                      {ev.timestamp.slice(0, 19).replace('T', ' ')} · {ev.durationMs}ms
                    </span>
                  </div>
                  <p className="text-xs text-slate-700">{ev.summary}</p>
                  <div className="flex flex-wrap items-center gap-3 text-[11px] text-slate-500 tabular-nums">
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
