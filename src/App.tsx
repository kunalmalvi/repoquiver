import { useCallback, useEffect, useRef, useState } from 'react';
import {
  Compass,
  FileCode2,
  FolderGit2,
  Menu,
  MessageSquareText,
  Package,
  Plug,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Wrench,
  X,
  Zap,
} from 'lucide-react';
import {
  callMcpTool,
  cloneWorkspaceRepo,
  fetchHealth,
  fetchTools,
  switchWorkspaceDir,
} from './lib/mcpClient';
import type { HealthResponse, McpToolDefinition, WorkspaceInfo } from './lib/mcpClient';
import {
  parseGraphTotals,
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
import { CodeExplorerView } from './components/CodeExplorerView';
import { SymbolsSearchView } from './components/SymbolsSearchView';
import { ImpactReviewView } from './components/ImpactReviewView';
import { AuditHealthView } from './components/AuditHealthView';
import { TaskContextView } from './components/TaskContextView';
import { SessionsTokensView } from './components/SessionsTokensView';
import { HarnessAutoView } from './components/HarnessAutoView';
import { ToolCatalogView } from './components/ToolCatalogView';
import { CommandPalette } from './components/CommandPalette';
import { GoEngineUnavailableState } from './components/GoEngineUnavailableState';
import { ErrorBoundary } from './components/ErrorBoundary';
import { useDialogFocus } from './lib/useDialogFocus';

/** The most files `get_project_graph` will list. */
const PROJECT_FILE_LIMIT = 2000;

type SectionId =
  | 'overview'
  | 'harness'
  | 'explorer'
  | 'symbols'
  | 'impact'
  | 'audit'
  | 'context'
  | 'sessions'
  | 'catalog';

const NAV_ITEMS: Array<{
  id: SectionId;
  label: string;
  breadcrumb: string;
  icon: typeof Compass;
}> = [
  { id: 'overview', label: 'Overview & Map', breadcrumb: 'Overview & Repo Map', icon: Compass },
  { id: 'harness', label: 'AI Harness', breadcrumb: 'Autonomous AI Harness & Auto-Sync', icon: Plug },
  { id: 'explorer', label: 'Code Explorer', breadcrumb: 'Code Explorer & Graph', icon: FileCode2 },
  { id: 'symbols', label: 'Symbols & Search', breadcrumb: 'Symbols & Search', icon: Search },
  { id: 'impact', label: 'Impact & Review', breadcrumb: 'Impact & Change Review', icon: Zap },
  { id: 'audit', label: 'Audit & Health', breadcrumb: 'Repository Audit & Health', icon: ShieldCheck },
  { id: 'context', label: 'Task Context', breadcrumb: 'Task Context Packer', icon: Package },
  { id: 'sessions', label: 'Sessions & Tokens', breadcrumb: 'Sessions & Context Optimizer', icon: MessageSquareText },
  { id: 'catalog', label: 'Tool Catalog', breadcrumb: 'MCP Tool Catalog', icon: Wrench },
];

export default function App() {
  const [section, setSection] = useState<SectionId>('overview');
  const [mobileNavOpen, setMobileNavOpen] = useState(false);

  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [workspaces, setWorkspaces] = useState<WorkspaceInfo[]>([]);
  const [tools, setTools] = useState<McpToolDefinition[]>([]);
  const [stats, setStats] = useState<ParsedTokenStats | null>(null);
  const [projectFiles, setProjectFiles] = useState<ParsedProjectFile[]>([]);
  const [graphTotals, setGraphTotals] = useState<{ total: number; shown: number } | null>(null);
  const [hotspots, setHotspots] = useState<ParsedHotspot[]>([]);

  const [repoMap, setRepoMap] = useState('');
  const [repoMapLoading, setRepoMapLoading] = useState(false);
  const [repoMapError, setRepoMapError] = useState('');

  const [loadingOverview, setLoadingOverview] = useState(true);
  const [reindexing, setReindexing] = useState(false);
  const [reindexMessage, setReindexMessage] = useState('');
  const [fatalError, setFatalError] = useState('');
  const [notice, setNotice] = useState('');
  const [switching, setSwitching] = useState(false);

  // Live Git repository clone dialog state
  const [cloneModalOpen, setCloneModalOpen] = useState(false);
  const [cloneUrl, setCloneUrl] = useState('');
  const [cloning, setCloning] = useState(false);
  const [cloneError, setCloneError] = useState('');
  const [paletteOpen, setPaletteOpen] = useState(false);

  // Cross-view drill-down targets
  const [explorerTarget, setExplorerTarget] = useState<{ file: string; line?: number }>({
    file: '',
    line: undefined,
  });
  const [impactTarget, setImpactTarget] = useState<{ file: string; symbol: string }>({
    file: '',
    symbol: '',
  });
  // `seq` lets the same tool be picked from the palette twice in a row.
  const [toolTarget, setToolTarget] = useState<{ name: string; seq: number } | null>(null);

  // Responses belonging to a superseded request are dropped.
  const loadSeqRef = useRef(0);
  const mapSeqRef = useRef(0);
  const workspaceEpochRef = useRef(0);
  const loadedPathRef = useRef<string | null>(null);
  const cloneAbortRef = useRef<AbortController | null>(null);

  const loadRepoMap = useCallback(
    async (opts: { scope: string; maxTokens: number; maxFiles: number }) => {
      const seq = ++mapSeqRef.current;
      setRepoMapLoading(true);
      setRepoMapError('');
      try {
        const args: Record<string, unknown> = {
          max_tokens: opts.maxTokens,
          max_files: opts.maxFiles,
        };
        if (opts.scope) args.scope = opts.scope;
        const res = await callMcpTool('get_repo_map', args);
        if (seq !== mapSeqRef.current) return;
        if (res.isError) {
          setRepoMapError(res.text);
        } else {
          setRepoMap(res.text);
        }
      } catch (err) {
        if (seq !== mapSeqRef.current) return;
        setRepoMapError(err instanceof Error ? err.message : 'Failed to load repository map');
      } finally {
        if (seq === mapSeqRef.current) setRepoMapLoading(false);
      }
    },
    []
  );

  const clearRepoData = useCallback(() => {
    setStats(null);
    setProjectFiles([]);
    setGraphTotals(null);
    setHotspots([]);
    setRepoMap('');
    setRepoMapError('');
    setReindexMessage('');
    setImpactTarget({ file: '', symbol: '' });
    setExplorerTarget({ file: '', line: undefined });
    setToolTarget(null);
  }, []);

  const loadWorkspaceData = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    mapSeqRef.current += 1;
    setRepoMapLoading(false);
    setLoadingOverview(true);
    setFatalError('');
    setRepoMapError('');
    try {
      const healthRes = await fetchHealth();
      if (seq !== loadSeqRef.current) return;
      if (loadedPathRef.current !== null && loadedPathRef.current !== healthRes.projectPath) {
        clearRepoData();
      }
      loadedPathRef.current = healthRes.projectPath;
      setHealth(healthRes);
      if (healthRes.workspaces) setWorkspaces(healthRes.workspaces);

      if (!healthRes.ready || healthRes.engineMode !== 'go-mcp') {
        setTools([]);
        setStats(null);
        setProjectFiles([]);
        setGraphTotals(null);
        setHotspots([]);
        setRepoMap('');
        setFatalError(healthRes.error || 'Authoritative Go engine is unavailable.');
        return;
      }

      const toolsRes = await fetchTools();
      if (seq !== loadSeqRef.current) return;
      setTools(toolsRes);

      const [statsRes, graphRes, hotspotsRes, mapRes] = await Promise.all([
        callMcpTool('get_token_stats', {}),
        callMcpTool('get_project_graph', { limit: PROJECT_FILE_LIMIT }),
        callMcpTool('get_code_hotspots', { days: 90, limit: 15 }),
        callMcpTool('get_repo_map', { max_tokens: 3000, max_files: 30 }),
      ]);
      if (seq !== loadSeqRef.current) return;

      setStats(statsRes.isError ? null : parseTokenStats(statsRes.text));
      if (graphRes.isError) {
        setProjectFiles([]);
        setGraphTotals(null);
        setFatalError(graphRes.text);
      } else {
        const parsedFiles = parseProjectFiles(graphRes.text);
        setProjectFiles(parsedFiles);
        setGraphTotals(parseGraphTotals(graphRes.text));
        const topFile =
          [...parsedFiles].sort((a, b) => b.usedBy - a.usedBy || b.symbols - a.symbols)[0]?.path ?? '';
        // Targets are cleared when the repository changes. A chosen file that is not in the
        // list stays chosen; the views report it rather than swapping in another one.
        setImpactTarget((prev) => (prev.file ? prev : { file: topFile, symbol: '' }));
        setExplorerTarget((prev) => (prev.file ? prev : { file: topFile, line: undefined }));
      }
      setHotspots(hotspotsRes.isError ? [] : parseHotspots(hotspotsRes.text));
      if (mapRes.isError) {
        setRepoMap('');
        setRepoMapError(mapRes.text);
      } else {
        setRepoMap(mapRes.text);
      }
    } catch (err) {
      if (seq !== loadSeqRef.current) return;
      setFatalError(
        err instanceof Error ? err.message : 'Could not connect to the RepoQuiver engine.'
      );
    } finally {
      if (seq === loadSeqRef.current) setLoadingOverview(false);
    }
  }, [clearRepoData]);

  useEffect(() => {
    void loadWorkspaceData();
  }, [loadWorkspaceData]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPaletteOpen((prev) => !prev);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  async function handleReindex() {
    const epoch = workspaceEpochRef.current;
    setReindexing(true);
    setReindexMessage('');
    try {
      const res = await callMcpTool('index_project', {});
      if (epoch !== workspaceEpochRef.current) return;
      if (res.isError) {
        setReindexMessage(res.text);
      } else {
        const firstLine = res.text.split('\n')[0] || 'Repository reindexed.';
        setReindexMessage(firstLine);
        await loadWorkspaceData();
      }
    } catch (err) {
      if (epoch !== workspaceEpochRef.current) return;
      setReindexMessage(err instanceof Error ? err.message : 'Reindex failed');
    } finally {
      setReindexing(false);
    }
  }

  /** Discards everything still in flight for the repository being left. */
  function beginWorkspaceChange() {
    workspaceEpochRef.current += 1;
    loadSeqRef.current += 1;
    mapSeqRef.current += 1;
    setRepoMapLoading(false);
    setReindexMessage('');
    setNotice('');
  }

  async function handleSwitchWorkspace(targetPath: string) {
    if (!targetPath || targetPath === health?.projectPath) return;
    beginWorkspaceChange();
    setSwitching(true);
    setLoadingOverview(true);
    setFatalError('');
    let failure = '';
    try {
      const res = await switchWorkspaceDir(targetPath);
      setWorkspaces(res.workspaces);
    } catch (err) {
      failure = err instanceof Error ? err.message : 'Failed to switch workspace';
    }
    // Re-read health either way: after a failure the server has rolled back.
    await loadWorkspaceData();
    if (failure) setFatalError(failure);
    setSwitching(false);
  }

  async function handleCloneRepo(e: React.FormEvent) {
    e.preventDefault();
    if (cloneAbortRef.current) return;
    if (!cloneUrl.trim()) {
      setCloneError('Enter a public https:// Git repository URL.');
      return;
    }
    const controller = new AbortController();
    cloneAbortRef.current = controller;
    setCloning(true);
    setCloneError('');
    try {
      const res = await cloneWorkspaceRepo(cloneUrl.trim(), controller.signal);
      if (controller.signal.aborted) return;
      // The server has switched; there is nothing left to cancel.
      cloneAbortRef.current = null;
      setCloning(false);
      beginWorkspaceChange();
      setWorkspaces(res.workspaces);
      setNotice(res.active.warning ?? '');
      setCloneUrl('');
      setCloneModalOpen(false);
      await loadWorkspaceData();
    } catch (err) {
      if (controller.signal.aborted) return;
      setCloneError(err instanceof Error ? err.message : 'Failed to clone repository');
      await loadWorkspaceData();
    } finally {
      if (cloneAbortRef.current === controller) {
        cloneAbortRef.current = null;
        setCloning(false);
      }
    }
  }

  /** Closing the dialog cancels a clone in progress, so it cannot switch workspaces later. */
  function closeCloneDialog() {
    setCloneModalOpen(false);
    const controller = cloneAbortRef.current;
    if (!controller) return;
    controller.abort();
    cloneAbortRef.current = null;
    setCloning(false);
    // The server may have finished just before the cancel arrived; show where it actually is.
    void loadWorkspaceData();
  }

  const cloneDialogRef = useDialogFocus<HTMLDivElement>(cloneModalOpen, closeCloneDialog);
  const mobileNavRef = useDialogFocus<HTMLDivElement>(mobileNavOpen, () => setMobileNavOpen(false));

  function handleInspectImpact(filePath: string, symbol = '') {
    setImpactTarget({ file: filePath, symbol });
    setSection('impact');
    setMobileNavOpen(false);
  }

  function handleOpenFile(filePath: string, line?: number) {
    setExplorerTarget({ file: filePath, line });
    setSection('explorer');
    setMobileNavOpen(false);
  }

  const viewKey = `${health?.projectPath ?? 'default'}:${section}`;
  const currentNav = NAV_ITEMS.find((item) => item.id === section) ?? NAV_ITEMS[0];
  const activeWorkspace = workspaces.find((w) => w.path === health?.projectPath);
  const projectLabel =
    activeWorkspace?.name ||
    (health?.projectPath
      ? health.projectPath.split('/').filter(Boolean).pop() || health.projectPath
      : 'Repository');

  return (
    <div className="min-h-screen bg-slate-50 text-slate-900 flex">
      {/* Desktop Sidebar */}
      <aside className="hidden lg:sticky lg:top-0 lg:h-screen lg:flex lg:w-60 lg:flex-col lg:border-r lg:border-slate-200 lg:bg-white lg:shrink-0">
        <div className="flex h-14 items-center gap-2.5 border-b border-slate-200 px-5">
          <img src="/favicon.svg" alt="" className="h-6 w-6 shrink-0" />
          <span className="text-base font-bold tracking-tight text-slate-900">
            Repo<span className="text-teal-700">Quiver</span>
          </span>
        </div>

        <div className="px-3 pt-3">
          <button
            type="button"
            onClick={() => setPaletteOpen(true)}
            aria-label="Open quick jump palette"
            className="flex h-8 w-full items-center justify-between gap-2 rounded-md border border-slate-200 bg-slate-50 px-2.5 text-xs text-slate-500 transition-colors hover:border-slate-300 hover:bg-slate-100 hover:text-slate-800"
          >
            <span className="flex items-center gap-2 truncate">
              <Search className="h-3.5 w-3.5 text-slate-400 shrink-0" />
              <span className="truncate">Quick jump...</span>
            </span>
            <kbd className="font-mono text-[10px] text-slate-400">⌘K</kbd>
          </button>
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

        {/* Active Workspace & Live Git Clone Switcher */}
        <div className="border-t border-slate-200 p-4 space-y-2.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[11px] font-medium uppercase tracking-wider text-slate-400">
              Workspace
            </span>
            <button
              type="button"
              onClick={() => {
                setCloneError('');
                setCloneModalOpen(true);
              }}
              className="inline-flex items-center gap-1 text-[11px] font-medium text-blue-700 hover:text-blue-900"
            >
              <Plus className="h-3 w-3" />
              <span>Clone repo</span>
            </button>
          </div>

          {workspaces.length > 1 ? (
            <>
              <label htmlFor="workspace-select" className="sr-only">
                Active repository workspace
              </label>
              <select
                id="workspace-select"
                value={health?.projectPath ?? ''}
                disabled={switching || cloning}
                onChange={(e) => void handleSwitchWorkspace(e.target.value)}
                className="h-8 w-full rounded-md border border-slate-200 bg-slate-50 px-2 font-mono text-xs text-slate-800 focus:border-blue-600 focus:outline-none"
              >
                {workspaces.map((ws) => (
                  <option key={ws.path} value={ws.path}>
                    {ws.name}
                  </option>
                ))}
              </select>
            </>
          ) : (
            <div className="flex items-center gap-2 font-mono text-xs text-slate-800 truncate" title={health?.projectPath}>
              <FolderGit2 className="h-3.5 w-3.5 text-slate-400 shrink-0" />
              <span className="truncate">{projectLabel}</span>
            </div>
          )}

          <div className="space-y-0.5 text-[11px] text-slate-500">
            <div className="font-mono tabular-nums">
              {health?.serverInfo?.version ? `v${health.serverInfo.version}` : 'MCP'}
              {tools.length > 0 ? ` · ${tools.length} tools` : ''}
              {health?.resourceCount ? ` · ${health.resourceCount} res` : ''}
            </div>
            <div
              className={`truncate text-[10px] ${
                health?.engineMode === 'go-mcp' ? 'text-teal-700' : 'text-amber-700'
              }`}
              title={health?.engineModeLabel || 'MCP runtime mode'}
            >
              {health?.engineMode === 'go-mcp' ? 'Go Authoritative Core' : 'Go Engine Disconnected'}
            </div>
          </div>
        </div>
      </aside>

      {/* Mobile Drawer */}
      {mobileNavOpen && (
        <div
          ref={mobileNavRef}
          className="fixed inset-0 z-40 flex lg:hidden"
          role="dialog"
          aria-modal="true"
          aria-label="Navigation menu"
        >
          <button
            type="button"
            aria-label="Close navigation menu"
            onClick={() => setMobileNavOpen(false)}
            className="fixed inset-0 bg-slate-900/30"
          />
          <div className="relative z-50 flex w-64 max-w-[80vw] flex-col bg-white border-r border-slate-200">
            <div className="flex h-14 items-center justify-between border-b border-slate-200 px-5">
              <div className="flex items-center gap-2.5">
                <img src="/favicon.svg" alt="" className="h-6 w-6 shrink-0" />
                <span className="text-base font-bold tracking-tight text-slate-900">
                  Repo<span className="text-teal-700">Quiver</span>
                </span>
              </div>
              <button
                type="button"
                onClick={() => setMobileNavOpen(false)}
                aria-label="Close navigation"
                data-autofocus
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
            <div className="border-t border-slate-200 p-4">
              <button
                type="button"
                onClick={() => {
                  setMobileNavOpen(false);
                  setCloneError('');
                  setCloneModalOpen(true);
                }}
                className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-md border border-slate-200 bg-white text-xs font-medium text-slate-800 hover:bg-slate-50"
              >
                <Plus className="h-3.5 w-3.5" />
                <span>Clone Git repository</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Clone Live Git Repository Modal */}
      {cloneModalOpen && (
        <div
          ref={cloneDialogRef}
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-4"
          role="dialog"
          aria-modal="true"
          aria-label="Clone Git repository"
        >
          <div className="w-full max-w-md rounded-lg border border-slate-200 bg-white p-5">
            <div className="flex items-center justify-between">
              <h2 className="text-sm font-semibold text-slate-900">Analyze a Public Git Repository</h2>
              <button
                type="button"
                onClick={closeCloneDialog}
                aria-label="Close clone dialog"
                className="rounded p-1 text-slate-400 hover:bg-slate-100 hover:text-slate-700"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <p className="mt-1 text-xs text-slate-500">
              Clone any public Git repository over HTTPS to index its real source files, import graph, symbols, and git history live.
            </p>
            <form onSubmit={handleCloneRepo} className="mt-4 space-y-3">
              <div>
                <label htmlFor="clone-repo-url" className="block text-xs font-medium text-slate-700">
                  Repository URL (HTTPS)
                </label>
                <input
                  id="clone-repo-url"
                  data-autofocus
                  type="url"
                  required
                  value={cloneUrl}
                  onChange={(e) => setCloneUrl(e.target.value)}
                  placeholder="https://github.com/owner/repository"
                  className="mt-1.5 h-9 w-full rounded-md border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                />
              </div>

              {cloneError && (
                <div role="alert" className="rounded-md border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-700">
                  {cloneError}
                </div>
              )}

              <div className="flex items-center justify-end gap-2 pt-2">
                <button
                  type="button"
                  onClick={closeCloneDialog}
                  className="h-8 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-700 hover:bg-slate-50"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={cloning}
                  className="h-8 rounded-md bg-blue-700 px-3.5 text-xs font-medium text-white hover:bg-blue-800 disabled:opacity-50"
                >
                  {cloning ? 'Cloning & indexing...' : 'Clone & analyze'}
                </button>
              </div>
            </form>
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
              disabled={reindexing || !health?.ready}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-slate-200 bg-white px-3 text-xs font-medium text-slate-800 transition-colors hover:bg-slate-50 hover:text-slate-950 disabled:opacity-50 whitespace-nowrap shrink-0"
            >
              <RefreshCw className={`h-3.5 w-3.5 text-slate-500 ${reindexing ? 'animate-spin' : ''}`} />
              <span>{reindexing ? 'Reindexing...' : 'Reindex project'}</span>
            </button>
          </div>
        </header>

        <main className="mx-auto w-full max-w-6xl flex-1 px-4 py-6 sm:px-6">
          {!loadingOverview && (!health?.ready || health?.engineMode !== 'go-mcp') ? (
            <GoEngineUnavailableState
              health={health}
              errorMessage={fatalError}
              retrying={loadingOverview}
              onRetry={() => void loadWorkspaceData()}
            />
          ) : (
            <>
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

              {notice && (
                <div
                  role="status"
                  className="mb-6 rounded-lg border border-amber-200 bg-amber-50 px-4 py-3 text-xs text-amber-800 break-words"
                >
                  {notice}
                </div>
              )}

              <ErrorBoundary key={viewKey}>
              {section === 'overview' && (
            <OverviewView
              stats={stats}
              toolCount={tools.length}
              repoMap={repoMap}
              repoMapLoading={repoMapLoading}
              repoMapError={repoMapError}
              projectFiles={projectFiles}
              graphTotals={graphTotals}
              hotspots={hotspots}
              loadingOverview={loadingOverview}
              onRefreshRepoMap={(opts) => void loadRepoMap(opts)}
              onInspectImpact={(filePath) => handleInspectImpact(filePath)}
              onOpenFile={(filePath) => handleOpenFile(filePath)}
            />
          )}

          {section === 'harness' && (
            <HarnessAutoView
              workspaceKey={health?.projectPath ?? 'default'}
              toolCount={tools.length}
              resourceCount={health?.resourceCount ?? 0}
              promptCount={health?.promptCount ?? 0}
            />
          )}

          {section === 'explorer' && (
            <CodeExplorerView
              projectFiles={projectFiles}
              graphTotals={graphTotals}
              initialFile={explorerTarget.file}
              initialLine={explorerTarget.line}
              onInspectImpact={(filePath, sym) => handleInspectImpact(filePath, sym)}
            />
          )}

          {section === 'symbols' && (
            <SymbolsSearchView
              workspaceKey={health?.projectPath ?? 'default'}
              onInspectImpact={(filePath, sym) => handleInspectImpact(filePath, sym)}
              onOpenFile={(filePath) => handleOpenFile(filePath)}
            />
          )}

          {section === 'impact' && (
            <ImpactReviewView
              projectFiles={projectFiles}
              initialFile={impactTarget.file}
              initialSymbol={impactTarget.symbol}
            />
          )}

          {section === 'audit' && (
            <AuditHealthView
              workspaceKey={health?.projectPath ?? 'default'}
              onOpenFileAtLine={(filePath, line) => handleOpenFile(filePath, line)}
            />
          )}

          {section === 'context' && <TaskContextView projectFiles={projectFiles} />}

          {section === 'sessions' && <SessionsTokensView />}

              {section === 'catalog' && <ToolCatalogView tools={tools} target={toolTarget} />}
              </ErrorBoundary>
            </>
          )}
        </main>
      </div>

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        navItems={NAV_ITEMS.map(({ id, label, breadcrumb }) => ({ id, label, breadcrumb }))}
        projectFiles={projectFiles}
        tools={tools}
        onSelectSection={(id) => {
          setSection(id as SectionId);
          setMobileNavOpen(false);
        }}
        onSelectFile={(filePath) => handleOpenFile(filePath)}
        onInspectImpact={(filePath) => handleInspectImpact(filePath)}
        onSelectTool={(name) => {
          setToolTarget((prev) => ({ name, seq: (prev?.seq ?? 0) + 1 }));
          setSection('catalog');
          setMobileNavOpen(false);
        }}
      />
    </div>
  );
}
