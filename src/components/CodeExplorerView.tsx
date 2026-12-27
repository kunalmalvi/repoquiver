import { useEffect, useMemo, useRef, useState } from 'react';
import { ArrowUpRight, FileCode2, History, Search, ShieldAlert } from 'lucide-react';
import { callMcpTool, fetchSourceFile } from '../lib/mcpClient';
import type { SourceFileResponse } from '../lib/mcpClient';
import type { ParsedProjectFile } from '../utils/mcpParsers';
import { formatNumber } from '../utils/mcpParsers';
import { CopyButton } from './CopyButton';

interface CodeExplorerViewProps {
  projectFiles: ParsedProjectFile[];
  graphTotals?: { total: number; shown: number } | null;
  initialFile?: string;
  initialLine?: number;
  onInspectImpact: (filePath: string, symbol?: string) => void;
}

function shortFileLabel(p: string): string {
  const parts = p.split('/');
  return parts.length > 2 ? `${parts[parts.length - 2]}/${parts[parts.length - 1]}` : p;
}

export function CodeExplorerView({
  projectFiles,
  graphTotals = null,
  initialFile = '',
  initialLine,
  onInspectImpact,
}: CodeExplorerViewProps) {
  const [fileFilter, setFileFilter] = useState('');
  const [selectedPath, setSelectedPath] = useState(initialFile);
  const [fileData, setFileData] = useState<SourceFileResponse | null>(null);
  const [loadingFile, setLoadingFile] = useState(false);
  const [fileError, setFileError] = useState('');
  const [activeLine, setActiveLine] = useState<number | null>(null);

  const [inspectorTab, setInspectorTab] = useState<'symbols' | 'analysis' | 'git'>('symbols');
  const [analysisText, setAnalysisText] = useState('');
  const [analysisLoading, setAnalysisLoading] = useState(false);
  const [gitHistoryText, setGitHistoryText] = useState('');
  const [gitLoading, setGitLoading] = useState(false);

  const lineRefs = useRef<Map<number, HTMLDivElement>>(new Map());
  const codeContainerRef = useRef<HTMLDivElement | null>(null);
  // Analysis and history answers for a previously selected file are dropped.
  const analysisRequest = useRef(0);
  const gitRequest = useRef(0);

  const defaultFile = useMemo(() => {
    const ranked = [...projectFiles].sort((a, b) => b.usedBy - a.usedBy || b.symbols - a.symbols);
    return ranked[0]?.path ?? '';
  }, [projectFiles]);

  // A requested file is shown even when it is not listed; never swap in another one.
  useEffect(() => {
    if (initialFile) setSelectedPath(initialFile);
  }, [initialFile, initialLine]);

  useEffect(() => {
    if (!selectedPath && !initialFile && defaultFile) setSelectedPath(defaultFile);
  }, [selectedPath, initialFile, defaultFile]);

  useEffect(() => {
    if (!selectedPath) {
      setFileData(null);
      return;
    }
    let cancelled = false;
    setLoadingFile(true);
    setFileError('');
    setActiveLine(null);
    setFileData(null);
    analysisRequest.current += 1;
    gitRequest.current += 1;
    setAnalysisText('');
    setAnalysisLoading(false);
    setGitHistoryText('');
    setGitLoading(false);
    setInspectorTab('symbols');

    void fetchSourceFile(selectedPath)
      .then((data) => {
        if (!cancelled) setFileData(data);
      })
      .catch((err) => {
        if (!cancelled) {
          setFileError(err instanceof Error ? err.message : 'Failed to load file');
          setFileData(null);
        }
      })
      .finally(() => {
        if (!cancelled) setLoadingFile(false);
      });

    return () => {
      cancelled = true;
    };
  }, [selectedPath]);

  useEffect(() => {
    if (!fileData || !initialLine || initialLine < 1) return;
    if (initialFile && fileData.path !== initialFile) return;
    setActiveLine(initialLine);
    const timer = window.setTimeout(() => {
      const el = lineRefs.current.get(initialLine);
      const container = codeContainerRef.current;
      if (el && container) {
        const targetTop = el.offsetTop - container.clientHeight / 2 + el.clientHeight / 2;
        container.scrollTo({ top: Math.max(0, targetTop), behavior: 'smooth' });
      }
    }, 60);
    return () => window.clearTimeout(timer);
  }, [fileData, initialFile, initialLine]);

  async function loadStaticAnalysis() {
    if (!selectedPath) return;
    setInspectorTab('analysis');
    if (analysisText) return;
    const request = ++analysisRequest.current;
    setAnalysisLoading(true);
    try {
      const res = await callMcpTool('analyze_code', {
        file_path: selectedPath,
        include_patterns: true,
        include_summary: true,
      });
      if (request !== analysisRequest.current) return;
      setAnalysisText(res.text);
    } catch (err) {
      if (request !== analysisRequest.current) return;
      setAnalysisText(err instanceof Error ? err.message : 'Static analysis failed');
    } finally {
      if (request === analysisRequest.current) setAnalysisLoading(false);
    }
  }

  async function loadGitHistory() {
    if (!selectedPath) return;
    setInspectorTab('git');
    if (gitHistoryText) return;
    const request = ++gitRequest.current;
    setGitLoading(true);
    try {
      const res = await callMcpTool('get_file_history', {
        file_path: selectedPath,
        limit: 15,
      });
      if (request !== gitRequest.current) return;
      setGitHistoryText(res.text);
    } catch (err) {
      if (request !== gitRequest.current) return;
      setGitHistoryText(err instanceof Error ? err.message : 'Git history lookup failed');
    } finally {
      if (request === gitRequest.current) setGitLoading(false);
    }
  }

  function jumpToLine(lineNumber: number) {
    setActiveLine(lineNumber);
    const el = lineRefs.current.get(lineNumber);
    const container = codeContainerRef.current;
    if (el && container) {
      const targetTop = el.offsetTop - container.clientHeight / 2 + el.clientHeight / 2;
      container.scrollTo({ top: Math.max(0, targetTop), behavior: 'smooth' });
    }
  }

  const filteredFiles = useMemo(() => {
    const q = fileFilter.trim().toLowerCase();
    const list = q
      ? projectFiles.filter(
          (f) => f.path.toLowerCase().includes(q) || f.language.toLowerCase().includes(q)
        )
      : projectFiles;
    return list;
  }, [projectFiles, fileFilter]);

  const codeLines = useMemo(() => (fileData ? fileData.content.split('\n') : []), [fileData]);
  const graphImports = (fileData?.imports ?? []).slice(0, 6);
  const graphDependents = (fileData?.dependents ?? []).slice(0, 6);
  const maxSideNodes = Math.max(graphImports.length, graphDependents.length, 1);
  const svgHeight = Math.max(150, maxSideNodes * 36 + 24);
  const centerY = svgHeight / 2;

  return (
    <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
      {/* File Tree / Directory List */}
      <aside
        aria-label="Indexed source files"
        className="flex flex-col rounded-lg border border-slate-200 bg-white lg:col-span-4 xl:col-span-3"
      >
        <div className="border-b border-slate-200 p-3.5">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-2.5 h-3.5 w-3.5 text-slate-400" />
            <label htmlFor="explorer-file-filter" className="sr-only">
              Filter indexed files
            </label>
            <input
              id="explorer-file-filter"
              type="text"
              value={fileFilter}
              onChange={(e) => setFileFilter(e.target.value)}
              placeholder={`Filter ${projectFiles.length} files...`}
              className="h-8 w-full rounded-md border border-slate-200 bg-slate-50 pl-8 pr-3 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
            />
          </div>
        </div>

        {graphTotals && graphTotals.shown < graphTotals.total && (
          <p role="status" className="border-b border-amber-200 bg-amber-50 px-3.5 py-2 text-[11px] text-amber-800">
            Listing {formatNumber(graphTotals.shown)} of {formatNumber(graphTotals.total)} indexed files. The
            filter searches only the listed ones.
          </p>
        )}

        <div className="max-h-[720px] divide-y divide-slate-100 overflow-y-auto">
          {filteredFiles.length === 0 ? (
            <p className="px-4 py-8 text-center text-xs text-slate-500">No indexed files match.</p>
          ) : (
            filteredFiles.map((file) => {
              const active = file.path === selectedPath;
              return (
                <button
                  key={file.path}
                  type="button"
                  onClick={() => setSelectedPath(file.path)}
                  className={`block w-full px-3.5 py-2.5 text-left transition-colors ${
                    active ? 'bg-blue-50/80' : 'hover:bg-slate-50'
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span
                      className={`font-mono text-xs truncate ${
                        active ? 'font-semibold text-blue-800' : 'text-slate-800'
                      }`}
                      title={file.path}
                    >
                      {file.path}
                    </span>
                  </div>
                  <div className="mt-0.5 text-[11px] text-slate-500 tabular-nums">
                    {file.language} · {file.symbols} sym · {file.usedBy} refs
                  </div>
                </button>
              );
            })
          )}
        </div>
      </aside>

      {/* Source Viewer + Live Dependency Graph + Symbol Outline */}
      <div className="space-y-5 lg:col-span-8 xl:col-span-9 min-w-0">
        {fileError ? (
          <div role="alert" className="rounded-lg border border-red-200 bg-red-50 p-4 text-xs text-red-700">
            {fileError}
          </div>
        ) : (
          <>
            {/* Live Interactive Dependency Neighborhood */}
            <section
              aria-label="Dependency neighborhood graph"
              className="rounded-lg border border-slate-200 bg-white"
            >
              <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-200 px-5 py-3.5">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <FileCode2 className="h-4 w-4 text-slate-400 shrink-0" />
                    <h2 className="font-mono text-sm font-semibold text-slate-900 truncate">
                      {fileData?.path || selectedPath || 'Select a file'}
                    </h2>
                  </div>
                  {fileData && !fileData.indexed && (
                    <p role="status" className="mt-0.5 text-[11px] text-amber-700">
                      {fileData.language} · {formatNumber(fileData.lineCount)} lines · Not indexed
                      {fileData.contextNote ? `: ${fileData.contextNote}` : ''}
                    </p>
                  )}
                  {fileData && fileData.indexed && (
                    <p className="mt-0.5 text-[11px] text-slate-500 tabular-nums">
                      {fileData.language} · {formatNumber(fileData.lineCount)} lines · ~
                      {formatNumber(fileData.tokens)} tokens · {fileData.symbols.length} symbols ·{' '}
                      {fileData.imports.length} local imports · used by {fileData.dependents.length}
                    </p>
                  )}
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  {selectedPath && (
                    <button
                      type="button"
                      onClick={() => onInspectImpact(selectedPath)}
                      className="inline-flex h-8 items-center gap-1 rounded-md border border-slate-200 bg-white px-2.5 text-xs font-medium text-blue-700 hover:bg-blue-50 whitespace-nowrap"
                    >
                      <span>Blast radius</span>
                      <ArrowUpRight className="h-3.5 w-3.5" />
                    </button>
                  )}
                  <CopyButton text={fileData?.content ?? ''} label="Copy source" />
                </div>
              </div>

              {fileData && (fileData.imports.length > 0 || fileData.dependents.length > 0) ? (
                <div className="px-5 py-3">
                  <div className="mb-1 flex items-center justify-between text-[11px] font-medium text-slate-400">
                    <span>Depends on ({fileData.imports.length})</span>
                    <span>Active module</span>
                    <span>Used by ({fileData.dependents.length})</span>
                  </div>
                  <div className="overflow-x-auto">
                    <svg
                      viewBox={`0 0 760 ${svgHeight}`}
                      className="w-full min-w-[540px]"
                      role="group"
                      aria-label={`Dependency graph for ${fileData.path}`}
                    >
                      {/* Edges from imports to center */}
                      {graphImports.map((imp, idx) => {
                        const y = ((idx + 1) * svgHeight) / (graphImports.length + 1);
                        return (
                          <path
                            key={`edge-in-${imp}`}
                            d={`M 218 ${y} C 260 ${y}, 260 ${centerY}, 292 ${centerY}`}
                            fill="none"
                            stroke="#cbd5e1"
                            strokeWidth="1.5"
                          />
                        );
                      })}
                      {/* Edges from center to dependents */}
                      {graphDependents.map((dep, idx) => {
                        const y = ((idx + 1) * svgHeight) / (graphDependents.length + 1);
                        return (
                          <path
                            key={`edge-out-${dep}`}
                            d={`M 468 ${centerY} C 500 ${centerY}, 500 ${y}, 542 ${y}`}
                            fill="none"
                            stroke="#93c5fd"
                            strokeWidth="1.5"
                          />
                        );
                      })}

                      {/* Left import nodes */}
                      {graphImports.map((imp, idx) => {
                        const y = ((idx + 1) * svgHeight) / (graphImports.length + 1);
                        return (
                          <g
                            key={`node-in-${imp}`}
                            onClick={() => setSelectedPath(imp)}
                            className="cursor-pointer"
                            role="button"
                            tabIndex={0}
                            aria-label={`Open dependency ${imp}`}
                            onKeyDown={(e) => {
                              if (e.key !== 'Enter' && e.key !== ' ') return;
                              e.preventDefault();
                              setSelectedPath(imp);
                            }}
                          >
                            <rect
                              x={8}
                              y={y - 13}
                              width={210}
                              height={26}
                              rx={6}
                              fill="#f8fafc"
                              stroke="#cbd5e1"
                            />
                            <text
                              x={18}
                              y={y + 4}
                              fontSize="11"
                              fontFamily="JetBrains Mono, monospace"
                              fill="#334155"
                            >
                              {shortFileLabel(imp).slice(0, 26)}
                            </text>
                          </g>
                        );
                      })}

                      {/* Center active file node */}
                      <g>
                        <rect
                          x={292}
                          y={centerY - 17}
                          width={176}
                          height={34}
                          rx={6}
                          fill="#0f172a"
                        />
                        <text
                          x={380}
                          y={centerY + 4}
                          textAnchor="middle"
                          fontSize="11"
                          fontWeight="600"
                          fontFamily="JetBrains Mono, monospace"
                          fill="#ffffff"
                        >
                          {shortFileLabel(fileData.path).slice(0, 22)}
                        </text>
                      </g>

                      {/* Right dependent nodes */}
                      {graphDependents.map((dep, idx) => {
                        const y = ((idx + 1) * svgHeight) / (graphDependents.length + 1);
                        return (
                          <g
                            key={`node-out-${dep}`}
                            onClick={() => setSelectedPath(dep)}
                            className="cursor-pointer"
                            role="button"
                            tabIndex={0}
                            aria-label={`Open dependent ${dep}`}
                            onKeyDown={(e) => {
                              if (e.key !== 'Enter' && e.key !== ' ') return;
                              e.preventDefault();
                              setSelectedPath(dep);
                            }}
                          >
                            <rect
                              x={542}
                              y={y - 13}
                              width={210}
                              height={26}
                              rx={6}
                              fill="#eff6ff"
                              stroke="#93c5fd"
                            />
                            <text
                              x={552}
                              y={y + 4}
                              fontSize="11"
                              fontFamily="JetBrains Mono, monospace"
                              fill="#1e40af"
                            >
                              {shortFileLabel(dep).slice(0, 26)}
                            </text>
                          </g>
                        );
                      })}
                    </svg>
                  </div>
                </div>
              ) : (
                <div className="px-5 py-3 text-xs text-slate-500">
                  {loadingFile
                    ? 'Loading dependency neighborhood...'
                    : fileData && !fileData.indexed
                      ? 'This file is not indexed, so its dependencies are unknown.'
                      : 'No local import connections detected for this standalone file.'}
                </div>
              )}
            </section>

            {/* Source Code + Symbol Outline Split */}
            <div className="grid grid-cols-1 gap-5 xl:grid-cols-12">
              <section
                aria-label="Source code viewer"
                className="rounded-lg border border-slate-200 bg-white xl:col-span-8 min-w-0"
              >
                <div className="border-b border-slate-200 px-4 py-2.5 text-xs font-medium text-slate-700">
                  Source Code
                </div>
                {loadingFile ? (
                  <div className="space-y-2 p-5 animate-pulse">
                    <div className="h-3.5 w-2/3 rounded bg-slate-100" />
                    <div className="h-3.5 w-4/5 rounded bg-slate-100" />
                    <div className="h-3.5 w-1/2 rounded bg-slate-100" />
                  </div>
                ) : (
                  <div
                    ref={codeContainerRef}
                    className="relative max-h-[540px] overflow-auto bg-slate-50/70 font-mono text-xs leading-relaxed"
                  >
                    {codeLines.map((line, idx) => {
                      const lineNum = idx + 1;
                      const isHighlighted = activeLine === lineNum;
                      return (
                        <div
                          key={lineNum}
                          ref={(node) => {
                            if (node) lineRefs.current.set(lineNum, node);
                            else lineRefs.current.delete(lineNum);
                          }}
                          className={`flex px-3 py-0.5 ${
                            isHighlighted ? 'bg-blue-100/80 text-slate-950' : 'hover:bg-slate-100/80'
                          }`}
                        >
                          <span className="w-10 shrink-0 select-none pr-3 text-right text-slate-400 tabular-nums">
                            {lineNum}
                          </span>
                          <span className="whitespace-pre text-slate-800">{line || ' '}</span>
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>

              <section
                aria-label="Symbol outline and analysis"
                className="flex flex-col rounded-lg border border-slate-200 bg-white xl:col-span-4 min-w-0"
              >
                <div className="flex items-center justify-between border-b border-slate-200 px-3.5 py-2">
                  <div className="inline-flex rounded-md border border-slate-200 bg-slate-50 p-0.5">
                    <button
                      type="button"
                      onClick={() => setInspectorTab('symbols')}
                      className={`rounded px-2 py-1 text-[11px] font-medium ${
                        inspectorTab === 'symbols'
                          ? 'bg-white text-slate-900 shadow-2xs'
                          : 'text-slate-500 hover:text-slate-800'
                      }`}
                    >
                      Symbols ({fileData?.symbols.length ?? 0})
                    </button>
                    <button
                      type="button"
                      onClick={() => void loadStaticAnalysis()}
                      className={`inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] font-medium ${
                        inspectorTab === 'analysis'
                          ? 'bg-white text-slate-900 shadow-2xs'
                          : 'text-slate-500 hover:text-slate-800'
                      }`}
                    >
                      <ShieldAlert className="h-3 w-3" />
                      <span>Analysis</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => void loadGitHistory()}
                      className={`inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] font-medium ${
                        inspectorTab === 'git'
                          ? 'bg-white text-slate-900 shadow-2xs'
                          : 'text-slate-500 hover:text-slate-800'
                      }`}
                    >
                      <History className="h-3 w-3" />
                      <span>Git</span>
                    </button>
                  </div>
                </div>

                <div className="max-h-[540px] flex-1 overflow-y-auto">
                  {inspectorTab === 'symbols' ? (
                    fileData && fileData.symbols.length > 0 ? (
                      <div className="divide-y divide-slate-100">
                        {fileData.symbols.map((sym) => (
                          <button
                            key={`${sym.qualifiedName}-${sym.line}`}
                            type="button"
                            onClick={() => jumpToLine(sym.line)}
                            className={`block w-full px-3.5 py-2.5 text-left transition-colors ${
                              activeLine === sym.line ? 'bg-blue-50' : 'hover:bg-slate-50'
                            }`}
                          >
                            <div className="flex items-baseline justify-between gap-2">
                              <span className="font-mono text-xs font-medium text-slate-900 truncate">
                                {sym.qualifiedName}
                              </span>
                              <span className="font-mono text-[11px] text-slate-400 tabular-nums shrink-0">
                                L{sym.line}
                              </span>
                            </div>
                            <div className="mt-0.5 text-[11px] text-slate-500">
                              {sym.kind}
                              {sym.exported ? ' · exported' : ''}
                            </div>
                          </button>
                        ))}
                      </div>
                    ) : (
                      <p className="px-4 py-8 text-center text-xs text-slate-500">
                        {fileData && !fileData.indexed
                          ? 'This file is not indexed, so its symbols are unknown.'
                          : 'No symbols extracted for this file.'}
                      </p>
                    )
                  ) : inspectorTab === 'analysis' ? (
                    analysisLoading ? (
                      <p className="px-4 py-8 text-center text-xs text-slate-500">
                        Running static complexity and security checks...
                      </p>
                    ) : (
                      <pre className="p-3.5 font-mono text-[11px] leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                        {analysisText || 'Click Analysis to inspect this file.'}
                      </pre>
                    )
                  ) : gitLoading ? (
                    <p className="px-4 py-8 text-center text-xs text-slate-500">
                      Loading Git commit history...
                    </p>
                  ) : (
                    <pre className="p-3.5 font-mono text-[11px] leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                      {gitHistoryText || 'Click Git to inspect commit history for this file.'}
                    </pre>
                  )}
                </div>
              </section>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
