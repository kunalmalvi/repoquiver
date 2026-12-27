import type { McpToolDefinition, ToolPropertySchema } from '../lib/mcpClient';

export interface ParsedTokenStats {
  root: string;
  indexedFiles: number;
  sizeKiB: number;
  totalTokens: number;
  languages: Array<{ name: string; count: number }>;
  largestFiles: Array<{ path: string; tokens: number }>;
  persistence: string;
}

export interface ParsedSymbolMatch {
  index: number;
  name: string;
  kind: string;
  exported: boolean;
  filePath: string;
  lineRange: string;
  signature: string;
  doc: string;
  body: string;
}

export interface ParsedImpactReport {
  target: string;
  riskLevel: 'LOW' | 'MEDIUM' | 'HIGH' | 'CRITICAL' | 'UNKNOWN';
  directCount: number;
  transitiveCount: number;
  affectedTestsCount: number;
  exportedSurface: string[];
  directDependents: string[];
  transitiveDependents: string[];
  symbolCallers: string[];
  affectedTests: string[];
  coChanges: string[];
}

export interface ParsedProjectFile {
  path: string;
  language: string;
  symbols: number;
  imports: number;
  usedBy: number;
}

export interface ParsedHotspot {
  rank: number;
  path: string;
  commits: number;
  additions: number;
  deletions: number;
  lines: number;
  symbols: number;
  maxComplexity: number;
  usedBy: number;
}

export function parseTokenStats(text: string): ParsedTokenStats {
  const result: ParsedTokenStats = {
    root: '',
    indexedFiles: 0,
    sizeKiB: 0,
    totalTokens: 0,
    languages: [],
    largestFiles: [],
    persistence: '',
  };

  const lines = text.split('\n');
  let inLargest = false;

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (line.startsWith('Index for ')) {
      result.root = line.slice('Index for '.length).trim();
    } else if (line.startsWith('Indexed files:')) {
      result.indexedFiles = Number.parseInt(line.replace(/[^0-9]/g, ''), 10) || 0;
    } else if (line.startsWith('Source size:')) {
      result.sizeKiB = Number.parseInt(line.replace(/[^0-9]/g, ''), 10) || 0;
    } else if (line.startsWith('Estimated tokens')) {
      const m = line.match(/~?(\d+)/);
      if (m) result.totalTokens = Number.parseInt(m[1], 10) || 0;
    } else if (line.startsWith('Languages:')) {
      const rest = line.slice('Languages:'.length).trim();
      for (const part of rest.split(',')) {
        const trimmed = part.trim();
        const m = trimmed.match(/^(.+?)\s+(\d+)$/);
        if (m) {
          result.languages.push({ name: m[1].trim(), count: Number.parseInt(m[2], 10) });
        }
      }
      result.languages.sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
    } else if (line === 'Largest files:') {
      inLargest = true;
    } else if (line.startsWith('Persistence:')) {
      inLargest = false;
      result.persistence = line.slice('Persistence:'.length).trim();
    } else if (inLargest && line.startsWith('- ')) {
      const m = line.match(/^-\s+(.+?)\s+\(~?(\d+)\s+tokens\)$/);
      if (m) {
        result.largestFiles.push({
          path: m[1].trim(),
          tokens: Number.parseInt(m[2], 10) || 0,
        });
      }
    } else if (inLargest && line === '') {
      inLargest = false;
    }
  }

  return result;
}

export function parseSymbolMatches(text: string): ParsedSymbolMatch[] {
  const matches: ParsedSymbolMatch[] = [];
  const lines = text.split('\n');
  let current: ParsedSymbolMatch | null = null;
  let inCodeFence = false;
  let codeLines: string[] = [];

  const headerRegex = /^(\d+)\.\s+(.+?)\s+\(([^)]+)\)(\s+\[exported\])?\s+—\s+(.+?):(L\d+(?:-\d+)?)$/;

  for (const rawLine of lines) {
    if (inCodeFence) {
      if (rawLine.startsWith('```')) {
        inCodeFence = false;
        if (current) {
          current.body = codeLines.join('\n');
        }
        codeLines = [];
      } else {
        codeLines.push(rawLine);
      }
      continue;
    }

    const headerMatch = rawLine.match(headerRegex);
    if (headerMatch) {
      if (current) {
        matches.push(current);
      }
      current = {
        index: Number.parseInt(headerMatch[1], 10),
        name: headerMatch[2].trim(),
        kind: headerMatch[3].trim(),
        exported: Boolean(headerMatch[4]),
        filePath: headerMatch[5].trim(),
        lineRange: headerMatch[6].trim(),
        signature: '',
        doc: '',
        body: '',
      };
      continue;
    }

    if (!current) continue;

    if (rawLine.startsWith('```')) {
      inCodeFence = true;
      codeLines = [];
      continue;
    }

    const trimmed = rawLine.trim();
    if (!trimmed) continue;

    if (trimmed.startsWith('// ')) {
      current.doc = trimmed.slice(3).trim();
    } else if (!current.signature && !trimmed.startsWith('[body truncated')) {
      current.signature = trimmed;
    }
  }

  if (current) {
    matches.push(current);
  }
  return matches;
}

export function parseImpactReport(text: string): ParsedImpactReport {
  const report: ParsedImpactReport = {
    target: '',
    riskLevel: 'UNKNOWN',
    directCount: 0,
    transitiveCount: 0,
    affectedTestsCount: 0,
    exportedSurface: [],
    directDependents: [],
    transitiveDependents: [],
    symbolCallers: [],
    affectedTests: [],
    coChanges: [],
  };

  type Section =
    | 'none'
    | 'exported'
    | 'direct'
    | 'transitive'
    | 'callers'
    | 'tests'
    | 'cochange';
  let section: Section = 'none';

  for (const rawLine of text.split('\n')) {
    const line = rawLine.trim();
    if (!line) continue;

    if (line.startsWith('Impact analysis for ')) {
      report.target = line.slice('Impact analysis for '.length).trim();
      continue;
    }
    if (line.startsWith('Risk level:')) {
      const rawRisk = line.slice('Risk level:'.length).trim().toUpperCase();
      if (
        rawRisk === 'LOW' ||
        rawRisk === 'MEDIUM' ||
        rawRisk === 'HIGH' ||
        rawRisk === 'CRITICAL'
      ) {
        report.riskLevel = rawRisk;
      }
      continue;
    }
    if (line.startsWith('Direct dependents:')) {
      const m = line.match(
        /Direct dependents:\s*(\d+)\s*\|\s*Transitive dependents:\s*(\d+)\s*\|\s*Affected tests:\s*(\d+)/
      );
      if (m) {
        report.directCount = Number.parseInt(m[1], 10);
        report.transitiveCount = Number.parseInt(m[2], 10);
        report.affectedTestsCount = Number.parseInt(m[3], 10);
      }
      continue;
    }

    if (line.startsWith('Exported API surface:')) {
      section = 'exported';
      continue;
    }
    if (line.startsWith('Direct dependents (distance 1):')) {
      section = 'direct';
      continue;
    }
    if (line.startsWith('Transitive dependents')) {
      section = 'transitive';
      continue;
    }
    if (line.startsWith('Symbol callers & references')) {
      section = 'callers';
      continue;
    }
    if (line.startsWith('Affected tests to run:')) {
      section = 'tests';
      continue;
    }
    if (line.startsWith('Historical co-change coupling')) {
      section = 'cochange';
      continue;
    }

    if (line.startsWith('- ')) {
      const item = line.slice(2).trim();
      if (section === 'exported') report.exportedSurface.push(item);
      else if (section === 'direct') report.directDependents.push(item);
      else if (section === 'transitive') report.transitiveDependents.push(item);
      else if (section === 'callers') report.symbolCallers.push(item);
      else if (section === 'tests') report.affectedTests.push(item);
      else if (section === 'cochange') report.coChanges.push(item);
    }
  }

  return report;
}

export function parseProjectFiles(text: string): ParsedProjectFile[] {
  const files: ParsedProjectFile[] = [];
  const lineRegex = /^-\s+(.+?)\s+\[([^\]]+)\]\s+(\d+)\s+symbols,\s+imports\s+(\d+)\s+local,\s+used by\s+(\d+)$/;

  for (const rawLine of text.split('\n')) {
    const m = rawLine.trim().match(lineRegex);
    if (m) {
      files.push({
        path: m[1].trim(),
        language: m[2].trim(),
        symbols: Number.parseInt(m[3], 10),
        imports: Number.parseInt(m[4], 10),
        usedBy: Number.parseInt(m[5], 10),
      });
    }
  }
  return files;
}

/** Reads the `get_project_graph` header, which says when the file list was cut at the limit. */
export function parseGraphTotals(text: string): { total: number; shown: number } | null {
  const m = text.split('\n', 1)[0].match(/: (\d+) files(?: \(showing (\d+);[^)]*\))?\s*$/);
  if (!m) return null;
  const total = Number(m[1]);
  return { total, shown: m[2] ? Number(m[2]) : total };
}

/** The value the Go tool applies when a boolean is omitted; its schema states this in the description. */
export function booleanDefault(schema: ToolPropertySchema): boolean {
  if (typeof schema.default === 'boolean') return schema.default;
  return /\(default:?\s*true\)/i.test(schema.description ?? '');
}

export function parseHotspots(text: string): ParsedHotspot[] {
  const hotspots: ParsedHotspot[] = [];
  const lines = text.split('\n');
  let current: ParsedHotspot | null = null;

  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    const header = trimmed.match(/^(\d+)\.\s+(.+)$/);
    if (header) {
      if (current) hotspots.push(current);
      current = {
        rank: Number.parseInt(header[1], 10),
        path: header[2].trim(),
        commits: 0,
        additions: 0,
        deletions: 0,
        lines: 0,
        symbols: 0,
        maxComplexity: 0,
        usedBy: 0,
      };
      continue;
    }
    if (current && trimmed.startsWith('churn:')) {
      const churnMatch = trimmed.match(/churn:\s*(\d+)\s+commit\(s\),\s+\+(\d+)\/-(\d+)/);
      if (churnMatch) {
        current.commits = Number.parseInt(churnMatch[1], 10);
        current.additions = Number.parseInt(churnMatch[2], 10);
        current.deletions = Number.parseInt(churnMatch[3], 10);
      }
      const sizeMatch = trimmed.match(/size:\s*(\d+)\s+lines,\s*(\d+)\s+symbols/);
      if (sizeMatch) {
        current.lines = Number.parseInt(sizeMatch[1], 10);
        current.symbols = Number.parseInt(sizeMatch[2], 10);
      }
      const complexMatch = trimmed.match(/max complexity:\s*(\d+)/);
      if (complexMatch) {
        current.maxComplexity = Number.parseInt(complexMatch[1], 10);
      }
      const usedMatch = trimmed.match(/used by:\s*(\d+)/);
      if (usedMatch) {
        current.usedBy = Number.parseInt(usedMatch[1], 10);
      }
    }
  }

  if (current) hotspots.push(current);
  return hotspots;
}

export function coerceToolArguments(
  tool: McpToolDefinition,
  rawValues: Record<string, string | boolean>
): { args: Record<string, unknown>; missingRequired: string[] } {
  const props = tool.inputSchema?.properties ?? {};
  const required = new Set(tool.inputSchema?.required ?? []);
  const args: Record<string, unknown> = {};
  const missingRequired: string[] = [];

  for (const [key, propSchema] of Object.entries(props)) {
    const raw = rawValues[key];
    const type = propSchema.type ?? 'string';

    if (type === 'boolean') {
      if (typeof raw === 'boolean') {
        args[key] = raw;
      } else if (raw === 'true') {
        args[key] = true;
      } else if (raw === 'false') {
        args[key] = false;
      }
      continue;
    }

    const strVal = typeof raw === 'string' ? raw.trim() : '';
    if (!strVal) {
      if (required.has(key)) {
        missingRequired.push(key);
      }
      continue;
    }

    if (type === 'number' || type === 'integer') {
      const parsed = Number(strVal);
      if (!Number.isNaN(parsed)) {
        args[key] = parsed;
      } else if (required.has(key)) {
        missingRequired.push(key);
      }
    } else {
      args[key] = strVal;
    }
  }

  return { args, missingRequired };
}

export function getToolCategory(toolName: string): string {
  if (
    toolName === 'get_repo_map' ||
    toolName === 'find_symbol' ||
    toolName === 'find_references' ||
    toolName === 'get_project_graph' ||
    toolName === 'get_related_files' ||
    toolName === 'get_file_context' ||
    toolName === 'index_project'
  ) {
    return 'Navigation & Graph';
  }
  if (toolName === 'analyze_impact' || toolName === 'review_changes') {
    return 'Impact & Review';
  }
  if (
    toolName === 'get_task_context' ||
    toolName === 'search_codebase' ||
    toolName === 'semantic_search' ||
    toolName === 'find_similar_code'
  ) {
    return 'Search & Context';
  }
  if (
    toolName === 'analyze_code' ||
    toolName === 'summarize_file' ||
    toolName === 'detect_patterns' ||
    toolName === 'suggest_refactoring' ||
    toolName === 'get_architecture_advice'
  ) {
    return 'Code Analysis';
  }
  if (
    toolName.includes('git') ||
    toolName.includes('commit') ||
    toolName.includes('diff') ||
    toolName.includes('changed') ||
    toolName === 'get_file_history' ||
    toolName === 'get_contributors' ||
    toolName === 'get_code_hotspots'
  ) {
    return 'Git Intelligence';
  }
  if (
    toolName.includes('token') ||
    toolName.includes('optimize')
  ) {
    return 'Tokens & Compression';
  }
  if (toolName.includes('session') || toolName.includes('message') || toolName.includes('conversation')) {
    return 'Sessions';
  }
  return 'Projects & Monorepo';
}

export function formatNumber(n: number): string {
  return new Intl.NumberFormat('en-US').format(n);
}
