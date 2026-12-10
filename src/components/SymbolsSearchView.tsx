import { useEffect, useState } from 'react';
import { ArrowUpRight, GitBranch, Search } from 'lucide-react';
import { callMcpTool } from '../lib/mcpClient';
import { parseSymbolMatches } from '../utils/mcpParsers';
import type { ParsedSymbolMatch } from '../utils/mcpParsers';
import { CopyButton } from './CopyButton';

type SearchMode = 'symbols' | 'references' | 'code';

interface SymbolsSearchViewProps {
  workspaceKey: string;
  initialMode?: SearchMode;
  initialReferenceSymbol?: string;
  initialReferenceFile?: string;
  onInspectImpact: (filePath: string, symbol?: string) => void;
  onOpenFile: (filePath: string) => void;
}

export function SymbolsSearchView({
  workspaceKey,
  initialMode = 'symbols',
  initialReferenceSymbol = '',
  initialReferenceFile = '',
  onInspectImpact,
  onOpenFile,
}: SymbolsSearchViewProps) {
  const [mode, setMode] = useState<SearchMode>(initialMode);

  // Symbol search state — defaults dynamically without hardcoded project-specific names
  const [symbolQuery, setSymbolQuery] = useState('');
  const [symbolKind, setSymbolKind] = useState('');
  const [symbolLang, setSymbolLang] = useState('');
  const [exportedOnly, setExportedOnly] = useState(true);
  const [includeBody, setIncludeBody] = useState(false);
  const [symbolResults, setSymbolResults] = useState<ParsedSymbolMatch[]>([]);
  const [symbolRaw, setSymbolRaw] = useState('');
  const [symbolMeta, setSymbolMeta] = useState('');

  // References state
  const [refSymbol, setRefSymbol] = useState(initialReferenceSymbol);
  const [refFile, setRefFile] = useState(initialReferenceFile);
  const [refIncludeTests, setRefIncludeTests] = useState(true);
  const [refOutput, setRefOutput] = useState('');
  const [refMeta, setRefMeta] = useState('');

  // Code search state
  const [codeQuery, setCodeQuery] = useState('');
  const [codeScope, setCodeScope] = useState('');
  const [codeLang, setCodeLang] = useState('');
  const [codeExclude, setCodeExclude] = useState('');
  const [codeRegex, setCodeRegex] = useState(false);
  const [codeOutput, setCodeOutput] = useState('');
  const [codeMeta, setCodeMeta] = useState('');

  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');

  async function runSymbolSearch(queryOverride?: string) {
    const q = (queryOverride ?? symbolQuery).trim();
    if (!q) {
      setError('Enter a symbol name or substring to search.');
      return;
    }
    setLoading(true);
    setError('');
    try {
      const args: Record<string, unknown> = {
        query: q,
        exported_only: exportedOnly,
        include_body: includeBody,
        limit: 30,
      };
      if (symbolKind) args.kind = symbolKind;
      if (symbolLang.trim()) args.language = symbolLang.trim();

      const res = await callMcpTool('find_symbol', args);
      if (res.isError) {
        setError(res.text);
        setSymbolResults([]);
        setSymbolRaw('');
      } else {
        setSymbolRaw(res.text);
        setSymbolResults(parseSymbolMatches(res.text));
        setSymbolMeta(`Completed in ${res.durationMs}ms`);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Symbol search failed');
    } finally {
      setLoading(false);
    }
  }

  async function runFindReferences(symOverride?: string, fileOverride?: string) {
    const sym = (symOverride ?? refSymbol).trim();
    const fp = (fileOverride ?? refFile).trim();
    if (!sym) {
      setError('Enter a symbol name to locate references.');
      return;
    }
    setLoading(true);
    setError('');
    try {
      const args: Record<string, unknown> = {
        symbol: sym,
        include_tests: refIncludeTests,
        limit: 80,
      };
      if (fp) args.file_path = fp;
      const res = await callMcpTool('find_references', args);
      if (res.isError) {
        setError(res.text);
        setRefOutput('');
      } else {
        setRefOutput(res.text);
        setRefMeta(`Completed in ${res.durationMs}ms`);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Reference search failed');
    } finally {
      setLoading(false);
    }
  }

  async function runCodeSearch(queryOverride?: string) {
    const q = (queryOverride ?? codeQuery).trim();
    if (!q) {
      setError('Enter a search query or regex pattern.');
      return;
    }
    setLoading(true);
    setError('');
    try {
      const args: Record<string, unknown> = {
        query: q,
        regex: codeRegex,
        limit: 20,
      };
      if (codeScope.trim()) args.scope = codeScope.trim();
      if (codeLang.trim()) args.language = codeLang.trim();
      if (codeExclude.trim()) args.exclude = codeExclude.trim();

      const res = await callMcpTool('search_codebase', args);
      if (res.isError) {
        setError(res.text);
        setCodeOutput('');
      } else {
        setCodeOutput(res.text);
        setCodeMeta(`Completed in ${res.durationMs}ms`);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Code search failed');
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    if (initialReferenceSymbol) {
      setMode('references');
      setRefSymbol(initialReferenceSymbol);
      setRefFile(initialReferenceFile);
      void runFindReferences(initialReferenceSymbol, initialReferenceFile);
    } else {
      // Load real exported symbols from the active repository automatically
      setSymbolQuery('New');
      void runSymbolSearch('New');
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [workspaceKey, initialReferenceSymbol, initialReferenceFile]);

  function handleJumpToReferences(sym: ParsedSymbolMatch) {
    setMode('references');
    setRefSymbol(sym.name);
    setRefFile(sym.filePath);
    void runFindReferences(sym.name, sym.filePath);
  }

  return (
    <div className="space-y-5">
      {/* Mode Switcher */}
      <div
        role="tablist"
        aria-label="Search modes"
        className="inline-flex rounded-lg border border-slate-200 bg-white p-1"
      >
        {(
          [
            { id: 'symbols', label: 'Symbol Definitions' },
            { id: 'references', label: 'Find References' },
            { id: 'code', label: 'Codebase Search' },
          ] as const
        ).map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            aria-selected={mode === tab.id}
            onClick={() => {
              setMode(tab.id);
              setError('');
            }}
            className={`rounded-md px-3.5 py-1.5 text-xs font-medium transition-colors whitespace-nowrap ${
              mode === tab.id
                ? 'bg-slate-900 text-white'
                : 'text-slate-600 hover:bg-slate-50 hover:text-slate-900'
            }`}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {/* Controls Surface */}
      <section className="rounded-lg border border-slate-200 bg-white p-5">
        {mode === 'symbols' && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void runSymbolSearch();
            }}
            className="space-y-4"
          >
            <div className="flex flex-col gap-3 sm:flex-row">
              <div className="flex-1">
                <label htmlFor="symbol-query" className="block text-xs font-medium text-slate-700">
                  Symbol query
                </label>
                <input
                  id="symbol-query"
                  type="text"
                  value={symbolQuery}
                  onChange={(e) => setSymbolQuery(e.target.value)}
                  placeholder="e.g. FindSymbols, RankFiles, Indexer"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>

              <div className="sm:w-40">
                <label htmlFor="symbol-kind" className="block text-xs font-medium text-slate-700">
                  Kind
                </label>
                <select
                  id="symbol-kind"
                  value={symbolKind}
                  onChange={(e) => setSymbolKind(e.target.value)}
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-white px-2.5 text-xs text-slate-800 focus:border-blue-600 focus:outline-none"
                >
                  <option value="">All kinds</option>
                  <option value="function">function</option>
                  <option value="method">method</option>
                  <option value="struct">struct</option>
                  <option value="interface">interface</option>
                  <option value="class">class</option>
                  <option value="type">type</option>
                </select>
              </div>

              <div className="sm:w-36">
                <label htmlFor="symbol-lang" className="block text-xs font-medium text-slate-700">
                  Language
                </label>
                <input
                  id="symbol-lang"
                  type="text"
                  value={symbolLang}
                  onChange={(e) => setSymbolLang(e.target.value)}
                  placeholder="go, ts, py..."
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
              <div className="flex flex-wrap items-center gap-5 text-xs text-slate-700">
                <label className="inline-flex items-center gap-2 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={exportedOnly}
                    onChange={(e) => setExportedOnly(e.target.checked)}
                    className="h-3.5 w-3.5 rounded border-slate-300 text-blue-700 focus:ring-blue-600"
                  />
                  <span>Exported symbols only</span>
                </label>
                <label className="inline-flex items-center gap-2 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={includeBody}
                    onChange={(e) => setIncludeBody(e.target.checked)}
                    className="h-3.5 w-3.5 rounded border-slate-300 text-blue-700 focus:ring-blue-600"
                  />
                  <span>Include implementation body</span>
                </label>
              </div>

              <button
                type="submit"
                disabled={loading}
                className="inline-flex h-9 items-center gap-1.5 rounded-md bg-blue-700 px-4 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
              >
                <Search className="h-3.5 w-3.5" />
                <span>{loading ? 'Searching...' : 'Search symbols'}</span>
              </button>
            </div>
          </form>
        )}

        {mode === 'references' && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void runFindReferences();
            }}
            className="space-y-4"
          >
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div>
                <label htmlFor="ref-symbol" className="block text-xs font-medium text-slate-700">
                  Symbol name
                </label>
                <input
                  id="ref-symbol"
                  type="text"
                  value={refSymbol}
                  onChange={(e) => setRefSymbol(e.target.value)}
                  placeholder="e.g. RankFiles or Indexer.FindSymbols"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>

              <div>
                <label htmlFor="ref-file" className="block text-xs font-medium text-slate-700">
                  Disambiguating file path (optional)
                </label>
                <input
                  id="ref-file"
                  type="text"
                  value={refFile}
                  onChange={(e) => setRefFile(e.target.value)}
                  placeholder="e.g. internal/graph/graph.go"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
              <label className="inline-flex items-center gap-2 text-xs text-slate-700 cursor-pointer">
                <input
                  type="checkbox"
                  checked={refIncludeTests}
                  onChange={(e) => setRefIncludeTests(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-slate-300 text-blue-700 focus:ring-blue-600"
                />
                <span>Include test usages</span>
              </label>

              <button
                type="submit"
                disabled={loading}
                className="inline-flex h-9 items-center gap-1.5 rounded-md bg-blue-700 px-4 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
              >
                <GitBranch className="h-3.5 w-3.5" />
                <span>{loading ? 'Locating...' : 'Find references'}</span>
              </button>
            </div>
          </form>
        )}

        {mode === 'code' && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void runCodeSearch();
            }}
            className="space-y-4"
          >
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-4">
              <div className="sm:col-span-2">
                <label htmlFor="code-query" className="block text-xs font-medium text-slate-700">
                  Query (BM25 ranked or regex)
                </label>
                <input
                  id="code-query"
                  type="text"
                  value={codeQuery}
                  onChange={(e) => setCodeQuery(e.target.value)}
                  placeholder="e.g. PageRank or func.*Impact"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>

              <div>
                <label htmlFor="code-scope" className="block text-xs font-medium text-slate-700">
                  Scope
                </label>
                <input
                  id="code-scope"
                  type="text"
                  value={codeScope}
                  onChange={(e) => setCodeScope(e.target.value)}
                  placeholder="internal/indexer"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>

              <div>
                <label htmlFor="code-lang" className="block text-xs font-medium text-slate-700">
                  Language / Exclude
                </label>
                <div className="mt-1.5 flex gap-2">
                  <input
                    id="code-lang"
                    type="text"
                    value={codeLang}
                    onChange={(e) => setCodeLang(e.target.value)}
                    placeholder="go"
                    aria-label="Language filter"
                    className="h-9 w-1/2 rounded-md border border-slate-200 bg-slate-50 px-2.5 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                  />
                  <input
                    type="text"
                    value={codeExclude}
                    onChange={(e) => setCodeExclude(e.target.value)}
                    placeholder="*_test.go"
                    aria-label="Exclude glob pattern"
                    className="h-9 w-1/2 rounded-md border border-slate-200 bg-slate-50 px-2.5 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                  />
                </div>
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
              <label className="inline-flex items-center gap-2 text-xs text-slate-700 cursor-pointer">
                <input
                  type="checkbox"
                  checked={codeRegex}
                  onChange={(e) => setCodeRegex(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-slate-300 text-blue-700 focus:ring-blue-600"
                />
                <span>Use regular expression (RE2)</span>
              </label>

              <button
                type="submit"
                disabled={loading}
                className="inline-flex h-9 items-center gap-1.5 rounded-md bg-blue-700 px-4 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
              >
                <Search className="h-3.5 w-3.5" />
                <span>{loading ? 'Searching...' : 'Search code'}</span>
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

      {/* Results Surface */}
      {mode === 'symbols' && (
        <section aria-label="Symbol search results" className="rounded-lg border border-slate-200 bg-white">
          <div className="flex items-center justify-between border-b border-slate-200 px-5 py-3.5">
            <div>
              <h2 className="text-sm font-semibold text-slate-900">
                Symbol Definitions
                {symbolResults.length > 0 && (
                  <span className="ml-2 font-mono text-xs font-normal text-slate-500 tabular-nums">
                    {symbolResults.length} match{symbolResults.length === 1 ? '' : 'es'}
                  </span>
                )}
              </h2>
              {symbolMeta && <p className="text-[11px] text-slate-500 tabular-nums">{symbolMeta}</p>}
            </div>
            <CopyButton text={symbolRaw} label="Copy output" />
          </div>

          {loading ? (
            <div className="space-y-3 p-5 animate-pulse">
              <div className="h-10 rounded bg-slate-100" />
              <div className="h-10 rounded bg-slate-100" />
              <div className="h-10 rounded bg-slate-100" />
            </div>
          ) : symbolResults.length > 0 ? (
            <div className="divide-y divide-slate-200">
              {symbolResults.map((sym) => (
                <div key={`${sym.filePath}:${sym.lineRange}:${sym.name}`} className="px-5 py-4 hover:bg-slate-50/70">
                  <div className="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
                        <span className="font-mono text-sm font-semibold text-slate-900 break-all">
                          {sym.name}
                        </span>
                        <span className="text-xs text-slate-500">
                          {sym.kind}
                          {sym.exported ? ' · exported' : ''}
                        </span>
                      </div>
                      <p className="mt-0.5 font-mono text-xs text-slate-500 break-all">
                        {sym.filePath}:{sym.lineRange}
                      </p>
                    </div>

                    <div className="flex items-center gap-3 shrink-0">
                      <button
                        type="button"
                        onClick={() => onOpenFile(sym.filePath)}
                        className="text-xs font-medium text-slate-700 hover:text-blue-700 whitespace-nowrap"
                        aria-label={`Open source file ${sym.filePath}`}
                      >
                        Source
                      </button>
                      <button
                        type="button"
                        onClick={() => handleJumpToReferences(sym)}
                        className="text-xs font-medium text-slate-700 hover:text-blue-700 whitespace-nowrap"
                        aria-label={`Find references for ${sym.name}`}
                      >
                        References
                      </button>
                      <button
                        type="button"
                        onClick={() => onInspectImpact(sym.filePath, sym.name)}
                        className="inline-flex items-center gap-1 text-xs font-medium text-blue-700 hover:text-blue-900 whitespace-nowrap"
                        aria-label={`Analyze impact for ${sym.name}`}
                      >
                        <span>Impact</span>
                        <ArrowUpRight className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>

                  {sym.signature && (
                    <pre className="mt-2.5 overflow-x-auto rounded border border-slate-200 bg-slate-50 px-3 py-2 font-mono text-xs text-slate-800">
                      {sym.signature}
                    </pre>
                  )}
                  {sym.doc && <p className="mt-2 text-xs text-slate-600">{sym.doc}</p>}
                  {sym.body && (
                    <pre className="mt-2.5 max-h-64 overflow-auto rounded border border-slate-200 bg-slate-900 p-3 font-mono text-xs leading-relaxed text-slate-100">
                      {sym.body}
                    </pre>
                  )}
                </div>
              ))}
            </div>
          ) : (
            <div className="px-5 py-10 text-center text-xs text-slate-500">
              {symbolRaw || 'Enter a symbol name above to search indexed definitions.'}
            </div>
          )}
        </section>
      )}

      {mode === 'references' && (
        <section aria-label="Reference search results" className="rounded-lg border border-slate-200 bg-white">
          <div className="flex items-center justify-between border-b border-slate-200 px-5 py-3.5">
            <div>
              <h2 className="text-sm font-semibold text-slate-900">Definitions, Callers & Test Usages</h2>
              {refMeta && <p className="text-[11px] text-slate-500 tabular-nums">{refMeta}</p>}
            </div>
            <CopyButton text={refOutput} label="Copy references" />
          </div>
          <div className="p-5">
            {loading ? (
              <div className="space-y-2 animate-pulse">
                <div className="h-4 w-1/3 rounded bg-slate-100" />
                <div className="h-4 w-2/3 rounded bg-slate-100" />
              </div>
            ) : refOutput ? (
              <pre className="max-h-[480px] overflow-auto rounded-md border border-slate-200 bg-slate-50 p-4 font-mono text-xs leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                {refOutput}
              </pre>
            ) : (
              <p className="py-6 text-center text-xs text-slate-500">
                Run Find References to inspect every caller and test site for a symbol.
              </p>
            )}
          </div>
        </section>
      )}

      {mode === 'code' && (
        <section aria-label="Code search results" className="rounded-lg border border-slate-200 bg-white">
          <div className="flex items-center justify-between border-b border-slate-200 px-5 py-3.5">
            <div>
              <h2 className="text-sm font-semibold text-slate-900">Codebase Search Matches</h2>
              {codeMeta && <p className="text-[11px] text-slate-500 tabular-nums">{codeMeta}</p>}
            </div>
            <CopyButton text={codeOutput} label="Copy matches" />
          </div>
          <div className="p-5">
            {loading ? (
              <div className="space-y-2 animate-pulse">
                <div className="h-4 w-1/2 rounded bg-slate-100" />
                <div className="h-4 w-3/4 rounded bg-slate-100" />
              </div>
            ) : codeOutput ? (
              <pre className="max-h-[480px] overflow-auto rounded-md border border-slate-200 bg-slate-50 p-4 font-mono text-xs leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                {codeOutput}
              </pre>
            ) : (
              <p className="py-6 text-center text-xs text-slate-500">
                Search across all indexed source files using BM25 ranking or regular expressions.
              </p>
            )}
          </div>
        </section>
      )}
    </div>
  );
}
