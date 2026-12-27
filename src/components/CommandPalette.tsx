import { useEffect, useMemo, useRef, useState } from 'react';
import { Compass, FileCode2, Search, Wrench, X } from 'lucide-react';
import type { McpToolDefinition } from '../lib/mcpClient';
import type { ParsedProjectFile } from '../utils/mcpParsers';
import { useDialogFocus } from '../lib/useDialogFocus';

export interface PaletteNavItem {
  id: string;
  label: string;
  breadcrumb: string;
}

interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  navItems: PaletteNavItem[];
  projectFiles: ParsedProjectFile[];
  tools: McpToolDefinition[];
  onSelectSection: (sectionId: string) => void;
  onSelectFile: (filePath: string) => void;
  onInspectImpact: (filePath: string) => void;
  onSelectTool: (toolName: string) => void;
}

interface PaletteEntry {
  key: string;
  kind: 'file' | 'view' | 'tool';
  title: string;
  subtitle: string;
  badge?: string;
  filePath?: string;
  sectionId?: string;
  toolName?: string;
}

function matchScore(haystack: string, query: string): number {
  const h = haystack.toLowerCase();
  const q = query.toLowerCase();
  if (!q) return 1;
  if (h === q) return 1000;
  if (h.startsWith(q)) return 600;
  const idx = h.indexOf(q);
  if (idx !== -1) return 400 - Math.min(idx, 200);
  // Ordered token subsequence check
  const parts = q.split(/[\s/_.-]+/).filter(Boolean);
  if (parts.length > 1 && parts.every((p) => h.includes(p))) {
    return 250;
  }
  return 0;
}

export function CommandPalette({
  open,
  onClose,
  navItems,
  projectFiles,
  tools,
  onSelectSection,
  onSelectFile,
  onInspectImpact,
  onSelectTool,
}: CommandPaletteProps) {
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const dialogRef = useDialogFocus<HTMLDivElement>(open, onClose);

  useEffect(() => {
    if (open) {
      setQuery('');
      setActiveIndex(0);
    }
  }, [open]);

  const results = useMemo<PaletteEntry[]>(() => {
    const q = query.trim();
    const entries: Array<PaletteEntry & { score: number }> = [];

    for (const nav of navItems) {
      const score = Math.max(matchScore(nav.label, q), matchScore(nav.breadcrumb, q));
      if (score > 0) {
        entries.push({
          key: `view:${nav.id}`,
          kind: 'view',
          title: nav.label,
          subtitle: nav.breadcrumb,
          badge: 'View',
          sectionId: nav.id,
          score: q ? score + 20 : 500,
        });
      }
    }

    const sortedFiles = q
      ? projectFiles
      : [...projectFiles]
          .sort((a, b) => b.usedBy - a.usedBy || b.symbols - a.symbols)
          .slice(0, 12);

    for (const file of sortedFiles) {
      const score = q ? matchScore(file.path, q) : 300;
      if (score > 0) {
        entries.push({
          key: `file:${file.path}`,
          kind: 'file',
          title: file.path,
          subtitle: `${file.language} · ${file.symbols} symbols · used by ${file.usedBy}`,
          badge: 'File',
          filePath: file.path,
          score: q ? score + Math.min(file.usedBy * 2, 40) : 300,
        });
      }
    }

    if (q) {
      for (const tool of tools) {
        const score = Math.max(
          matchScore(tool.name, q),
          matchScore(tool.description ?? '', q) * 0.6
        );
        if (score > 0) {
          entries.push({
            key: `tool:${tool.name}`,
            kind: 'tool',
            title: tool.name,
            subtitle: tool.description ?? 'MCP tool',
            badge: 'MCP Tool',
            toolName: tool.name,
            score,
          });
        }
      }
    }

    entries.sort((a, b) => b.score - a.score || a.title.localeCompare(b.title));
    return entries.slice(0, 24);
  }, [query, navItems, projectFiles, tools]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  useEffect(() => {
    listRef.current?.querySelector('[data-active="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [activeIndex, results]);

  if (!open) return null;

  function activate(entry: PaletteEntry, shiftKey = false) {
    if (entry.kind === 'file' && entry.filePath) {
      if (shiftKey) {
        onInspectImpact(entry.filePath);
      } else {
        onSelectFile(entry.filePath);
      }
    } else if (entry.toolName) {
      onSelectTool(entry.toolName);
    } else if (entry.sectionId) {
      onSelectSection(entry.sectionId);
    }
    onClose();
  }

  function handleKeyDown(e: React.KeyboardEvent) {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setActiveIndex((prev) => (results.length > 0 ? (prev + 1) % results.length : 0));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setActiveIndex((prev) =>
        results.length > 0 ? (prev - 1 + results.length) % results.length : 0
      );
    } else if (e.key === 'Enter' && e.target === inputRef.current && results[activeIndex]) {
      // Enter on a focused button must do what that button says.
      e.preventDefault();
      activate(results[activeIndex], e.shiftKey);
    }
  }

  return (
    <div
      ref={dialogRef}
      className="fixed inset-0 z-50 flex items-start justify-center bg-slate-900/40 px-4 pt-[12vh]"
      role="dialog"
      aria-modal="true"
      aria-label="Quick jump palette"
      onKeyDown={handleKeyDown}
    >
      <button
        type="button"
        aria-label="Close quick jump palette"
        onClick={onClose}
        className="fixed inset-0 cursor-default"
      />
      <div className="relative z-10 w-full max-w-xl overflow-hidden rounded-lg border border-slate-200 bg-white shadow-xl">
        <div className="flex items-center gap-2.5 border-b border-slate-200 px-3.5 py-2.5">
          <Search className="h-4 w-4 text-slate-400 shrink-0" />
          <label htmlFor="quick-jump-input" className="sr-only">
            Jump to files, views, or MCP tools
          </label>
          <input
            ref={inputRef}
            data-autofocus
            id="quick-jump-input"
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Jump to file, view, or MCP tool..."
            className="h-8 flex-1 bg-transparent text-xs text-slate-900 placeholder:text-slate-400 focus:outline-none"
          />
          <button
            type="button"
            onClick={onClose}
            aria-label="Close palette"
            className="rounded p-1 text-slate-400 hover:bg-slate-100 hover:text-slate-700"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>

        <div ref={listRef} className="max-h-80 overflow-y-auto divide-y divide-slate-100">
          {results.length === 0 ? (
            <div className="px-4 py-8 text-center text-xs text-slate-500">
              No matching files, views, or tools for "{query}".
            </div>
          ) : (
            results.map((entry, idx) => {
              const selected = idx === activeIndex;
              const Icon =
                entry.kind === 'file' ? FileCode2 : entry.kind === 'tool' ? Wrench : Compass;
              return (
                <button
                  key={entry.key}
                  type="button"
                  data-active={selected}
                  onMouseEnter={() => setActiveIndex(idx)}
                  onClick={(e) => activate(entry, e.shiftKey)}
                  className={`flex w-full items-center justify-between gap-3 px-4 py-2.5 text-left transition-colors ${
                    selected ? 'bg-slate-900 text-white' : 'bg-white text-slate-800 hover:bg-slate-50'
                  }`}
                >
                  <div className="flex min-w-0 items-center gap-2.5">
                    <Icon
                      className={`h-3.5 w-3.5 shrink-0 ${
                        selected ? 'text-teal-300' : 'text-slate-400'
                      }`}
                    />
                    <div className="min-w-0">
                      <p
                        className={`truncate text-xs font-medium ${
                          entry.kind !== 'view' ? 'font-mono' : ''
                        }`}
                      >
                        {entry.title}
                      </p>
                      <p
                        className={`truncate text-[11px] ${
                          selected ? 'text-slate-300' : 'text-slate-500'
                        }`}
                      >
                        {entry.subtitle}
                      </p>
                    </div>
                  </div>
                  <span
                    className={`shrink-0 text-[10px] font-medium uppercase tracking-wider ${
                      selected ? 'text-slate-300' : 'text-slate-400'
                    }`}
                  >
                    {entry.badge}
                  </span>
                </button>
              );
            })
          )}
        </div>

        <div className="flex items-center justify-between border-t border-slate-200 bg-slate-50 px-4 py-2 text-[11px] text-slate-500">
          <span>↑↓ Navigate · Enter Open · Shift+Enter Impact</span>
          <span className="font-mono">Esc</span>
        </div>
      </div>
    </div>
  );
}
