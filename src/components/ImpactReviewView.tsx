import { useEffect, useState } from 'react';
import { GitPullRequest, ShieldAlert, Zap } from 'lucide-react';
import { callMcpTool } from '../lib/mcpClient';
import { parseImpactReport } from '../utils/mcpParsers';
import type { ParsedImpactReport, ParsedProjectFile } from '../utils/mcpParsers';
import { CopyButton } from './CopyButton';

type ImpactTab = 'impact' | 'review' | 'static';

interface ImpactReviewViewProps {
  projectFiles: ParsedProjectFile[];
  initialFile?: string;
  initialSymbol?: string;
}

function riskColorClass(risk: ParsedImpactReport['riskLevel']): string {
  switch (risk) {
    case 'LOW':
      return 'text-emerald-700';
    case 'MEDIUM':
      return 'text-amber-700';
    case 'HIGH':
    case 'CRITICAL':
      return 'text-red-700';
    default:
      return 'text-slate-700';
  }
}

export function ImpactReviewView({
  projectFiles,
  initialFile = '',
  initialSymbol = '',
}: ImpactReviewViewProps) {
  const [tab, setTab] = useState<ImpactTab>('impact');

  const topFile =
    [...projectFiles].sort((a, b) => b.usedBy - a.usedBy || b.symbols - a.symbols)[0]?.path ?? '';

  // Impact Analysis state
  const [impactFile, setImpactFile] = useState(initialFile || topFile);
  const [impactSymbol, setImpactSymbol] = useState(initialSymbol);
  const [impactDepth, setImpactDepth] = useState(3);
  const [impactRaw, setImpactRaw] = useState('');
  const [impactParsed, setImpactParsed] = useState<ParsedImpactReport | null>(null);
  const [impactDuration, setImpactDuration] = useState(0);

  // Change Review state
  const [fromRef, setFromRef] = useState('');
  const [toRef, setToRef] = useState('');
  const [includeAnalysis, setIncludeAnalysis] = useState(true);
  const [reviewRaw, setReviewRaw] = useState('');
  const [reviewDuration, setReviewDuration] = useState(0);

  // Static Code Analysis state
  const [analysisFile, setAnalysisFile] = useState(initialFile || topFile);
  const [includePatterns, setIncludePatterns] = useState(true);
  const [analysisRaw, setAnalysisRaw] = useState('');
  const [analysisDuration, setAnalysisDuration] = useState(0);

  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');

  async function runImpact(fileOverride?: string, symOverride?: string) {
    const targetFile = (fileOverride ?? impactFile).trim();
    const targetSym = (symOverride ?? impactSymbol).trim();
    if (!targetFile) {
      setError('Specify a project file path to analyze blast radius.');
      return;
    }
    setLoading(true);
    setError('');
    try {
      const args: Record<string, unknown> = {
        file_path: targetFile,
        depth: impactDepth,
      };
      if (targetSym) args.symbol = targetSym;

      const res = await callMcpTool('analyze_impact', args);
      if (res.isError) {
        setError(res.text);
        setImpactRaw('');
        setImpactParsed(null);
      } else {
        setImpactRaw(res.text);
        setImpactParsed(parseImpactReport(res.text));
        setImpactDuration(res.durationMs);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Impact analysis failed');
    } finally {
      setLoading(false);
    }
  }

  async function runChangeReview() {
    setLoading(true);
    setError('');
    try {
      const args: Record<string, unknown> = {
        include_analysis: includeAnalysis,
      };
      if (fromRef.trim()) args.from = fromRef.trim();
      if (toRef.trim()) args.to = toRef.trim();

      const res = await callMcpTool('review_changes', args);
      if (res.isError) {
        setError(res.text);
        setReviewRaw('');
      } else {
        setReviewRaw(res.text);
        setReviewDuration(res.durationMs);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Change review failed');
    } finally {
      setLoading(false);
    }
  }

  async function runStaticAnalysis(fileOverride?: string) {
    const target = (fileOverride ?? analysisFile).trim();
    if (!target) {
      setError('Specify a file path to analyze.');
      return;
    }
    setLoading(true);
    setError('');
    try {
      const res = await callMcpTool('analyze_code', {
        file_path: target,
        include_patterns: includePatterns,
        include_summary: true,
      });
      if (res.isError) {
        setError(res.text);
        setAnalysisRaw('');
      } else {
        setAnalysisRaw(res.text);
        setAnalysisDuration(res.durationMs);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Code analysis failed');
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    const nextFile = initialFile || topFile;
    if (!nextFile) return;
    setTab('impact');
    setImpactFile(nextFile);
    setImpactSymbol(initialSymbol);
    setAnalysisFile(nextFile);
    void runImpact(nextFile, initialSymbol);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialFile, initialSymbol, topFile]);

  return (
    <div className="space-y-5">
      <datalist id="repoquiver-indexed-files">
        {projectFiles.map((f) => (
          <option key={f.path} value={f.path} />
        ))}
      </datalist>

      {/* Sub-navigation */}
      <div
        role="tablist"
        aria-label="Impact and review tools"
        className="inline-flex rounded-lg border border-slate-200 bg-white p-1"
      >
        {(
          [
            { id: 'impact', label: 'Blast-Radius Impact' },
            { id: 'review', label: 'Change Review' },
            { id: 'static', label: 'Static Code Analysis' },
          ] as const
        ).map((item) => (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={tab === item.id}
            onClick={() => {
              setTab(item.id);
              setError('');
            }}
            className={`rounded-md px-3.5 py-1.5 text-xs font-medium transition-colors whitespace-nowrap ${
              tab === item.id
                ? 'bg-slate-900 text-white'
                : 'text-slate-600 hover:bg-slate-50 hover:text-slate-900'
            }`}
          >
            {item.label}
          </button>
        ))}
      </div>

      {/* Input Form Surface */}
      <section className="rounded-lg border border-slate-200 bg-white p-5">
        {tab === 'impact' && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void runImpact();
            }}
            className="space-y-4"
          >
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-6">
              <div className="sm:col-span-3">
                <label htmlFor="impact-file" className="block text-xs font-medium text-slate-700">
                  Target file path
                </label>
                <input
                  id="impact-file"
                  type="text"
                  list="repoquiver-indexed-files"
                  value={impactFile}
                  onChange={(e) => setImpactFile(e.target.value)}
                  placeholder="internal/graph/graph.go"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>

              <div className="sm:col-span-2">
                <label htmlFor="impact-symbol" className="block text-xs font-medium text-slate-700">
                  Symbol (optional)
                </label>
                <input
                  id="impact-symbol"
                  type="text"
                  value={impactSymbol}
                  onChange={(e) => setImpactSymbol(e.target.value)}
                  placeholder="e.g. RankFiles"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>

              <div>
                <label htmlFor="impact-depth" className="block text-xs font-medium text-slate-700">
                  Graph depth
                </label>
                <select
                  id="impact-depth"
                  value={impactDepth}
                  onChange={(e) => setImpactDepth(Number(e.target.value))}
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-white px-2.5 text-xs text-slate-800 focus:border-blue-600 focus:outline-none tabular-nums"
                >
                  <option value={1}>1 hop</option>
                  <option value={2}>2 hops</option>
                  <option value={3}>3 hops</option>
                  <option value={4}>4 hops</option>
                  <option value={5}>5 hops</option>
                </select>
              </div>
            </div>

            <div className="flex justify-end">
              <button
                type="submit"
                disabled={loading}
                className="inline-flex h-9 items-center gap-1.5 rounded-md bg-blue-700 px-4 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
              >
                <Zap className="h-3.5 w-3.5" />
                <span>{loading ? 'Analyzing...' : 'Analyze impact'}</span>
              </button>
            </div>
          </form>
        )}

        {tab === 'review' && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void runChangeReview();
            }}
            className="space-y-4"
          >
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div>
                <label htmlFor="review-from" className="block text-xs font-medium text-slate-700">
                  Base git ref (leave empty for working tree vs HEAD)
                </label>
                <input
                  id="review-from"
                  type="text"
                  value={fromRef}
                  onChange={(e) => setFromRef(e.target.value)}
                  placeholder="e.g. HEAD~1 or main"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>

              <div>
                <label htmlFor="review-to" className="block text-xs font-medium text-slate-700">
                  Target git ref (optional)
                </label>
                <input
                  id="review-to"
                  type="text"
                  value={toRef}
                  onChange={(e) => setToRef(e.target.value)}
                  placeholder="e.g. HEAD"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3">
              <label className="inline-flex items-center gap-2 text-xs text-slate-700 cursor-pointer">
                <input
                  type="checkbox"
                  checked={includeAnalysis}
                  onChange={(e) => setIncludeAnalysis(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-slate-300 text-blue-700 focus:ring-blue-600"
                />
                <span>Include static security & refactoring checks on changed lines</span>
              </label>

              <button
                type="submit"
                disabled={loading}
                className="inline-flex h-9 items-center gap-1.5 rounded-md bg-blue-700 px-4 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
              >
                <GitPullRequest className="h-3.5 w-3.5" />
                <span>{loading ? 'Reviewing...' : 'Run change review'}</span>
              </button>
            </div>
          </form>
        )}

        {tab === 'static' && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void runStaticAnalysis();
            }}
            className="space-y-4"
          >
            <div>
              <label htmlFor="static-file" className="block text-xs font-medium text-slate-700">
                Source file path
              </label>
              <input
                id="static-file"
                type="text"
                list="repoquiver-indexed-files"
                value={analysisFile}
                onChange={(e) => setAnalysisFile(e.target.value)}
                placeholder="internal/mcp/handlers.go"
                className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
              />
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3">
              <label className="inline-flex items-center gap-2 text-xs text-slate-700 cursor-pointer">
                <input
                  type="checkbox"
                  checked={includePatterns}
                  onChange={(e) => setIncludePatterns(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-slate-300 text-blue-700 focus:ring-blue-600"
                />
                <span>Include security patterns & cyclomatic complexity report</span>
              </label>

              <button
                type="submit"
                disabled={loading}
                className="inline-flex h-9 items-center gap-1.5 rounded-md bg-blue-700 px-4 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
              >
                <ShieldAlert className="h-3.5 w-3.5" />
                <span>{loading ? 'Scanning...' : 'Analyze file'}</span>
              </button>
            </div>
          </form>
        )}

        {error && (
          <div role="alert" className="mt-4 rounded-md border border-red-200 bg-red-50 px-3.5 py-2.5 text-xs text-red-700">
            {error}
          </div>
        )}
      </section>

      {/* Impact Report Structured Output */}
      {tab === 'impact' && impactParsed && (
        <div className="space-y-5">
          <section aria-label="Blast radius metrics" className="rounded-lg border border-slate-200 bg-white">
            <div className="grid grid-cols-2 divide-y divide-slate-200 sm:grid-cols-4 sm:divide-x sm:divide-y-0">
              <div className="p-4">
                <p className="text-xs text-slate-500">Risk Level</p>
                <p className={`mt-1 text-xl font-semibold tracking-tight ${riskColorClass(impactParsed.riskLevel)}`}>
                  {impactParsed.riskLevel}
                </p>
              </div>
              <div className="p-4 border-l border-slate-200 sm:border-l-0">
                <p className="text-xs text-slate-500">Direct Dependents</p>
                <p className="mt-1 text-xl font-semibold text-slate-900 tabular-nums">
                  {impactParsed.directCount}
                </p>
              </div>
              <div className="p-4">
                <p className="text-xs text-slate-500">Transitive Dependents</p>
                <p className="mt-1 text-xl font-semibold text-slate-900 tabular-nums">
                  {impactParsed.transitiveCount}
                </p>
              </div>
              <div className="p-4 border-l border-slate-200 sm:border-l-0">
                <p className="text-xs text-slate-500">Affected Tests</p>
                <p className="mt-1 text-xl font-semibold text-slate-900 tabular-nums">
                  {impactParsed.affectedTestsCount}
                </p>
              </div>
            </div>
          </section>

          <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
            <section className="rounded-lg border border-slate-200 bg-white p-5">
              <h3 className="text-sm font-semibold text-slate-900">Direct & Transitive Dependents</h3>
              {impactParsed.directDependents.length === 0 &&
              impactParsed.transitiveDependents.length === 0 ? (
                <p className="mt-3 text-xs text-slate-500">
                  No downstream files import this target directly.
                </p>
              ) : (
                <ul className="mt-3 space-y-1.5 font-mono text-xs text-slate-800">
                  {impactParsed.directDependents.map((dep) => (
                    <li key={`d-${dep}`} className="flex items-center justify-between gap-2 py-1 border-b border-slate-100 last:border-0">
                      <span className="break-all">{dep}</span>
                      <span className="text-[11px] font-sans text-slate-500 shrink-0">direct</span>
                    </li>
                  ))}
                  {impactParsed.transitiveDependents.map((dep) => (
                    <li key={`t-${dep}`} className="flex items-center justify-between gap-2 py-1 border-b border-slate-100 last:border-0 text-slate-600">
                      <span className="break-all">{dep}</span>
                      <span className="text-[11px] font-sans text-slate-400 shrink-0">transitive</span>
                    </li>
                  ))}
                </ul>
              )}
            </section>

            <section className="rounded-lg border border-slate-200 bg-white p-5">
              <h3 className="text-sm font-semibold text-slate-900">Affected Tests & Co-Change Coupling</h3>
              {impactParsed.affectedTests.length === 0 && impactParsed.coChanges.length === 0 ? (
                <p className="mt-3 text-xs text-slate-500">
                  No directly coupled tests or git co-change pairs found.
                </p>
              ) : (
                <div className="mt-3 space-y-4">
                  {impactParsed.affectedTests.length > 0 && (
                    <div>
                      <p className="text-[11px] font-medium uppercase tracking-wider text-slate-500">
                        Recommended Test Files
                      </p>
                      <ul className="mt-1.5 space-y-1 font-mono text-xs text-slate-800">
                        {impactParsed.affectedTests.map((t) => (
                          <li key={t} className="break-all">
                            {t}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}

                  {impactParsed.coChanges.length > 0 && (
                    <div>
                      <p className="text-[11px] font-medium uppercase tracking-wider text-slate-500">
                        Historical Git Co-Changes
                      </p>
                      <ul className="mt-1.5 space-y-1 font-mono text-xs text-slate-700">
                        {impactParsed.coChanges.map((c) => (
                          <li key={c} className="break-all">
                            {c}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                </div>
              )}
            </section>
          </div>

          <section className="rounded-lg border border-slate-200 bg-white">
            <div className="flex items-center justify-between border-b border-slate-200 px-5 py-3">
              <div>
                <h3 className="text-sm font-semibold text-slate-900">Full Impact Report</h3>
                <p className="text-[11px] text-slate-500 tabular-nums">
                  {impactParsed.target} · {impactDuration}ms
                </p>
              </div>
              <CopyButton text={impactRaw} label="Copy report" />
            </div>
            <div className="p-5">
              <pre className="max-h-96 overflow-auto rounded-md border border-slate-200 bg-slate-50 p-4 font-mono text-xs leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                {impactRaw}
              </pre>
            </div>
          </section>
        </div>
      )}

      {tab === 'review' && (
        <section aria-label="Change review output" className="rounded-lg border border-slate-200 bg-white">
          <div className="flex items-center justify-between border-b border-slate-200 px-5 py-3.5">
            <div>
              <h2 className="text-sm font-semibold text-slate-900">Diff Change Review</h2>
              {reviewDuration > 0 && (
                <p className="text-[11px] text-slate-500 tabular-nums">Completed in {reviewDuration}ms</p>
              )}
            </div>
            <CopyButton text={reviewRaw} label="Copy review" />
          </div>
          <div className="p-5">
            {reviewRaw ? (
              <pre className="max-h-[500px] overflow-auto rounded-md border border-slate-200 bg-slate-50 p-4 font-mono text-xs leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                {reviewRaw}
              </pre>
            ) : (
              <p className="py-6 text-center text-xs text-slate-500">
                Run change review to map modified hunks to touched symbols, downstream callers, affected tests, and security warnings.
              </p>
            )}
          </div>
        </section>
      )}

      {tab === 'static' && (
        <section aria-label="Static code analysis output" className="rounded-lg border border-slate-200 bg-white">
          <div className="flex items-center justify-between border-b border-slate-200 px-5 py-3.5">
            <div>
              <h2 className="text-sm font-semibold text-slate-900">Static Code & Complexity Report</h2>
              {analysisDuration > 0 && (
                <p className="text-[11px] text-slate-500 tabular-nums">Completed in {analysisDuration}ms</p>
              )}
            </div>
            <CopyButton text={analysisRaw} label="Copy analysis" />
          </div>
          <div className="p-5">
            {analysisRaw ? (
              <pre className="max-h-[500px] overflow-auto rounded-md border border-slate-200 bg-slate-50 p-4 font-mono text-xs leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                {analysisRaw}
              </pre>
            ) : (
              <p className="py-6 text-center text-xs text-slate-500">
                Select any source file to run RepoQuiver&apos;s security pattern scanner, file summary, and cyclomatic complexity analyzer.
              </p>
            )}
          </div>
        </section>
      )}
    </div>
  );
}
