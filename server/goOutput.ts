/**
 * Readers for the text and JSON emitted by the Go MCP server. Pure functions:
 * they reshape Go output for the workbench and never analyse source themselves.
 */

export interface SourceSymbol {
  name: string;
  qualifiedName: string;
  kind: string;
  exported: boolean;
  line: number;
  endLine: number;
  signature: string;
  doc: string;
}

export interface FileContext {
  language: string;
  /** Local files this file depends on. */
  imports: string[];
  exports: string[];
  dependents: string[];
  symbols: SourceSymbol[];
}

function symbolName(signature: string): { name: string; qualifiedName: string } {
  const goMethod = signature.match(
    /^func\s*\(\s*(?:\w+\s+)?\*?([A-Za-z_]\w*)(?:\[[^\]]*\])?\s*\)\s*([A-Za-z_]\w*)/
  );
  if (goMethod) return { name: goMethod[2], qualifiedName: `${goMethod[1]}.${goMethod[2]}` };

  const match =
    signature.match(
      /\b(?:func|function|def|fn|fun|class|interface|struct|type|enum|trait|record|object|message|service|rpc|const|let|var|val|module|namespace)\b\s*\*?\s*([A-Za-z_$][\w$]*)/
    ) ??
    signature.match(/^CREATE\s+(?:OR\s+REPLACE\s+)?\w+\s+(?:IF\s+NOT\s+EXISTS\s+)?([\w."`]+)/i) ??
    signature.match(/([A-Za-z_$][\w$]*)\s*(?:<[^()]*>)?\s*\(/) ??
    signature.match(/([A-Za-z_$][\w$]*)/);
  const name = match?.[1] ?? signature;
  return { name, qualifiedName: name };
}

/** Parses the text returned by the `get_file_context` tool. */
export function parseFileContext(text: string): FileContext {
  const context: FileContext = { language: '', imports: [], exports: [], dependents: [], symbols: [] };
  let section = '';

  for (const line of text.split(/\r?\n/)) {
    const header = line.match(/^(Imports|Exports|Depends on \(local files\)|Used by|Symbols|Recent commits):$/);
    if (header) {
      section = header[1];
      continue;
    }
    if (!section) {
      const language = line.match(/^Language:\s*(.+?)\s*$/);
      if (language) context.language = language[1];
      continue;
    }
    if (section === 'Symbols') {
      // "  - [kind] signature (L1-2)", or "  - kind Qualified.Name (L1)" without a signature.
      const symbol = line.match(/^ {2}- (?:\[([^\]]+)\] (.+)|(\S+) (.+)) \(L(\d+)(?:-(\d+))?\)$/);
      if (symbol) {
        const signature = symbol[2] ?? '';
        const names = signature ? symbolName(signature) : { name: symbol[4], qualifiedName: symbol[4] };
        const start = Number(symbol[5]);
        context.symbols.push({
          ...names,
          kind: symbol[1] ?? symbol[3],
          exported: false,
          line: start,
          endLine: symbol[6] ? Number(symbol[6]) : start,
          signature,
          doc: '',
        });
        continue;
      }
      const last = context.symbols[context.symbols.length - 1];
      const doc = line.trim();
      if (last && doc) last.doc = last.doc ? `${last.doc} ${doc}` : doc;
      continue;
    }

    const item = line.match(/^ {2}- (.+?)\s*$/);
    if (!item) continue;
    if (section === 'Depends on (local files)') context.imports.push(item[1]);
    else if (section === 'Used by') context.dependents.push(item[1]);
    else if (section === 'Exports') context.exports.push(item[1]);
  }

  const exported = new Set(context.exports);
  for (const symbol of context.symbols) {
    symbol.exported = exported.has(symbol.name) || exported.has(symbol.qualifiedName);
  }
  return context;
}

export interface RepositoryAuditReport {
  workspace: string;
  indexedFiles: number;
  estimatedTokens: number;
  tokenEstimator: string;
  storagePersistent: boolean;
  storagePersistIssue: string;
  importCycles: string[][];
  heuristicAudit: {
    filesScanned: number;
    securityCount: number;
    qualityCount: number;
    styleCount: number;
    note: string;
  };
  largestFiles: Array<{ path: string; tokens: number }>;
}

type JsonObject = Record<string, unknown>;

function asObject(value: unknown, label: string): JsonObject {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error(`Unexpected Go output: ${label} is not an object`);
  }
  return value as JsonObject;
}

function asNumber(source: JsonObject, key: string): number {
  const value = source[key];
  if (typeof value !== 'number') throw new Error(`Unexpected Go output: "${key}" is not a number`);
  return value;
}

function asString(source: JsonObject, key: string): string {
  const value = source[key];
  return typeof value === 'string' ? value : '';
}

/** Go encodes a nil slice as null, so null is an empty list but a missing key is an error. */
function asList(source: JsonObject, key: string): unknown[] {
  const value = source[key];
  if (value === null) return [];
  if (!Array.isArray(value)) throw new Error(`Unexpected Go output: "${key}" is not a list`);
  return value;
}

function asStringList(value: unknown, label: string): string[] {
  if (value === null) return [];
  if (!Array.isArray(value) || !value.every((item) => typeof item === 'string')) {
    throw new Error(`Unexpected Go output: ${label} is not a list of strings`);
  }
  return value as string[];
}

function parseJsonObject(text: string, label: string): JsonObject {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new Error(`Unexpected Go output: ${label} did not return JSON. ${text.slice(0, 200)}`.trim());
  }
  return asObject(parsed, label);
}

/** Parses the `repoquiver://audit` resource. Throws instead of inventing zeros. */
export function parseAuditReport(text: string): RepositoryAuditReport {
  const raw = parseJsonObject(text, 'repoquiver://audit');
  const heuristic = asObject(raw.heuristicAudit, '"heuristicAudit"');
  return {
    workspace: asString(raw, 'workspace'),
    indexedFiles: asNumber(raw, 'indexedFiles'),
    estimatedTokens: asNumber(raw, 'estimatedTokens'),
    tokenEstimator: asString(raw, 'tokenEstimator'),
    storagePersistent: raw.storagePersistent === true,
    storagePersistIssue: asString(raw, 'storagePersistIssue'),
    importCycles: asList(raw, 'importCycles').map((cycle) => asStringList(cycle, 'an import cycle')),
    heuristicAudit: {
      filesScanned: asNumber(heuristic, 'filesScanned'),
      securityCount: asNumber(heuristic, 'securityCount'),
      qualityCount: asNumber(heuristic, 'qualityCount'),
      styleCount: asNumber(heuristic, 'styleCount'),
      note: asString(heuristic, 'note'),
    },
    largestFiles: asList(raw, 'largestFiles').map((entry) => {
      const file = asObject(entry, 'a "largestFiles" entry');
      const filePath = file.path ?? file.Path;
      const tokens = file.tokens ?? file.Tokens;
      if (typeof filePath !== 'string' || typeof tokens !== 'number') {
        throw new Error('Unexpected Go output: a "largestFiles" entry lacks a path or token count');
      }
      return { path: filePath, tokens };
    }),
  };
}

export interface SyncEventRecord {
  timestamp: string;
  summary: string;
  touchedFiles: string[];
  findingsCount: number;
  cycleCount: number;
  affectedTests: number;
  durationMs: number;
}

/** Parses the `repoquiver://sync-history` resource: `{ "events": [...] }`. */
export function parseSyncHistory(text: string): SyncEventRecord[] {
  const raw = parseJsonObject(text, 'repoquiver://sync-history');
  return asList(raw, 'events').map((entry) => {
    const event = asObject(entry, 'a sync event');
    return {
      timestamp: asString(event, 'timestamp'),
      summary: asString(event, 'summary'),
      touchedFiles: asStringList(event.touchedFiles ?? null, '"touchedFiles"'),
      findingsCount: asNumber(event, 'findingsCount'),
      cycleCount: asNumber(event, 'cycleCount'),
      affectedTests: asNumber(event, 'affectedTests'),
      durationMs: asNumber(event, 'durationMs'),
    };
  });
}
