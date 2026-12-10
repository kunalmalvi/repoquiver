import { useCallback, useEffect, useState } from 'react';
import {
  Compass,
  Menu,
  Package,
  RefreshCw,
  Search,
  Wrench,
  X,
  Zap,
} from 'lucide-react';
import { callMcpTool, fetchHealth, fetchTools } from './lib/mcpClient';
import type { HealthResponse, McpToolDefinition } from './lib/mcpClient';
import {
  parseHotspots,
  parseProjectFiles,
  parseTokenStats,
} from './utils/mcpParsers';
import type {
  ParsedHotspot,
  ParsedProjectFile,
  ParsedTokenStats,
} from './utils/mcpParsers';
import { OverviewView } from './components/OverviewView';
import { SymbolsSearchView } from './components/SymbolsSearchView';
import { ImpactReviewView } from './components/ImpactReviewView';
import { TaskContextView } from './components/TaskContextView';
import { ToolCatalogView } from './components/ToolCatalogView';

type SectionId = 'overview' | 'symbols' | 'impact' | 'context' | 'catalog';

const NAV_ITEMS: Array<{
  id: SectionId;
  label: string;
  breadcrumb: string;
  icon: typeof Compass;
}> = [
  { id: 'overview', label: 'Overview & Map', breadcrumb: 'Overview & Repo Map', icon: Compass },
  { id: 'symbols', label: 'Symbols & Search', breadcrumb: 'Symbols & Search', icon: Search },
  { id: 'impact', label: 'Impact & Review', breadcrumb: 'Impact & Change Review', icon: Zap },
  { id: 'context', label: 'Task Context', breadcrumb: 'Task Context Packer', icon: Package },
  { id: 'catalog', label: 'Tool Catalog', breadcrumb: 'MCP Tool Catalog', icon: Wrench },
];

export default function App() {
  const [section, setSection] = useState<SectionId>('overview');
  const [mobileNavOpen, setMobileNavOpen] = useState(false);

  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [tools, setTools] = useState<McpToolDefinition[]>([]);
  const [stats, setStats] = useState<ParsedTokenStats | null>(null);
  const [projectFiles, setProjectFiles] = useState<ParsedProjectFile[]>([]);
  const [hotspots, setHotspots] = useState<ParsedHotspot[]>([]);

  const [repoMap, setRepoMap] = useState('');
  const [repoMapLoading, setRepoMapLoading] = useState(false);
  const [repoMapError, setRepoMapError] = useState('');

  const [loadingOverview, setLoadingOverview] = useState(true);
  const [reindexing, setReindexing] = useState(false);
  const [reindexMessage, setReindexMessage] = useState('');
  const [fatalError, setFatalError] = useState('');

  // Cross-view drill-down targets
  const [impactTarget, setImpactTarget] = useState<{ file: string; symbol: string }>({
    file: 'internal/graph/graph.go',
    symbol: '',
  });

  const loadRepoMap = useCallback(
    async (opts: { scope: string; maxTokens: number; maxFiles: number }) => {
      setRepoMapLoading(true);
      setRepoMapError('');
      try {
        const args: Record<string, unknown> = {
          max_tokens: opts.maxTokens,
          max_files: opts.maxFiles,
        };
        if (opts.scope) args.scope = opts.scope;
        const res = await callMcpTool('get_repo_map', args);
        if (res.isError) {
          setRepoMapError(res.text);
        } else {
          setRepoMap(res.text);
        }
      } catch (err) {
        setRepoMapError(err instanceof Error ? err.message : 'Failed to load repository map');
      } finally {
        setRepoMapLoading(false);
      }
    },
    []
  );

  const loadWorkspaceData = useCallback(async () => {
    setLoadingOverview(true);
    setFatalError('');
    try {
      const [healthRes, toolsRes] = await Promise.all([fetchHealth(), fetchTools()]);
      setHealth(healthRes);
      setTools(toolsRes);

      const [statsRes, graphRes, hotspotsRes, mapRes] = await Promise.all([
        callMcpTool('get_token_stats', {}),
        callMcpTool('get_project_graph', { limit: 250 }),
        callMcpTool('get_code_hotspots', { days: 90, limit: 15 }),
        callMcpTool('get_repo_map', { max_tokens: 3000, max_files: 30 }),
      ]);

      if (!statsRes.isError) {
        setStats(parseTokenStats(statsRes.text));
      }
      if (!graphRes.isError) {
        const parsedFiles = parseProjectFiles(graphRes.text);
        setProjectFiles(parsedFiles);
        if (parsedFiles.length > 0 && !parsedFiles.some((f) => f.path === 'internal/graph/graph.go')) {
          setImpactTarget({ file: parsedFiles[0].path, symbol: '' });
        }
      }
      if (!hotspotsRes.isError) {
        setHotspots(parseHotspots(hotspotsRes.text));
      }
      if (mapRes.isError) {
        setRepoMapError(mapRes.text);
      } else {
        setRepoMap(mapRes.text);
      }
    } catch (err) {
      setFatalError(
        err instanceof Error ? err.message : 'Could not connect to the RepoQuiver MCP backend.'
      );
    } finally {
      setLoadingOverview(false);
    }
  }, []);

  useEffect(() => {
    void loadWorkspaceData();
  }, [loadWorkspaceData]);

  async function handleReindex() {
    setReindexing(true);
    setReindexMessage('');
    try {
      const res = await callMcpTool('index_project', {});
      if (res.isError) {
        setReindexMessage(res.text);
      } else {
        const firstLine = res.text.split('\n')[0] || 'Repository reindexed.';
        setReindexMessage(firstLine);
        await loadWorkspaceData();
      }
    } catch (err) {
      setReindexMessage(err instanceof Error ? err.message : 'Reindex failed');
    } finally {
      setReindexing(false);
    }
  }

  function handleInspectImpact(filePath: string, symbol = '') {
    setImpactTarget({ file: filePath, symbol });
    setSection('impact');
    setMobileNavOpen(false);
  }

  const currentNav = NAV_ITEMS.find((item) => item.id === section) ?? NAV_ITEMS[0];
  const projectLabel = health?.projectPath
    ? health.projectPath.split('/').filter(Boolean).pop() || health.projectPath
    : 'Repository';

  return (
    <div className="min-h-screen bg-slate-50 text-slate-900 flex">
      {/* Desktop Sidebar */}
      <aside className="hidden lg:flex lg:w-60 lg:flex-col lg:border-r lg:border-slate-200 lg:bg-white lg:shrink-0">
        <div className="flex h-14 items-center border-b border-slate-200 px-5">
          <span className="text-base font-bold tracking-tight text-slate-900">RepoQuiver</span>
        </div>

        <nav aria-label="Primary navigation" className="flex-1 space-y-1 p-3">
          {NAV_ITEMS.map((item) => {
            const Icon = item.icon;
            const active = section === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => setSection(item.id)}
                aria-current={active ? 'page' : undefined}
                className={`flex w-full items-center justify-between rounded-md px-3 py-2 text-xs font-medium transition-colors ${
                  active
                    ? 'bg-slate-900 text-white'
                    : 'text-slate-600 hover:bg-slate-100 hover:text-slate-900'
                }`}
              >
                <span className="flex items-center gap-2.5">
                  <Icon className={`h-4 w-4 ${active ? 'text-white' : 'text-slate-400'}`} />
                  <span>{item.label}</span>
                </span>
                {item.id === 'catalog' && tools.length > 0 && (
                  <span
                    className={`font-mono text-[11px] tabular-nums ${
                      active ? 'text-slate-300' : 'text-slate-400'
                    }`}
                  >
                    {tools.length}
                  </span>
                )}
              </button>
            );
          })}
        </nav>

        <div className="border-t border-slate-200 px-5 py-4 text-[11px] text-slate-500">
          <div className="font-mono text-slate-700 truncate" title={health?.projectPath}>
            {projectLabel}
          </div>
          <div className="mt-1">
            {health?.serverInfo?.version ? `MCP ${health.serverInfo.version}` : 'MCP stdio server'}
            {tools.length > 0 ? ` · ${tools.length} tools` : ''}
          </div>
        </div>
      </aside>

      {/* Mobile Drawer */}
      {mobileNavOpen && (
        <div className="fixed inset-0 z-40 flex lg:hidden" role="dialog" aria-modal="true" aria-label="Navigation menu">
          <button
            type="button"
            aria-label="Close navigation menu"
            onClick={() => setMobileNavOpen(false)}
            className="fixed inset-0 bg-slate-900/30"
          />
          <div className="relative z-50 flex w-64 max-w-[80vw] flex-col bg-white border-r border-slate-200">
            <div className="flex h-14 items-center justify-between border-b border-slate-200 px-5">
              <span className="text-base font-bold tracking-tight text-slate-900">RepoQuiver</span>
              <button
                type="button"
                onClick={() => setMobileNavOpen(false)}
                aria-label="Close navigation"
                className="rounded-md p-1.5 text-slate-500 hover:bg-slate-100 hover:text-slate-900"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <nav aria-label="Mobile navigation" className="flex-1 space-y-1 p-3">
              {NAV_ITEMS.map((item) => {
                const Icon = item.icon;
                const active = section === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => {
                      setSection(item.id);
                      setMobileNavOpen(false);
                    }}
                    aria-current={active ? 'page' : undefined}
                    className={`flex w-full items-center justify-between rounded-md px-3 py-2.5 text-xs font-medium transition-colors ${
                      active
                        ? 'bg-slate-900 text-white'
                        : 'text-slate-600 hover:bg-slate-100 hover:text-slate-900'
                    }`}
                  >
                    <span className="flex items-center gap-2.5">
                      <Icon className={`h-4 w-4 ${active ? 'text-white' : 'text-slate-400'}`} />
                      <span>{item.label}</span>
                    </span>
                    {item.id === 'catalog' && tools.length > 0 && (
                      <span className="font-mono text-[11px] tabular-nums">{tools.length}</span>
                    )}
                  </button>
                );
              })}
            </nav>
          </div>
        </div>
      )}

      {/* Main Content Column */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* Top Bar Contract: Breadcrumb on left, 1 primary action on right */}
        <header className="sticky top-0 z-20 flex h-14 items-center justify-between gap-4 border-b border-slate-200 bg-white px-4 sm:px-6">
          <div className="flex min-w-0 items-center gap-3">
            <button
              type="button"
              onClick={() => setMobileNavOpen(true)}
              aria-label="Open navigation menu"
              className="rounded-md p-1.5 text-slate-600 hover:bg-slate-100 hover:text-slate-900 lg:hidden"
            >
              <Menu className="h-5 w-5" />
            </button>
            <nav aria-label="Breadcrumb" className="flex min-w-0 items-center gap-1.5 text-xs">
              <span className="hidden font-medium text-slate-500 sm:inline">{projectLabel}</span>
              <span className="hidden text-slate-300 sm:inline">/</span>
              <h1 className="truncate font-semibold text-slate-900">{currentNav.breadcrumb}</h1>
            </nav>
          </div>

          <div className="flex items-center gap-3 shrink-0">
            {reindexMessage && (
              <span className="hidden text-xs text-slate-500 md:inline truncate max-w-xs">
                {reindexMessage}
              </span>
            )}
            <button
              type="button"
              onClick={() => void handleReindex()}
              disabled={reindexing}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-800 transition-colors hover:bg-slate-50 hover:text-slate-950 disabled:opacity-50 whitespace-nowrap shrink-0"
            >
              <RefreshCw className={`h-3.5 w-3.5 text-slate-500 ${reindexing ? 'animate-spin' : ''}`} />
              <span>{reindexing ? 'Reindexing...' : 'Reindex project'}</span>
            </button>
          </div>
        </header>

        <main className="mx-auto w-full max-w-6xl flex-1 px-4 py-6 sm:px-6">
          {fatalError && (
            <div
              role="alert"
              className="mb-6 flex flex-wrap items-center justify-between gap-3 rounded-lg border border-red-200 bg-red-50 px-4 py-3 text-xs text-red-800"
            >
              <span>{fatalError}</span>
              <button
                type="button"
                onClick={() => void loadWorkspaceData()}
                className="rounded border border-red-300 bg-white px-2.5 py-1 text-xs font-medium text-red-800 hover:bg-red-50"
              >
                Retry connection
              </button>
            </div>
          )}

          {section === 'overview' && (
            <OverviewView
              stats={stats}
              toolCount={tools.length}
              repoMap={repoMap}
              repoMapLoading={repoMapLoading}
              repoMapError={repoMapError}
              projectFiles={projectFiles}
              hotspots={hotspots}
              loadingOverview={loadingOverview}
              onRefreshRepoMap={(opts) => void loadRepoMap(opts)}
              onInspectImpact={(filePath) => handleInspectImpact(filePath)}
            />
          )}

          {section === 'symbols' && (
            <SymbolsSearchView onInspectImpact={(filePath, sym) => handleInspectImpact(filePath, sym)} />
          )}

          {section === 'impact' && (
            <ImpactReviewView
              projectFiles={projectFiles}
              initialFile={impactTarget.file}
              initialSymbol={impactTarget.symbol}
            />
          )}

          {section === 'context' && <TaskContextView projectFiles={projectFiles} />}

          {section === 'catalog' && <ToolCatalogView tools={tools} />}
        </main>
      </div>
    </div>
  );
}
