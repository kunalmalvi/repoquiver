import { useCallback, useEffect, useState } from 'react';
import { ArrowUpRight, RefreshCw } from 'lucide-react';
import { fetchRepositoryAudit } from '../lib/mcpClient';
import type { RepositoryAuditReport } from '../lib/mcpClient';
import { formatNumber } from '../utils/mcpParsers';

type AuditTab = 'findings' | 'complexity' | 'architecture' | 'directories';

interface AuditHealthViewProps {
  workspaceKey: string;
  onOpenFileAtLine: (filePath: string, line?: number) => void;
}

function severityTextClass(severity: 'error' | 'warning' | 'info'): string {
  if (severity === 'error') return 'text-red-700 font-semibold';
  if (severity === 'warning') return 'text-amber-700 font-medium';
  return 'text-slate-500';
}

export function AuditHealthView({ workspaceKey, onOpenFileAtLine }: AuditHealthViewProps) {
  const [report, setReport] = useState<RepositoryAuditReport | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [tab, setTab] = useState<AuditTab>('findings');
  const [severityFilter, setSeverityFilter] = useState<'all' | 'error' | 'warning' | 'info'>('all');

  const runAudit = useCallback(async () => {
    setLoading(true);
    setError('');
    try {
      const data = await fetchRepositoryAudit();
      setReport(data);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Repository audit failed');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void runAudit();
  }, [workspaceKey, runAudit]);

  const filteredFindings = (report?.findings ?? []).filter(
    (f) => severityFilter === 'all' || f.severity === severityFilter
  );

  const maxComplexity = report?.complexityHotspots[0]?.complexity ?? 0;
  const totalAlerts =
    (report?.countsBySeverity.error ?? 0) + (report?.countsBySeverity.warning ?? 0);

  return (
    <div className="space-y-6">
      {/* Top 4-KPI Summary Strip */}
      <section aria-label="Audit metrics" className="rounded-lg border border-slate-200 bg-white">
        <div className="grid grid-cols-1 divide-y divide-slate-200 sm:grid-cols-2 sm:divide-y-0 lg:grid-cols-4 lg:divide-x">
          <div className="p-5">
            <p className="text-xs font-medium text-slate-500">Security & Quality Alerts</p>
            <p
              className={`mt-1.5 text-2xl font-semibold tracking-tight tabular-nums ${
                (report?.countsBySeverity.error ?? 0) > 0
                  ? 'text-red-700'
                  : totalAlerts > 0
                    ? 'text-amber-700'
                    : 'text-emerald-700'
              }`}
            >
              {loading && !report ? '—' : formatNumber(totalAlerts)}
            </p>
            <p className="mt-1 text-xs text-slate-500 tabular-nums">
              {report
                ? `${report.countsBySeverity.error} ${report.countsBySeverity.error === 1 ? 'error' : 'errors'} · ${report.countsBySeverity.warning} ${report.countsBySeverity.warning === 1 ? 'warning' : 'warnings'} · ${report.countsBySeverity.info} info`
                : 'Scanning all non-test files...'}
            </p>
          </div>

          <div className="p-5 sm:border-l sm:border-slate-200 lg:border-l-0">
            <p className="text-xs font-medium text-slate-500">Peak Cyclomatic Complexity</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {loading && !report ? '—' : formatNumber(maxComplexity)}
            </p>
            <p className="mt-1 text-xs text-slate-500 tabular-nums">
              {report
                ? `${report.complexityHotspots.length} functions with complexity ≥ 4`
                : 'Measuring branch density...'}
            </p>
          </div>

          <div className="p-5 sm:border-t sm:border-slate-200 lg:border-t-0">
            <p className="text-xs font-medium text-slate-500">Circular Import Cycles</p>
            <p
              className={`mt-1.5 text-2xl font-semibold tracking-tight tabular-nums ${
                (report?.circularDependencies.length ?? 0) > 0
                  ? 'text-red-700'
                  : 'text-emerald-700'
              }`}
            >
              {loading && !report ? '—' : formatNumber(report?.circularDependencies.length ?? 0)}
            </p>
            <p className="mt-1 text-xs text-slate-500">
              Tarjan SCC graph cycle check
            </p>
          </div>

          <div className="p-5 sm:border-l sm:border-t sm:border-slate-200 lg:border-l-0 lg:border-t-0">
            <p className="text-xs font-medium text-slate-500">Unreferenced Modules</p>
            <p className="mt-1.5 text-2xl font-semibold tracking-tight text-slate-900 tabular-nums">
              {loading && !report ? '—' : formatNumber(report?.orphanFiles.length ?? 0)}
            </p>
            <p className="mt-1 text-xs text-slate-500 tabular-nums">
              {report
                ? `${report.scannedFiles} files audited in ${report.durationMs}ms`
                : 'Checking local dependents...'}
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
              { id: 'findings', label: `Findings (${report?.findings.length ?? 0})` },
              { id: 'complexity', label: `Complexity (${report?.complexityHotspots.length ?? 0})` },
              {
                id: 'architecture',
                label: `Cycles & Orphans (${(report?.circularDependencies.length ?? 0) + (report?.orphanFiles.length ?? 0)})`,
              },
              { id: 'directories', label: `Directories (${report?.directories.length ?? 0})` },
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

      {/* Findings Table */}
      {tab === 'findings' && (
        <section aria-label="Security and quality findings" className="rounded-lg border border-slate-200 bg-white">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-200 px-5 py-3.5">
            <div>
              <h2 className="text-sm font-semibold text-slate-900">Repository Pattern Findings</h2>
              <p className="mt-0.5 text-xs text-slate-500">
                Static scan across all non-test source files for security, error-handling, and maintainability signals.
              </p>
            </div>
            <div className="flex items-center gap-2">
              <label htmlFor="audit-severity-filter" className="sr-only">
                Filter by severity
              </label>
              <select
                id="audit-severity-filter"
                value={severityFilter}
                onChange={(e) =>
                  setSeverityFilter(e.target.value as 'all' | 'error' | 'warning' | 'info')
                }
                className="h-8 rounded-md border border-slate-200 bg-white px-2.5 text-xs text-slate-700 focus:border-blue-600 focus:outline-none"
              >
                <option value="all">All severities ({report?.findings.length ?? 0})</option>
                <option value="error">Errors ({report?.countsBySeverity.error ?? 0})</option>
                <option value="warning">Warnings ({report?.countsBySeverity.warning ?? 0})</option>
                <option value="info">Info ({report?.countsBySeverity.info ?? 0})</option>
              </select>
            </div>
          </div>

          {loading && !report ? (
            <div className="space-y-2.5 p-5 animate-pulse">
              <div className="h-8 rounded bg-slate-100" />
              <div className="h-8 rounded bg-slate-100" />
            </div>
          ) : filteredFindings.length === 0 ? (
            <p className="px-5 py-10 text-center text-xs text-slate-500">
              No findings match the selected severity filter across the repository.
            </p>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full border-collapse text-left text-xs">
                <thead>
                  <tr className="border-b border-slate-200 bg-slate-50 text-slate-500">
                    <th className="px-5 py-2.5 font-medium">Severity</th>
                    <th className="px-3 py-2.5 font-medium">Pattern</th>
                    <th className="px-3 py-2.5 font-medium">Location & Snippet</th>
                    <th className="px-5 py-2.5 text-right font-medium">Action</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-slate-100">
                  {filteredFindings.map((item, idx) => (
                    <tr key={`${item.file}:${item.line}:${item.pattern}:${idx}`} className="hover:bg-slate-50">
                      <td className="px-5 py-2.5 whitespace-nowrap">
                        <span className={`uppercase text-[11px] ${severityTextClass(item.severity)}`}>
                          {item.severity}
                        </span>
                        <span className="ml-1.5 text-[11px] text-slate-400">· {item.category}</span>
                      </td>
                      <td className="px-3 py-2.5 font-mono text-slate-800 whitespace-nowrap">
                        {item.pattern}
                      </td>
                      <td className="px-3 py-2.5 min-w-0 max-w-md">
                        <div className="font-mono text-slate-900 truncate" title={`${item.file}:${item.line}`}>
                          {item.file}:{item.line}
                        </div>
                        <div className="mt-0.5 font-mono text-[11px] text-slate-500 truncate">
                          {item.content}
                        </div>
                      </td>
                      <td className="px-5 py-2.5 text-right whitespace-nowrap">
                        <button
                          type="button"
                          onClick={() => onOpenFileAtLine(item.file, item.line)}
                          className="inline-flex items-center gap-1 text-xs font-medium text-blue-700 hover:text-blue-900"
                          aria-label={`Inspect ${item.file} line ${item.line}`}
                        >
                          <span>Inspect</span>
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

      {/* Complexity Hotspots */}
      {tab === 'complexity' && (
        <section aria-label="Cyclomatic complexity hotspots" className="rounded-lg border border-slate-200 bg-white">
          <div className="border-b border-slate-200 px-5 py-3.5">
            <h2 className="text-sm font-semibold text-slate-900">Top Cyclomatic Complexity Functions</h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Functions with the highest branch count across the codebase — prime candidates for decomposition and targeted test coverage.
            </p>
          </div>
          {!report || report.complexityHotspots.length === 0 ? (
            <p className="px-5 py-10 text-center text-xs text-slate-500">
              No high-complexity functions detected.
            </p>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full border-collapse text-left text-xs">
                <thead>
                  <tr className="border-b border-slate-200 bg-slate-50 text-slate-500">
                    <th className="px-5 py-2.5 font-medium">Function</th>
                    <th className="px-3 py-2.5 font-medium">File</th>
                    <th className="px-3 py-2.5 text-right font-medium">Complexity</th>
                    <th className="px-5 py-2.5 text-right font-medium">Action</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-slate-100">
                  {report.complexityHotspots.map((fn) => (
                    <tr key={`${fn.file}:${fn.line}:${fn.name}`} className="hover:bg-slate-50">
                      <td className="px-5 py-2.5 font-mono font-medium text-slate-900">
                        {fn.name}
                      </td>
                      <td className="px-3 py-2.5 font-mono text-slate-600">
                        {fn.file}:L{fn.line}
                      </td>
                      <td className="px-3 py-2.5 text-right font-mono font-semibold tabular-nums">
                        <span className={fn.complexity >= 20 ? 'text-red-700' : fn.complexity >= 10 ? 'text-amber-700' : 'text-slate-900'}>
                          {fn.complexity}
                        </span>
                      </td>
                      <td className="px-5 py-2.5 text-right">
                        <button
                          type="button"
                          onClick={() => onOpenFileAtLine(fn.file, fn.line)}
                          className="inline-flex items-center gap-1 text-xs font-medium text-blue-700 hover:text-blue-900 whitespace-nowrap"
                          aria-label={`Jump to ${fn.name} in ${fn.file}`}
                        >
                          <span>Jump to line</span>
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

      {/* Architecture: Circular Dependencies & Unreferenced Modules */}
      {tab === 'architecture' && (
        <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
          <section className="rounded-lg border border-slate-200 bg-white p-5">
            <h2 className="text-sm font-semibold text-slate-900">Circular Import Cycles</h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Strongly connected components of 2+ files that transitively import each other.
            </p>
            {!report || report.circularDependencies.length === 0 ? (
              <p className="mt-6 text-xs text-emerald-700">
                No circular local import dependencies detected — the module graph is acyclic.
              </p>
            ) : (
              <div className="mt-4 space-y-3">
                {report.circularDependencies.map((cycle, idx) => (
                  <div key={idx} className="rounded-md border border-red-200 bg-red-50/50 p-3">
                    <p className="text-[11px] font-semibold text-red-800">
                      Cycle #{idx + 1} ({cycle.length} files)
                    </p>
                    <ul className="mt-1.5 space-y-1 font-mono text-xs text-slate-800">
                      {cycle.map((file) => (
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
                ))}
              </div>
            )}
          </section>

          <section className="rounded-lg border border-slate-200 bg-white p-5">
            <h2 className="text-sm font-semibold text-slate-900">Unreferenced Non-Entrypoint Files</h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Source files with zero local importers (excluding tests and standard entrypoints).
            </p>
            {!report || report.orphanFiles.length === 0 ? (
              <p className="mt-6 text-xs text-slate-500">
                Every non-entrypoint source file is referenced in the local import graph.
              </p>
            ) : (
              <ul className="mt-4 divide-y divide-slate-100">
                {report.orphanFiles.map((file) => (
                  <li key={file.path} className="flex items-center justify-between gap-2 py-2 text-xs">
                    <div className="min-w-0">
                      <button
                        type="button"
                        onClick={() => onOpenFileAtLine(file.path, 1)}
                        className="block max-w-full truncate font-mono text-slate-900 hover:text-blue-700"
                      >
                        {file.path}
                      </button>
                      <span className="text-[11px] text-slate-500 tabular-nums">
                        {file.language} · {file.lines} lines · {file.symbols} symbols
                      </span>
                    </div>
                    <button
                      type="button"
                      onClick={() => onOpenFileAtLine(file.path, 1)}
                      className="text-xs font-medium text-blue-700 hover:text-blue-900 shrink-0"
                    >
                      Open
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>
      )}

      {/* Directory Footprint */}
      {tab === 'directories' && (
        <section aria-label="Directory token footprint" className="rounded-lg border border-slate-200 bg-white">
          <div className="border-b border-slate-200 px-5 py-3.5">
            <h2 className="text-sm font-semibold text-slate-900">Directory Token & Symbol Footprint</h2>
            <p className="mt-0.5 text-xs text-slate-500">
              Distribution of source files, extracted symbols, and estimated LLM tokens by directory.
            </p>
          </div>
          <div className="overflow-x-auto">
            <table className="w-full border-collapse text-left text-xs">
              <thead>
                <tr className="border-b border-slate-200 bg-slate-50 text-slate-500">
                  <th className="px-5 py-2.5 font-medium">Directory</th>
                  <th className="px-3 py-2.5 text-right font-medium">Files</th>
                  <th className="px-3 py-2.5 text-right font-medium">Symbols</th>
                  <th className="px-5 py-2.5 text-right font-medium">Est. Tokens</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-slate-100">
                {(report?.directories ?? []).map((dir) => (
                  <tr key={dir.directory} className="hover:bg-slate-50">
                    <td className="px-5 py-2.5 font-mono text-slate-900">
                      {dir.directory === '.' ? './ (root)' : `${dir.directory}/`}
                    </td>
                    <td className="px-3 py-2.5 text-right font-mono text-slate-700 tabular-nums">
                      {formatNumber(dir.files)}
                    </td>
                    <td className="px-3 py-2.5 text-right font-mono text-slate-700 tabular-nums">
                      {formatNumber(dir.symbols)}
                    </td>
                    <td className="px-5 py-2.5 text-right font-mono font-medium text-slate-900 tabular-nums">
                      ~{formatNumber(dir.tokens)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      )}
    </div>
  );
}
