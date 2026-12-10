import { useState } from 'react';
import { Package } from 'lucide-react';
import { callMcpTool } from '../lib/mcpClient';
import type { ParsedProjectFile } from '../utils/mcpParsers';
import { formatNumber } from '../utils/mcpParsers';
import { CopyButton } from './CopyButton';

interface TaskContextViewProps {
  projectFiles: ParsedProjectFile[];
}

export function TaskContextView({ projectFiles }: TaskContextViewProps) {
  const [task, setTask] = useState('Improve blast-radius impact analysis and PageRank ranking');
  const [anchorFile, setAnchorFile] = useState('');
  const [scope, setScope] = useState('');
  const [maxTokens, setMaxTokens] = useState(6000);
  const [maxFiles, setMaxFiles] = useState(12);
  const [excludeTests, setExcludeTests] = useState(false);

  const [output, setOutput] = useState('');
  const [durationMs, setDurationMs] = useState(0);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');

  async function handleBuild(e: React.FormEvent) {
    e.preventDefault();
    if (!task.trim() && !anchorFile.trim()) {
      setError('Enter a task description or select an anchor file.');
      return;
    }
    setLoading(true);
    setError('');
    try {
      const args: Record<string, unknown> = {
        max_tokens: maxTokens,
        max_files: maxFiles,
        exclude_tests: excludeTests,
      };
      if (task.trim()) args.task = task.trim();
      if (anchorFile.trim()) args.file_path = anchorFile.trim();
      if (scope.trim()) args.scope = scope.trim();

      const res = await callMcpTool('get_task_context', args);
      if (res.isError) {
        setError(res.text);
        setOutput('');
      } else {
        setOutput(res.text);
        setDurationMs(res.durationMs);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to build context pack');
    } finally {
      setLoading(false);
    }
  }

  const approxTokens = output ? Math.ceil(output.length / 4) : 0;

  return (
    <div className="space-y-5">
      <datalist id="context-indexed-files">
        {projectFiles.map((f) => (
          <option key={f.path} value={f.path} />
        ))}
      </datalist>

      <section className="rounded-lg border border-slate-200 bg-white p-5">
        <form onSubmit={handleBuild} className="space-y-4">
          <div>
            <label htmlFor="context-task" className="block text-xs font-medium text-slate-700">
              Engineering task description
            </label>
            <textarea
              id="context-task"
              rows={3}
              value={task}
              onChange={(e) => setTask(e.target.value)}
              placeholder="Describe the bug fix, feature, or refactor you need context for..."
              className="mt-1.5 w-full rounded-md border border-slate-200 bg-slate-50 px-3 py-2 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
            />
          </div>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-4">
            <div className="sm:col-span-2">
              <label htmlFor="context-anchor" className="block text-xs font-medium text-slate-700">
                Anchor file (optional)
              </label>
              <input
                id="context-anchor"
                type="text"
                list="context-indexed-files"
                value={anchorFile}
                onChange={(e) => setAnchorFile(e.target.value)}
                placeholder="e.g. internal/contextpack/contextpack.go"
                className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
              />
            </div>

            <div>
              <label htmlFor="context-scope" className="block text-xs font-medium text-slate-700">
                Directory scope
              </label>
              <input
                id="context-scope"
                type="text"
                value={scope}
                onChange={(e) => setScope(e.target.value)}
                placeholder="e.g. internal/"
                className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
              />
            </div>

            <div>
              <label htmlFor="context-budget" className="block text-xs font-medium text-slate-700">
                Token budget
              </label>
              <select
                id="context-budget"
                value={maxTokens}
                onChange={(e) => setMaxTokens(Number(e.target.value))}
                className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-white px-2.5 text-xs text-slate-800 focus:border-blue-600 focus:outline-none tabular-nums"
              >
                <option value={2000}>2,000 tokens</option>
                <option value={4000}>4,000 tokens</option>
                <option value={6000}>6,000 tokens</option>
                <option value={12000}>12,000 tokens</option>
                <option value={24000}>24,000 tokens</option>
              </select>
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
            <div className="flex flex-wrap items-center gap-5 text-xs text-slate-700">
              <label className="inline-flex items-center gap-2 cursor-pointer">
                <input
                  type="checkbox"
                  checked={excludeTests}
                  onChange={(e) => setExcludeTests(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-slate-300 text-blue-700 focus:ring-blue-600"
                />
                <span>Exclude test files</span>
              </label>

              <label className="inline-flex items-center gap-2">
                <span className="text-slate-600">Max files</span>
                <select
                  aria-label="Maximum files in context pack"
                  value={maxFiles}
                  onChange={(e) => setMaxFiles(Number(e.target.value))}
                  className="h-7 rounded border border-slate-200 bg-white px-2 text-xs text-slate-800 tabular-nums"
                >
                  <option value={6}>6</option>
                  <option value={12}>12</option>
                  <option value={20}>20</option>
                  <option value={30}>30</option>
                </select>
              </label>
            </div>

            <button
              type="submit"
              disabled={loading}
              className="inline-flex h-9 items-center gap-1.5 rounded-md bg-blue-700 px-4 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
            >
              <Package className="h-3.5 w-3.5" />
              <span>{loading ? 'Packing context...' : 'Build context pack'}</span>
            </button>
          </div>
        </form>

        {error && (
          <div role="alert" className="mt-4 rounded-md border border-red-200 bg-red-50 px-3.5 py-2.5 text-xs text-red-700">
            {error}
          </div>
        )}
      </section>

      <section aria-label="Packed task context" className="rounded-lg border border-slate-200 bg-white">
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-200 px-5 py-3.5">
          <div>
            <h2 className="text-sm font-semibold text-slate-900">Packed Context Bundle</h2>
            <p className="text-[11px] text-slate-500 tabular-nums">
              {output
                ? `~${formatNumber(approxTokens)} / ${formatNumber(maxTokens)} tokens · ${formatNumber(output.length)} chars · ${durationMs}ms`
                : 'Graph-expanded, BM25-ranked context ready for any AI coding assistant.'}
            </p>
          </div>
          <CopyButton text={output} label="Copy context" />
        </div>

        <div className="p-5">
          {loading ? (
            <div className="space-y-2.5 animate-pulse">
              <div className="h-4 w-1/3 rounded bg-slate-100" />
              <div className="h-4 w-5/6 rounded bg-slate-100" />
              <div className="h-4 w-2/3 rounded bg-slate-100" />
            </div>
          ) : output ? (
            <pre className="max-h-[540px] overflow-auto rounded-md border border-slate-200 bg-slate-50 p-4 font-mono text-xs leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
              {output}
            </pre>
          ) : (
            <p className="py-10 text-center text-xs text-slate-500">
              Click &ldquo;Build context pack&rdquo; to assemble a token-budgeted bundle of relevant files, symbol signatures, and 1-hop graph neighbors.
            </p>
          )}
        </div>
      </section>
    </div>
  );
}
