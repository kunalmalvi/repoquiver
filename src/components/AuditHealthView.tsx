import { useCallback, useEffect, useState } from 'react';
import { ArrowUpRight, RefreshCw } from 'lucide-react';
import { fetchRepositoryAudit } from '../lib/mcpClient';
import type { RepositoryAuditReport } from '../lib/mcpClient';
import { formatNumber } from '../utils/mcpParsers';

type AuditTab = 'patterns' | 'cycles' | 'largest';

interface AuditHealthViewProps {
  workspaceKey: string;
  onOpenFileAtLine: (filePath: string, line?: number) => void;
}

export function AuditHealthView({ workspaceKey, onOpenFileAtLine }: AuditHealthViewProps) {
  const [report, setReport] = useState<RepositoryAuditReport | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [tab, setTab] = useState<AuditTab>('patterns');

  const runAudit = useCallback(async () => {
    setLoading(true);
    setError('');
    try {
      const data = await fetchRepositoryAudit();
      setReport(data);
    } catch (err) {
      setReport(null);
      setError(err instanceof Error ? err.message : 'Repository audit failed');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void runAudit();
  }, [workspaceKey, runAudit]);

  const heuristic = report?.heuristicAudit;
  const totalMatches = heuristic
    ? heuristic.securityCount + heuristic.qualityCount + heuristic.styleCount
    : null;
  const cycles = report?.importCycles ?? [];

  return (
    <div className="space-y-6">
      {/* Top 4-KPI Summary Strip */}
      <section aria-label="Audit metrics" className="rounded-lg border border-slate-200 bg-white">
        <div className="grid grid-cols-1 divide-y divide-slate-200 sm:grid-cols-2 sm:divide-y-0 lg:grid-cols-4 lg:divide-x">
          <div className="p-5">
            <p className="text-xs font-medium text-slate-500">Heuristic Pattern Matches</p>
            <p
              className={`mt-1.5 text-2xl font-semibold tracking-tight tabular-nums ${
                (heuristic?.securityCount ?? 0) > 0
                  ? 'text-red-700'
                  : (heuristic?.qualityCount ?? 0) > 0
                    ? 'text-amber-700'
                    : 'text-slate-900'
              }`}
            >
              {totalMatches === null ? '—' : formatNumber(totalMatches)}
            </p>
            <p className="mt-1 text-xs text-slate-500 tabular-nums">
              {heuristic
                ? `${heuristic.securityCount} security · ${heuristic.qualityCount} quality · ${heuristic.styleCount} style`
                : loading
                  ? 'Scanning indexed files...'
                  : 'Not available'}
            </p>
          </div>

          <div className="p-5 sm:border-l sm:border-slate-200 lg:border-l-0">
            <p className="text-xs font-medium text-slate-500">Circular Import Cycles</p>
            <p
              className={`mt-1.5 text-2xl font-semibold tracking-tight tabular-nums ${
                !report ? 'text-slate-900' : cycles.length > 0 ? 'text-red-700' : 'text-emerald-700'
              }`}
            >
              {report ? formatNumber(cycles.length) : '—'}
            </p>
            <p className="mt-1 text-xs text-slate-500">Local import graph check</p>
          </div>

          <div className="p-5 sm:border-t sm:border-slate-200 lg:border-t-0">
            <p className="text-xs font-medium text-slate-500">Indexed Files</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {report ? formatNumber(report.indexedFiles) : '—'}
            </p>
            <p className="mt-1 text-xs text-slate-500 tabular-nums">
              {heuristic ? `${formatNumber(heuristic.filesScanned)} scanned for patterns` : 'Not available'}
            </p>
          </div>

          <div className="p-5 sm:border-l sm:border-t sm:border-slate-200 lg:border-l-0 lg:border-t-0">
            <p className="text-xs font-medium text-slate-500">Estimated Tokens</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {report ? `~${formatNumber(report.estimatedTokens)}` : '—'}
            </p>
            <p className="mt-1 text-xs text-slate-500 truncate" title={report?.storagePersistIssue}>
              {report
                ? report.storagePersistent
                  ? 'Index persisted on disk'
                  : `Index not persisted${report.storagePersistIssue ? `: ${report.storagePersistIssue}` : ''}`
                : 'Not available'}
            </p>
          </div>
        </div>
      </section>

      {/* Tabs + Re-run button */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div
          role="tablist"
          aria-label="Audit sections"
          className="inline-flex flex-wrap rounded-lg border border-slate-200 bg-white p-1"
        >
          {(
            [
              { id: 'patterns', label: 'Pattern Counts' },
              { id: 'cycles', label: `Import Cycles (${report ? cycles.length : '—'})` },
              { id: 'largest', label: `Largest Files (${report ? report.largestFiles.length : '—'})` },
            ] as const
          ).map((item) => (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={tab === item.id}
              onClick={() => setTab(item.id)}
              className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors whitespace-nowrap ${
                tab === item.id
                  ? 'bg-slate-900 text-white'
                  : 'text-slate-600 hover:bg-slate-50 hover:text-slate-900'
              }`}
            >
              {item.label}
            </button>
          ))}
        </div>

        <button
          type="button"
          onClick={() => void runAudit()}
          disabled={loading}
          className="inline-flex h-8 items-center gap-1.5 rounded-md bg-blue-700 px-3 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} />
          <span>{loading ? 'Auditing...' : 'Re-run audit'}</span>
        </button>
      </div>

      {error && (
        <div role="alert" className="rounded-lg border border-red-200 bg-red-50 px-4 py-3 text-xs text-red-700">
          {error}
        </div>
      )}

      {loading && !report && (
        <div className="space-y-2.5 rounded-lg border border-slate-200 bg-white p-5 animate-pulse">
          <div className="h-8 rounded bg-slate-100" />
          <div className="h-8 rounded bg-slate-100" />
        </div>
      )}

      {/* Heuristic pattern counts */}
      {tab === 'patterns' && heuristic && (
        <section aria-label="Heuristic pattern counts" className="rounded-lg border border-slate-200 bg-white">
          <div className="border-b border-slate-200 px-5 py-3.5">
            <h2 className="text-sm font-semibold text-slate-900">Repository Pattern Counts</h2>
            <p className="mt-0.5 text-xs text-slate-500">
              {heuristic.note}
              {report && heuristic.filesScanned < report.indexedFiles
                ? ` Only ${formatNumber(heuristic.filesScanned)} of ${formatNumber(report.indexedFiles)} indexed files were scanned.`
                : ''}
            </p>
          </div>
          <table className="w-full border-collapse text-left text-xs">
            <thead>
              <tr className="border-b border-slate-200 bg-slate-50 text-slate-500">
                <th className="px-5 py-2.5 font-medium">Category</th>
                <th className="px-5 py-2.5 text-right font-medium">Matches</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-slate-100">
              {[
                ['Security', heuristic.securityCount],
                ['Quality', heuristic.qualityCount],
                ['Style and other', heuristic.styleCount],
              ].map(([label, count]) => (
                <tr key={label} className="hover:bg-slate-50">
                  <td className="px-5 py-2.5 text-slate-900">{label}</td>
                  <td className="px-5 py-2.5 text-right font-mono text-slate-700 tabular-nums">{count}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="border-t border-slate-200 px-5 py-3 text-xs text-slate-500">
            For line-level findings, run Analysis on a file in the Code Explorer.
          </p>
        </section>
      )}

      {/* Circular Dependencies */}
      {tab === 'cycles' && report && (
        <section className="rounded-lg border border-slate-200 bg-white p-5">
          <h2 className="text-sm font-semibold text-slate-900">Circular Import Cycles</h2>
          <p className="mt-0.5 text-xs text-slate-500">
            Files that transitively import each other. The Go audit reports at most 20 cycles.
          </p>
          {cycles.length === 0 ? (
            <p className="mt-6 text-xs text-emerald-700">
              No circular local import dependencies detected.
            </p>
          ) : (
            <div className="mt-4 space-y-3">
              {cycles.map((cycle, idx) => {
                // Go repeats the first file at the end to close the loop.
                const files =
                  cycle.length > 1 && cycle[0] === cycle[cycle.length - 1] ? cycle.slice(0, -1) : cycle;
                return (
                  <div key={idx} className="rounded-md border border-red-200 bg-red-50/50 p-3">
                    <p className="text-[11px] font-semibold text-red-800">
                      Cycle #{idx + 1} ({files.length} files)
                    </p>
                    <ul className="mt-1.5 space-y-1 font-mono text-xs text-slate-800">
                      {files.map((file) => (
                        <li key={file}>
                          <button
                            type="button"
                            onClick={() => onOpenFileAtLine(file, 1)}
                            className="hover:text-blue-700 hover:underline"
                          >
                            {file}
                          </button>
                        </li>
                      ))}
                    </ul>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}

      {/* Largest files */}
      {tab === 'largest' && report && (
        <section aria-label="Largest files" className="rounded-lg border border-slate-200 bg-white">
          <div className="border-b border-slate-200 px-5 py-3.5">
            <h2 className="text-sm font-semibold text-slate-900">Largest Files by Estimated Tokens</h2>
            <p className="mt-0.5 text-xs text-slate-500">Token estimator: {report.tokenEstimator || 'unknown'}</p>
          </div>
          {report.largestFiles.length === 0 ? (
            <p className="px-5 py-10 text-center text-xs text-slate-500">No files are indexed.</p>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full border-collapse text-left text-xs">
                <thead>
                  <tr className="border-b border-slate-200 bg-slate-50 text-slate-500">
                    <th className="px-5 py-2.5 font-medium">File</th>
                    <th className="px-3 py-2.5 text-right font-medium">Est. Tokens</th>
                    <th className="px-5 py-2.5 text-right font-medium">Action</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-slate-100">
                  {report.largestFiles.map((file) => (
                    <tr key={file.path} className="hover:bg-slate-50">
                      <td className="px-5 py-2.5 font-mono text-slate-900">{file.path}</td>
                      <td className="px-3 py-2.5 text-right font-mono font-medium text-slate-900 tabular-nums">
                        ~{formatNumber(file.tokens)}
                      </td>
                      <td className="px-5 py-2.5 text-right">
                        <button
                          type="button"
                          onClick={() => onOpenFileAtLine(file.path, 1)}
                          className="inline-flex items-center gap-1 text-xs font-medium text-blue-700 hover:text-blue-900 whitespace-nowrap"
                          aria-label={`Open ${file.path}`}
                        >
                          <span>Open</span>
                          <ArrowUpRight className="h-3.5 w-3.5" />
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}
    </div>
  );
}
