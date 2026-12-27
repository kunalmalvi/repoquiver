import { useEffect, useMemo, useRef, useState } from 'react';
import { Play, Search } from 'lucide-react';
import { callMcpTool } from '../lib/mcpClient';
import type { McpToolDefinition } from '../lib/mcpClient';
import { booleanDefault, coerceToolArguments, getToolCategory } from '../utils/mcpParsers';
import { CopyButton } from './CopyButton';

interface ToolCatalogViewProps {
  tools: McpToolDefinition[];
  /** A tool picked elsewhere, e.g. in the command palette. */
  target?: { name: string; seq: number } | null;
}

export function ToolCatalogView({ tools, target = null }: ToolCatalogViewProps) {
  const [filterText, setFilterText] = useState('');
  const [selectedCategory, setSelectedCategory] = useState('All');
  const [selectedName, setSelectedName] = useState<string>(
    target?.name ?? tools[0]?.name ?? 'get_repo_map'
  );
  const [formValues, setFormValues] = useState<Record<string, string | boolean>>({});
  const [output, setOutput] = useState('');
  const [isToolError, setIsToolError] = useState(false);
  const [durationMs, setDurationMs] = useState<number | null>(null);
  const [validationError, setValidationError] = useState('');
  const [running, setRunning] = useState(false);
  // A response is shown only while the tool that was run is still selected.
  const runRequest = useRef(0);

  const categories = useMemo(() => {
    const set = new Set<string>(['All']);
    for (const t of tools) {
      set.add(getToolCategory(t.name));
    }
    return Array.from(set);
  }, [tools]);

  const filteredTools = useMemo(() => {
    const q = filterText.trim().toLowerCase();
    return tools.filter((tool) => {
      const cat = getToolCategory(tool.name);
      if (selectedCategory !== 'All' && cat !== selectedCategory) return false;
      if (!q) return true;
      return (
        tool.name.toLowerCase().includes(q) ||
        (tool.description ?? '').toLowerCase().includes(q) ||
        cat.toLowerCase().includes(q)
      );
    });
  }, [tools, filterText, selectedCategory]);

  const activeTool = useMemo(
    () => tools.find((t) => t.name === selectedName) ?? filteredTools[0] ?? tools[0] ?? null,
    [tools, filteredTools, selectedName]
  );

  function selectTool(name: string) {
    runRequest.current += 1;
    setRunning(false);
    setSelectedName(name);
    setFormValues({});
    setValidationError('');
    setOutput('');
    setIsToolError(false);
    setDurationMs(null);
  }

  useEffect(() => {
    if (!target) return;
    setFilterText('');
    setSelectedCategory('All');
    selectTool(target.name);
  }, [target]);

  async function handleExecute(e: React.FormEvent) {
    e.preventDefault();
    if (!activeTool) return;

    const { args, missingRequired } = coerceToolArguments(activeTool, formValues);
    if (missingRequired.length > 0) {
      setValidationError(`Required parameter missing: ${missingRequired.join(', ')}`);
      return;
    }

    setValidationError('');
    setRunning(true);
    setIsToolError(false);
    const request = ++runRequest.current;
    try {
      const res = await callMcpTool(activeTool.name, args);
      if (request !== runRequest.current) return;
      setOutput(res.text);
      setIsToolError(res.isError);
      setDurationMs(res.durationMs);
    } catch (err) {
      if (request !== runRequest.current) return;
      setIsToolError(true);
      setOutput(err instanceof Error ? err.message : 'Tool execution failed');
    } finally {
      if (request === runRequest.current) setRunning(false);
    }
  }

  const schemaProps = Object.entries(activeTool?.inputSchema?.properties ?? {});
  const requiredSet = new Set(activeTool?.inputSchema?.required ?? []);

  return (
    <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
      {/* Left Tool Directory */}
      <aside
        aria-label="MCP tool directory"
        className="flex flex-col rounded-lg border border-slate-200 bg-white lg:col-span-5 xl:col-span-4"
      >
        <div className="space-y-2.5 border-b border-slate-200 p-4">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-2.5 h-3.5 w-3.5 text-slate-400" />
            <label htmlFor="tool-filter" className="sr-only">
              Filter MCP tools
            </label>
            <input
              id="tool-filter"
              type="text"
              value={filterText}
              onChange={(e) => setFilterText(e.target.value)}
              placeholder={`Filter ${tools.length} live MCP tools...`}
              className="h-8 w-full rounded-md border border-slate-200 bg-slate-50 pl-8 pr-3 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
            />
          </div>

          <label htmlFor="tool-category" className="sr-only">
            Filter by category
          </label>
          <select
            id="tool-category"
            value={selectedCategory}
            onChange={(e) => setSelectedCategory(e.target.value)}
            className="h-8 w-full rounded-md border border-slate-200 bg-white px-2.5 text-xs text-slate-700 focus:border-blue-600 focus:outline-none"
          >
            {categories.map((cat) => (
              <option key={cat} value={cat}>
                {cat === 'All' ? `All categories (${tools.length})` : cat}
              </option>
            ))}
          </select>
        </div>

        <div className="max-h-[560px] divide-y divide-slate-100 overflow-y-auto">
          {filteredTools.length === 0 ? (
            <p className="px-4 py-8 text-center text-xs text-slate-500">
              No MCP tools match your filter.
            </p>
          ) : (
            filteredTools.map((tool) => {
              const isSelected = activeTool?.name === tool.name;
              return (
                <button
                  key={tool.name}
                  type="button"
                  onClick={() => selectTool(tool.name)}
                  className={`block w-full px-4 py-3 text-left transition-colors ${
                    isSelected ? 'bg-blue-50/70' : 'hover:bg-slate-50'
                  }`}
                >
                  <div className="flex items-baseline justify-between gap-2">
                    <span
                      className={`font-mono text-xs font-semibold break-all ${
                        isSelected ? 'text-blue-800' : 'text-slate-900'
                      }`}
                    >
                      {tool.name}
                    </span>
                    <span className="text-[11px] text-slate-400 shrink-0">
                      {getToolCategory(tool.name)}
                    </span>
                  </div>
                  {tool.description && (
                    <p className="mt-1 line-clamp-2 text-[11px] leading-snug text-slate-500">
                      {tool.description}
                    </p>
                  )}
                </button>
              );
            })
          )}
        </div>
      </aside>

      {/* Right Tool Runner */}
      <section
        aria-label="MCP tool runner"
        className="flex flex-col rounded-lg border border-slate-200 bg-white lg:col-span-7 xl:col-span-8"
      >
        {activeTool ? (
          <>
            <div className="border-b border-slate-200 px-5 py-4">
              <div className="flex flex-wrap items-baseline justify-between gap-2">
                <h2 className="font-mono text-base font-semibold text-slate-900">
                  {activeTool.name}
                </h2>
                <span className="text-xs text-slate-500">{getToolCategory(activeTool.name)}</span>
              </div>
              {activeTool.description && (
                <p className="mt-1 text-xs leading-relaxed text-slate-600">
                  {activeTool.description}
                </p>
              )}
            </div>

            <form onSubmit={handleExecute} className="space-y-4 border-b border-slate-200 p-5">
              {schemaProps.length === 0 ? (
                <p className="text-xs text-slate-500">
                  This tool takes no input parameters. Click Run tool to invoke it live.
                </p>
              ) : (
                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                  {schemaProps.map(([propName, propSchema]) => {
                    const isRequired = requiredSet.has(propName);
                    const propType = propSchema.type ?? 'string';
                    const inputId = `tool-param-${activeTool.name}-${propName}`;

                    if (propType === 'boolean') {
                      const value = formValues[propName];
                      const checked = typeof value === 'boolean' ? value : booleanDefault(propSchema);
                      return (
                        <div key={propName} className="sm:col-span-2">
                          <label htmlFor={inputId} className="inline-flex items-start gap-2.5 cursor-pointer">
                            <input
                              id={inputId}
                              type="checkbox"
                              checked={checked}
                              onChange={(e) =>
                                setFormValues((prev) => ({ ...prev, [propName]: e.target.checked }))
                              }
                              className="mt-0.5 h-3.5 w-3.5 rounded border-slate-300 text-blue-700 focus:ring-blue-600"
                            />
                            <span className="text-xs">
                              <span className="font-mono font-medium text-slate-900">{propName}</span>
                              {propSchema.description && (
                                <span className="block text-[11px] text-slate-500">
                                  {propSchema.description}
                                </span>
                              )}
                            </span>
                          </label>
                        </div>
                      );
                    }

                    if (Array.isArray(propSchema.enum) && propSchema.enum.length > 0) {
                      return (
                        <div key={propName}>
                          <label htmlFor={inputId} className="block text-xs font-medium text-slate-800">
                            <span className="font-mono">{propName}</span>
                            {isRequired && <span className="ml-1 text-red-600">*</span>}
                          </label>
                          <select
                            id={inputId}
                            value={String(formValues[propName] ?? '')}
                            onChange={(e) =>
                              setFormValues((prev) => ({ ...prev, [propName]: e.target.value }))
                            }
                            className="mt-1 h-9 w-full rounded-md border border-slate-200 bg-white px-2.5 text-xs text-slate-800 focus:border-blue-600 focus:outline-none"
                          >
                            <option value="">Default</option>
                            {propSchema.enum.map((opt) => (
                              <option key={opt} value={opt}>
                                {opt}
                              </option>
                            ))}
                          </select>
                          {propSchema.description && (
                            <p className="mt-1 text-[11px] text-slate-500">{propSchema.description}</p>
                          )}
                        </div>
                      );
                    }

                    return (
                      <div key={propName}>
                        <label htmlFor={inputId} className="block text-xs font-medium text-slate-800">
                          <span className="font-mono">{propName}</span>
                          {isRequired && <span className="ml-1 text-red-600">*</span>}
                        </label>
                        <input
                          id={inputId}
                          type={propType === 'number' || propType === 'integer' ? 'number' : 'text'}
                          value={String(formValues[propName] ?? '')}
                          onChange={(e) =>
                            setFormValues((prev) => ({ ...prev, [propName]: e.target.value }))
                          }
                          placeholder={propType === 'number' || propType === 'integer' ? 'Optional number' : 'Optional string'}
                          className="mt-1 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                        />
                        {propSchema.description && (
                          <p className="mt-1 text-[11px] text-slate-500">{propSchema.description}</p>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}

              {validationError && (
                <div role="alert" className="rounded-md border border-red-200 bg-red-50 px-3.5 py-2 text-xs text-red-700">
                  {validationError}
                </div>
              )}

              <div className="flex items-center justify-between gap-3 pt-1">
                <p className="text-[11px] text-slate-500">
                  Dispatched directly to the Go RepoQuiver binary over stdio JSON-RPC.
                </p>
                <button
                  type="submit"
                  disabled={running}
                  className="inline-flex h-9 items-center gap-1.5 rounded-md bg-blue-700 px-4 text-xs font-medium text-white transition-colors hover:bg-blue-800 disabled:opacity-50 whitespace-nowrap shrink-0"
                >
                  <Play className="h-3.5 w-3.5" />
                  <span>{running ? 'Running...' : 'Run tool'}</span>
                </button>
              </div>
            </form>

            <div className="flex-1 p-5">
              <div className="mb-3 flex items-center justify-between gap-2">
                <div className="text-xs font-medium text-slate-700">
                  Response
                  {durationMs !== null && (
                    <span className="ml-2 font-mono text-[11px] font-normal text-slate-500 tabular-nums">
                      {durationMs}ms{isToolError ? ' · error' : ''}
                    </span>
                  )}
                </div>
                <CopyButton text={output} label="Copy response" />
              </div>

              {output ? (
                <pre
                  className={`max-h-[420px] overflow-auto rounded-md border p-4 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words ${
                    isToolError
                      ? 'border-red-200 bg-red-50 text-red-800'
                      : 'border-slate-200 bg-slate-50 text-slate-800'
                  }`}
                >
                  {output}
                </pre>
              ) : (
                <div className="rounded-md border border-dashed border-slate-200 bg-slate-50/50 px-4 py-10 text-center text-xs text-slate-500">
                  Run <span className="font-mono text-slate-700">{activeTool.name}</span> to inspect live tool output.
                </div>
              )}
            </div>
          </>
        ) : (
          <div className="p-8 text-center text-xs text-slate-500">Loading MCP tools...</div>
        )}
      </section>
    </div>
  );
}
