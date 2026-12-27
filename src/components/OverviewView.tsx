import { useState } from 'react';
import { ArrowUpRight, RefreshCw } from 'lucide-react';
import type { ParsedHotspot, ParsedProjectFile, ParsedTokenStats } from '../utils/mcpParsers';
import { formatNumber } from '../utils/mcpParsers';
import { CopyButton } from './CopyButton';

interface OverviewViewProps {
  stats: ParsedTokenStats | null;
  toolCount: number;
  repoMap: string;
  repoMapLoading: boolean;
  repoMapError: string;
  projectFiles: ParsedProjectFile[];
  graphTotals: { total: number; shown: number } | null;
  hotspots: ParsedHotspot[];
  loadingOverview: boolean;
  onRefreshRepoMap: (opts: { scope: string; maxTokens: number; maxFiles: number }) => void;
  onInspectImpact: (filePath: string) => void;
  onOpenFile: (filePath: string) => void;
}

export function OverviewView({
  stats,
  toolCount,
  repoMap,
  repoMapLoading,
  repoMapError,
  projectFiles,
  graphTotals,
  hotspots,
  loadingOverview,
  onRefreshRepoMap,
  onInspectImpact,
  onOpenFile,
}: OverviewViewProps) {
  const [scope, setScope] = useState('');
  const [maxTokens, setMaxTokens] = useState(3000);
  const [maxFiles, setMaxFiles] = useState(30);
  const [rightPanelMode, setRightPanelMode] = useState<'largest' | 'hotspots'>('largest');

  const topConnected = [...projectFiles]
    .sort((a, b) => b.usedBy - a.usedBy || b.symbols - a.symbols)
    .slice(0, 8);

  const totalSymbols = projectFiles.reduce((sum, file) => sum + file.symbols, 0);
  const largestFiles = stats?.largestFiles ?? [];
  const effectiveRightMode = hotspots.length > 0 ? rightPanelMode : rightPanelMode;

  const topLanguages = stats?.languages.slice(0, 4).map((l) => `${l.name} (${l.count})`).join(' · ');

  function handleMapSubmit(e: React.FormEvent) {
    e.preventDefault();
    onRefreshRepoMap({ scope: scope.trim(), maxTokens, maxFiles });
  }

  return (
    <div className="space-y-6">
      {/* KPI Metric Strip — flat single-elevation container with hairline dividers */}
      <section aria-label="Repository metrics" className="rounded-lg border border-slate-200 bg-white">
        <div className="grid grid-cols-1 divide-y divide-slate-200 sm:grid-cols-2 sm:divide-y-0 lg:grid-cols-4 lg:divide-x">
          <div className="p-5">
            <p className="text-xs font-medium text-slate-500">Indexed Files</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {loadingOverview && !stats ? '—' : formatNumber(stats?.indexedFiles ?? 0)}
            </p>
            <p className="mt-1 text-xs text-slate-500 truncate">
              {topLanguages || 'Scanning languages...'}
            </p>
          </div>

          <div className="p-5 sm:border-l sm:border-slate-200 lg:border-l-0">
            <p className="text-xs font-medium text-slate-500">Indexed Symbols</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {loadingOverview && projectFiles.length === 0 ? '—' : formatNumber(totalSymbols)}
            </p>
            <p className="mt-1 text-xs text-slate-500 truncate">
              {graphTotals && graphTotals.shown < graphTotals.total
                ? `First ${formatNumber(graphTotals.shown)} of ${formatNumber(graphTotals.total)} files only`
                : 'Functions, types, methods & exports'}
            </p>
          </div>

          <div className="p-5 sm:border-t sm:border-slate-200 lg:border-t-0">
            <p className="text-xs font-medium text-slate-500">Estimated Tokens</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {loadingOverview && !stats ? '—' : `~${formatNumber(stats?.totalTokens ?? 0)}`}
            </p>
            <p className="mt-1 text-xs text-slate-500 tabular-nums">
              {stats ? `${formatNumber(stats.sizeKiB)} KiB source indexed` : 'Computing size...'}
            </p>
          </div>

          <div className="p-5 sm:border-l sm:border-t sm:border-slate-200 lg:border-l-0 lg:border-t-0">
            <p className="text-xs font-medium text-slate-500">Live MCP Tools</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {toolCount > 0 ? formatNumber(toolCount) : '—'}
            </p>
            <p className="mt-1 text-xs text-slate-500 truncate">
              {stats?.persistence ? `Index ${stats.persistence}` : 'Stdio JSON-RPC bridge'}
            </p>
          </div>
        </div>
      </section>

      {/* PageRank Repository Map */}
      <section aria-label="PageRank Repository Map" className="rounded-lg border border-slate-200 bg-white">
        <div className="flex flex-col gap-3 border-b border-slate-200 px-5 py-4 xl:flex-row xl:items-center xl:justify-between">
          <div className="min-w-0">
            <h2 className="text-sm font-semibold text-slate-900">PageRank Repository Map</h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Architectural overview ranked by dependency graph centrality and token budget.
            </p>
          </div>

          <form onSubmit={handleMapSubmit} className="flex flex-wrap items-center gap-2 xl:flex-nowrap shrink-0">
            <label className="sr-only" htmlFor="map-scope">
              Directory scope
            </label>
            <input
              id="map-scope"
              type="text"
              value={scope}
              onChange={(e) => setScope(e.target.value)}
              placeholder="Scope (e.g. internal/mcp)"
              className="h-8 w-40 rounded-md border border-slate-200 bg-slate-50 px-2.5 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
            />

            <label className="sr-only" htmlFor="map-tokens">
              Token budget
            </label>
            <select
              id="map-tokens"
              value={maxTokens}
              onChange={(e) => setMaxTokens(Number(e.target.value))}
              className="h-8 rounded-md border border-slate-200 bg-white px-2 text-xs text-slate-700 focus:border-blue-600 focus:outline-none tabular-nums"
            >
              <option value={1500}>1,500 tokens</option>
              <option value={3000}>3,000 tokens</option>
              <option value={6000}>6,000 tokens</option>
              <option value={12000}>12,000 tokens</option>
            </select>

            <label className="sr-only" htmlFor="map-files">
              Max files
            </label>
            <select
              id="map-files"
              value={maxFiles}
              onChange={(e) => setMaxFiles(Number(e.target.value))}
              className="h-8 rounded-md border border-slate-200 bg-white px-2 text-xs text-slate-700 focus:border-blue-600 focus:outline-none tabular-nums"
            >
              <option value={15}>15 files</option>
              <option value={30}>30 files</option>
              <option value={60}>60 files</option>
            </select>

            <button
              type="submit"
              disabled={repoMapLoading}
              className="inline-flex h-8 items-center gap-1.5 rounded-md bg-blue-700 px-3 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${repoMapLoading ? 'animate-spin' : ''}`} />
              <span>Refresh map</span>
            </button>

            <CopyButton text={repoMap} label="Copy map" />
          </form>
        </div>

        <div className="p-5">
          {repoMapError ? (
            <div className="rounded-md border border-red-200 bg-red-50 px-4 py-3 text-xs text-red-700">
              {repoMapError}
            </div>
          ) : repoMapLoading && !repoMap ? (
            <div className="space-y-2.5 animate-pulse" aria-label="Loading repository map">
              <div className="h-4 w-1/3 rounded bg-slate-100" />
              <div className="h-3.5 w-4/5 rounded bg-slate-100" />
              <div className="h-3.5 w-2/3 rounded bg-slate-100" />
              <div className="h-3.5 w-3/4 rounded bg-slate-100" />
            </div>
          ) : (
            <pre className="max-h-[400px] overflow-auto rounded-md border border-slate-200 bg-slate-50 p-4 font-mono text-xs leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
              {repoMap || 'No repository map available yet.'}
            </pre>
          )}
        </div>
      </section>

      {/* Two-Column Architectural Tables */}
      <div className="grid grid-cols-1 gap-6 xl:grid-cols-2">
        {/* Most Connected Modules */}
        <section aria-label="Most connected files" className="rounded-lg border border-slate-200 bg-white">
          <div className="border-b border-slate-200 px-5 py-3.5">
            <h2 className="text-sm font-semibold text-slate-900">High Fan-In Modules</h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Files with the most local dependents across the import graph. Select a file to inspect blast radius.
            </p>
          </div>
          <div className="overflow-x-auto">
            {topConnected.length === 0 ? (
              <p className="px-5 py-8 text-center text-xs text-slate-500">
                {loadingOverview ? 'Loading dependency graph...' : 'No indexed files available.'}
              </p>
            ) : (
              <table className="w-full border-collapse text-left text-xs">
                <thead>
                  <tr className="border-b border-slate-200 bg-slate-50 text-slate-500">
                    <th className="px-4 py-2.5 font-medium sm:px-5">File</th>
                    <th className="hidden px-3 py-2.5 text-right font-medium sm:table-cell">Symbols</th>
                    <th className="px-3 py-2.5 text-right font-medium whitespace-nowrap">Used By</th>
                    <th className="px-4 py-2.5 text-right font-medium sm:px-5">Action</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-slate-100">
                  {topConnected.map((file) => (
                    <tr key={file.path} className="transition-colors hover:bg-slate-50">
                      <td className="max-w-[200px] px-4 py-2.5 sm:max-w-none sm:px-5">
                        <button
                          type="button"
                          onClick={() => onOpenFile(file.path)}
                          className="block max-w-full text-left font-mono text-slate-900 truncate hover:text-blue-700"
                          title={file.path}
                        >
                          {file.path}
                        </button>
                        <div className="text-[11px] text-slate-500">
                          {file.language} · {file.imports} imports
                        </div>
                      </td>
                      <td className="hidden px-3 py-2.5 text-right font-mono text-slate-700 tabular-nums sm:table-cell">
                        {file.symbols}
                      </td>
                      <td className="px-3 py-2.5 text-right font-mono font-medium text-slate-900 tabular-nums">
                        {file.usedBy}
                      </td>
                      <td className="px-4 py-2.5 text-right sm:px-5">
                        <button
                          type="button"
                          onClick={() => onInspectImpact(file.path)}
                          className="inline-flex items-center gap-1 text-xs font-medium text-blue-700 hover:text-blue-900 whitespace-nowrap"
                          aria-label={`Analyze impact for ${file.path}`}
                        >
                          <span>Impact</span>
                          <ArrowUpRight className="h-3.5 w-3.5" />
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        </section>

        {/* Token Weight / Code Hotspots */}
        <section aria-label="Token footprint and hotspots" className="rounded-lg border border-slate-200 bg-white">
          <div className="flex items-start justify-between gap-3 border-b border-slate-200 px-5 py-3.5">
            <div>
              <h2 className="text-sm font-semibold text-slate-900">
                {effectiveRightMode === 'largest' ? 'Largest Files by Token Weight' : 'Code Hotspots'}
              </h2>
              <p className="mt-0.5 text-xs text-slate-500">
                {effectiveRightMode === 'largest'
                  ? 'Heaviest source files in the index by estimated LLM token footprint.'
                  : 'High-churn files weighted by cyclomatic complexity and downstream fan-in.'}
              </p>
            </div>
            <div className="inline-flex rounded-md border border-slate-200 bg-slate-50 p-0.5 shrink-0">
              <button
                type="button"
                onClick={() => setRightPanelMode('largest')}
                className={`rounded px-2 py-1 text-[11px] font-medium transition-colors whitespace-nowrap ${
                  effectiveRightMode === 'largest'
                    ? 'bg-white text-slate-900 shadow-2xs'
                    : 'text-slate-500 hover:text-slate-800'
                }`}
              >
                Token Weight
              </button>
              <button
                type="button"
                onClick={() => setRightPanelMode('hotspots')}
                className={`rounded px-2 py-1 text-[11px] font-medium transition-colors whitespace-nowrap ${
                  effectiveRightMode === 'hotspots'
                    ? 'bg-white text-slate-900 shadow-2xs'
                    : 'text-slate-500 hover:text-slate-800'
                }`}
              >
                Git Hotspots
              </button>
            </div>
          </div>

          <div className="overflow-x-auto">
            {effectiveRightMode === 'largest' ? (
              largestFiles.length === 0 ? (
                <p className="px-5 py-8 text-center text-xs text-slate-500">
                  {loadingOverview ? 'Computing token weights...' : 'No indexed files available.'}
                </p>
              ) : (
                <table className="w-full border-collapse text-left text-xs">
                  <thead>
                    <tr className="border-b border-slate-200 bg-slate-50 text-slate-500">
                      <th className="px-4 py-2.5 font-medium sm:px-5">File</th>
                      <th className="px-3 py-2.5 text-right font-medium whitespace-nowrap">Est. Tokens</th>
                      <th className="px-4 py-2.5 text-right font-medium sm:px-5">Action</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-slate-100">
                    {largestFiles.map((item) => {
                      const share =
                        stats && stats.totalTokens > 0
                          ? ((item.tokens / stats.totalTokens) * 100).toFixed(1)
                          : '0.0';
                      return (
                        <tr key={item.path} className="transition-colors hover:bg-slate-50">
                          <td className="max-w-[200px] px-4 py-2.5 sm:max-w-none sm:px-5">
                            <button
                              type="button"
                              onClick={() => onOpenFile(item.path)}
                              className="block max-w-full text-left font-mono text-slate-900 truncate hover:text-blue-700"
                              title={item.path}
                            >
                              {item.path}
                            </button>
                            <div className="text-[11px] text-slate-500 tabular-nums">
                              {share}% of total codebase tokens
                            </div>
                          </td>
                          <td className="px-3 py-2.5 text-right font-mono font-medium text-slate-900 tabular-nums whitespace-nowrap">
                            ~{formatNumber(item.tokens)}
                          </td>
                          <td className="px-4 py-2.5 text-right sm:px-5">
                            <button
                              type="button"
                              onClick={() => onInspectImpact(item.path)}
                              className="inline-flex items-center gap-1 text-xs font-medium text-blue-700 hover:text-blue-900 whitespace-nowrap"
                              aria-label={`Analyze impact for largest file ${item.path}`}
                            >
                              <span>Impact</span>
                              <ArrowUpRight className="h-3.5 w-3.5" />
                            </button>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )
            ) : hotspots.length === 0 ? (
              <p className="px-5 py-8 text-center text-xs text-slate-500">
                {loadingOverview
                  ? 'Analyzing git history and complexity...'
                  : 'No git commit churn recorded in the last 90 days.'}
              </p>
            ) : (
              <table className="w-full border-collapse text-left text-xs">
                <thead>
                  <tr className="border-b border-slate-200 bg-slate-50 text-slate-500">
                    <th className="px-4 py-2.5 font-medium sm:px-5">File</th>
                    <th className="px-3 py-2.5 text-right font-medium">Commits</th>
                    <th className="px-3 py-2.5 text-right font-medium">Max Cx</th>
                    <th className="px-4 py-2.5 text-right font-medium sm:px-5">Action</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-slate-100">
                  {hotspots.slice(0, 8).map((spot) => (
                    <tr key={spot.path} className="transition-colors hover:bg-slate-50">
                      <td className="max-w-[200px] px-4 py-2.5 sm:max-w-none sm:px-5">
                        <button
                          type="button"
                          onClick={() => onOpenFile(spot.path)}
                          className="block max-w-full text-left font-mono text-slate-900 truncate hover:text-blue-700"
                          title={spot.path}
                        >
                          {spot.path}
                        </button>
                        <div className="text-[11px] text-slate-500 tabular-nums">
                          +{formatNumber(spot.additions)} / -{formatNumber(spot.deletions)} lines · used by {spot.usedBy}
                        </div>
                      </td>
                      <td className="px-3 py-2.5 text-right font-mono text-slate-700 tabular-nums">
                        {spot.commits}
                      </td>
                      <td className="px-3 py-2.5 text-right font-mono font-medium text-slate-900 tabular-nums">
                        {spot.maxComplexity}
                      </td>
                      <td className="px-4 py-2.5 text-right sm:px-5">
                        <button
                          type="button"
                          onClick={() => onInspectImpact(spot.path)}
                          className="inline-flex items-center gap-1 text-xs font-medium text-blue-700 hover:text-blue-900 whitespace-nowrap"
                          aria-label={`Analyze impact for hotspot ${spot.path}`}
                        >
                          <span>Impact</span>
                          <ArrowUpRight className="h-3.5 w-3.5" />
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        </section>
      </div>
    </div>
  );
}
