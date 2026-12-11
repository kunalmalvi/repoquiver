import { execFile } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

const MAX_FILE_BYTES = 512 * 1024;
const MAX_INDEXED_FILES = 3000;
const SKIP_DIRS = new Set([
  'node_modules',
  '.git',
  'dist',
  'build',
  'vendor',
  'target',
  '__pycache__',
  '.next',
  '.nuxt',
  '.cache',
  '.venv',
  'venv',
  'coverage',
  'bin',
]);

const EXT_TO_LANG: Record<string, { code: string; name: string }> = {
  '.go': { code: 'go', name: 'Go' },
  '.ts': { code: 'ts', name: 'TypeScript' },
  '.tsx': { code: 'ts', name: 'TypeScript' },
  '.mts': { code: 'ts', name: 'TypeScript' },
  '.js': { code: 'js', name: 'JavaScript' },
  '.jsx': { code: 'js', name: 'JavaScript' },
  '.mjs': { code: 'js', name: 'JavaScript' },
  '.cjs': { code: 'js', name: 'JavaScript' },
  '.py': { code: 'py', name: 'Python' },
  '.rs': { code: 'rs', name: 'Rust' },
  '.java': { code: 'java', name: 'Java' },
  '.c': { code: 'c', name: 'C' },
  '.h': { code: 'c', name: 'C' },
  '.cpp': { code: 'cpp', name: 'C++' },
  '.cc': { code: 'cpp', name: 'C++' },
  '.hpp': { code: 'cpp', name: 'C++' },
  '.cs': { code: 'cs', name: 'C#' },
  '.rb': { code: 'rb', name: 'Ruby' },
  '.php': { code: 'php', name: 'PHP' },
  '.kt': { code: 'kt', name: 'Kotlin' },
  '.swift': { code: 'swift', name: 'Swift' },
  '.proto': { code: 'proto', name: 'Protobuf' },
  '.graphql': { code: 'graphql', name: 'GraphQL' },
  '.gql': { code: 'graphql', name: 'GraphQL' },
  '.sql': { code: 'sql', name: 'SQL' },
};

const CONCEPT_MAP: Record<string, string[]> = {
  authentication: ['auth', 'login', 'logout', 'token', 'jwt', 'oauth', 'session', 'password', 'credential'],
  database: ['db', 'sql', 'query', 'badger', 'storage', 'store', 'repo', 'index', 'schema', 'migration'],
  networking: ['http', 'server', 'client', 'request', 'response', 'route', 'endpoint', 'socket', 'rpc', 'mcp'],
  parsing: ['parse', 'parser', 'ast', 'token', 'lexer', 'regex', 'symbol', 'signature'],
  graph: ['graph', 'node', 'edge', 'pagerank', 'rank', 'dependent', 'dependency', 'impact', 'import'],
  testing: ['test', 'assert', 'mock', 'expect', 'benchmark', 'fixture'],
  caching: ['cache', 'memo', 'ttl', 'evict', 'buffer', 'pool'],
  error: ['error', 'err', 'recover', 'panic', 'exception', 'retry', 'timeout', 'fallback'],
  security: ['secret', 'inject', 'sanitize', 'escape', 'tls', 'crypto', 'hash', 'validate', 'permission'],
};

export interface IndexedSymbol {
  name: string;
  qualifiedName: string;
  kind: string;
  exported: boolean;
  line: number;
  endLine: number;
  signature: string;
  doc: string;
}

export interface FilePatternFinding {
  category: string;
  severity: 'error' | 'warning' | 'info';
  pattern: string;
  line: number;
  content: string;
}

export interface FileComplexityEntry {
  name: string;
  line: number;
  complexity: number;
}

export interface RepositoryAuditResult {
  scannedFiles: number;
  durationMs: number;
  findings: Array<{
    file: string;
    line: number;
    category: string;
    severity: 'error' | 'warning' | 'info';
    pattern: string;
    content: string;
  }>;
  countsBySeverity: { error: number; warning: number; info: number };
  complexityHotspots: Array<{
    file: string;
    name: string;
    line: number;
    complexity: number;
    language: string;
  }>;
  circularDependencies: string[][];
  orphanFiles: Array<{ path: string; language: string; lines: number; symbols: number }>;
  directories: Array<{ directory: string; files: number; symbols: number; tokens: number }>;
}

export interface IndexedFile {
  relPath: string;
  absPath: string;
  langCode: string;
  langName: string;
  sizeBytes: number;
  tokens: number;
  mtimeMs: number;
  content: string;
  lines: string[];
  symbols: IndexedSymbol[];
  rawImports: string[];
  exports: string[];
  resolvedImports: string[];
  cachedFindings?: FilePatternFinding[];
  cachedComplexity?: FileComplexityEntry[];
}

interface SessionRecord {
  id: string;
  projectId: string;
  createdAt: string;
  updatedAt: string;
  messages: Array<{ role: string; content: string; time: string }>;
}

interface ProjectRecord {
  name: string;
  path: string;
  language: string;
  lastIndexed?: string;
  indexedFiles: number;
  sessionCount: number;
  lastSession?: string;
  lastWork?: string;
}

export interface SyncEvent {
  id: string;
  projectPath: string;
  timestamp: string;
  trigger: 'auto-watch' | 'mcp-harness' | 'post-edit-hook' | 'manual';
  filesChanged: string[];
  added: number;
  updated: number;
  removed: number;
  symbolsIndexed: number;
  issuesFound: number;
  cyclesFound: number;
  affectedTests: number;
  summary: string;
  memoryRecorded: boolean;
  durationMs: number;
}

interface StateStore {
  sessions: Record<string, SessionRecord>;
  projects: Record<string, ProjectRecord>;
  syncEvents: SyncEvent[];
}

function toPosix(p: string): string {
  return p.split(path.sep).join('/');
}

function estimateTokens(text: string): number {
  return Math.max(1, Math.ceil(text.length / 4));
}

function isTestFile(relPath: string): boolean {
  const lower = relPath.toLowerCase();
  return (
    lower.endsWith('_test.go') ||
    lower.includes('.test.') ||
    lower.includes('.spec.') ||
    lower.startsWith('test_') ||
    lower.includes('/tests/') ||
    lower.includes('/__tests__/')
  );
}

function globToRegExp(pattern: string): RegExp {
  const escaped = pattern
    .replace(/[.+^${}()|[\]\\]/g, '\\$&')
    .replace(/\*/g, '.*')
    .replace(/\?/g, '.');
  return new RegExp(escaped, 'i');
}

function findBlockEndLine(lines: string[], startIdx: number, langCode: string): number {
  if (langCode === 'py') {
    const startLine = lines[startIdx] ?? '';
    const baseIndent = startLine.search(/\S/);
    let endIdx = startIdx;
    for (let i = startIdx + 1; i < Math.min(lines.length, startIdx + 250); i++) {
      const trimmed = lines[i].trim();
      if (!trimmed || trimmed.startsWith('#')) continue;
      const indent = lines[i].search(/\S/);
      if (indent <= baseIndent) break;
      endIdx = i;
    }
    return endIdx + 1;
  }

  let depth = 0;
  let opened = false;
  for (let i = startIdx; i < Math.min(lines.length, startIdx + 300); i++) {
    const line = lines[i];
    for (let c = 0; c < line.length; c++) {
      const ch = line[c];
      if (ch === '{') {
        depth++;
        opened = true;
      } else if (ch === '}') {
        depth--;
        if (opened && depth <= 0) {
          return i + 1;
        }
      }
    }
    if (!opened && i > startIdx + 3 && line.trim().endsWith(';')) {
      return i + 1;
    }
  }
  return startIdx + 1;
}

function extractLeadingDoc(lines: string[], idx: number): string {
  const docs: string[] = [];
  for (let i = idx - 1; i >= Math.max(0, idx - 6); i--) {
    const trimmed = lines[i].trim();
    if (trimmed.startsWith('//')) {
      docs.unshift(trimmed.replace(/^\/\/+\s?/, ''));
    } else if (trimmed.startsWith('#') && !trimmed.startsWith('#!')) {
      docs.unshift(trimmed.replace(/^#+\s?/, ''));
    } else if (trimmed.startsWith('*') || trimmed.startsWith('/**') || trimmed.endsWith('*/')) {
      const cleaned = trimmed.replace(/^\/\*\*?/, '').replace(/\*\/$/, '').replace(/^\*\s?/, '').trim();
      if (cleaned) docs.unshift(cleaned);
    } else if (trimmed === '') {
      if (docs.length > 0) break;
    } else {
      break;
    }
  }
  return docs.join(' ').slice(0, 220);
}

function parseFileSymbolsAndImports(
  content: string,
  lines: string[],
  langCode: string
): { symbols: IndexedSymbol[]; imports: string[]; exports: string[] } {
  const symbols: IndexedSymbol[] = [];
  const imports = new Set<string>();
  const exports = new Set<string>();

  if (langCode === 'go') {
    let inImportBlock = false;
    for (let i = 0; i < lines.length; i++) {
      const trimmed = lines[i].trim();
      if (trimmed.startsWith('import (')) {
        inImportBlock = true;
        continue;
      }
      if (inImportBlock) {
        if (trimmed === ')') {
          inImportBlock = false;
          continue;
        }
        const m = trimmed.match(/"([^"]+)"/);
        if (m) imports.add(m[1]);
        continue;
      }
      const singleImp = trimmed.match(/^import\s+(?:[A-Za-z0-9_.]+\s+)?"([^"]+)"/);
      if (singleImp) {
        imports.add(singleImp[1]);
        continue;
      }

      const methodMatch = trimmed.match(/^func\s+\(\s*[A-Za-z0-9_]+\s+\*?([A-Za-z0-9_]+)(?:\[[^\]]+\])?\s*\)\s+([A-Za-z0-9_]+)\s*\(/);
      if (methodMatch) {
        const recv = methodMatch[1];
        const name = methodMatch[2];
        const exported = /^[A-Z]/.test(name);
        if (exported) exports.add(`${recv}.${name}`);
        symbols.push({
          name,
          qualifiedName: `${recv}.${name}`,
          kind: 'method',
          exported,
          line: i + 1,
          endLine: findBlockEndLine(lines, i, langCode),
          signature: trimmed.replace(/\s*\{$/, ''),
          doc: extractLeadingDoc(lines, i),
        });
        continue;
      }

      const funcMatch = trimmed.match(/^func\s+([A-Za-z0-9_]+)\s*(?:\[[^\]]+\])?\s*\(/);
      if (funcMatch) {
        const name = funcMatch[1];
        const exported = /^[A-Z]/.test(name);
        if (exported) exports.add(name);
        symbols.push({
          name,
          qualifiedName: name,
          kind: 'function',
          exported,
          line: i + 1,
          endLine: findBlockEndLine(lines, i, langCode),
          signature: trimmed.replace(/\s*\{$/, ''),
          doc: extractLeadingDoc(lines, i),
        });
        continue;
      }

      const typeMatch = trimmed.match(/^type\s+([A-Za-z0-9_]+)(?:\[[^\]]+\])?\s+(struct|interface|\S+)/);
      if (typeMatch) {
        const name = typeMatch[1];
        const kind = typeMatch[2] === 'struct' || typeMatch[2] === 'interface' ? typeMatch[2] : 'type';
        const exported = /^[A-Z]/.test(name);
        if (exported) exports.add(name);
        symbols.push({
          name,
          qualifiedName: name,
          kind,
          exported,
          line: i + 1,
          endLine: findBlockEndLine(lines, i, langCode),
          signature: trimmed.replace(/\s*\{$/, ''),
          doc: extractLeadingDoc(lines, i),
        });
      }
    }
    return { symbols, imports: Array.from(imports), exports: Array.from(exports) };
  }

  if (langCode === 'ts' || langCode === 'js') {
    for (let i = 0; i < lines.length; i++) {
      const trimmed = lines[i].trim();
      const impMatch = trimmed.match(/(?:from|import)\s+['"]([^'"]+)['"]/) || trimmed.match(/require\(\s*['"]([^'"]+)['"]\s*\)/);
      if (impMatch) imports.add(impMatch[1]);

      const fnMatch = trimmed.match(/^(export\s+)?(?:default\s+)?(?:async\s+)?function\s+([A-Za-z0-9_$]+)\s*(?:<[^>]+>)?\s*\(/);
      if (fnMatch) {
        const exported = Boolean(fnMatch[1]);
        const name = fnMatch[2];
        if (exported) exports.add(name);
        symbols.push({
          name,
          qualifiedName: name,
          kind: 'function',
          exported,
          line: i + 1,
          endLine: findBlockEndLine(lines, i, langCode),
          signature: trimmed.replace(/\s*\{$/, ''),
          doc: extractLeadingDoc(lines, i),
        });
        continue;
      }

      const classMatch = trimmed.match(/^(export\s+)?(?:default\s+)?(?:abstract\s+)?(class|interface|type|enum)\s+([A-Za-z0-9_$]+)/);
      if (classMatch) {
        const exported = Boolean(classMatch[1]);
        const kind = classMatch[2];
        const name = classMatch[3];
        if (exported) exports.add(name);
        symbols.push({
          name,
          qualifiedName: name,
          kind,
          exported,
          line: i + 1,
          endLine: findBlockEndLine(lines, i, langCode),
          signature: trimmed.replace(/\s*\{$/, ''),
          doc: extractLeadingDoc(lines, i),
        });
        continue;
      }

      const constFnMatch = trimmed.match(/^(export\s+)?const\s+([A-Za-z0-9_$]+)\s*(?::[^=]+)?=\s*(?:async\s+)?(?:\([^)]*\)|[A-Za-z0-9_$]+)\s*=>/);
      if (constFnMatch) {
        const exported = Boolean(constFnMatch[1]);
        const name = constFnMatch[2];
        if (exported) exports.add(name);
        symbols.push({
          name,
          qualifiedName: name,
          kind: 'function',
          exported,
          line: i + 1,
          endLine: findBlockEndLine(lines, i, langCode),
          signature: trimmed.replace(/\s*\{$/, ''),
          doc: extractLeadingDoc(lines, i),
        });
      }
    }
    return { symbols, imports: Array.from(imports), exports: Array.from(exports) };
  }

  if (langCode === 'py') {
    let currentClass = '';
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      const trimmed = line.trim();
      const imp = trimmed.match(/^(?:from\s+([A-Za-z0-9_.]+)\s+import|import\s+([A-Za-z0-9_.]+))/);
      if (imp) imports.add(imp[1] || imp[2]);

      const cls = line.match(/^class\s+([A-Za-z0-9_]+)/);
      if (cls) {
        currentClass = cls[1];
        const exported = !currentClass.startsWith('_');
        if (exported) exports.add(currentClass);
        symbols.push({
          name: currentClass,
          qualifiedName: currentClass,
          kind: 'class',
          exported,
          line: i + 1,
          endLine: findBlockEndLine(lines, i, langCode),
          signature: trimmed.replace(/:$/, ''),
          doc: extractLeadingDoc(lines, i),
        });
        continue;
      }

      const fn = line.match(/^(\s*)(?:async\s+)?def\s+([A-Za-z0-9_]+)\s*\(/);
      if (fn) {
        const indent = fn[1].length;
        const name = fn[2];
        if (indent === 0) currentClass = '';
        const qName = indent > 0 && currentClass ? `${currentClass}.${name}` : name;
        const exported = !name.startsWith('_');
        if (exported && indent === 0) exports.add(name);
        symbols.push({
          name,
          qualifiedName: qName,
          kind: indent > 0 && currentClass ? 'method' : 'function',
          exported,
          line: i + 1,
          endLine: findBlockEndLine(lines, i, langCode),
          signature: trimmed.replace(/:$/, ''),
          doc: extractLeadingDoc(lines, i),
        });
      }
    }
    return { symbols, imports: Array.from(imports), exports: Array.from(exports) };
  }

  // Generic parser for Rust, Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL
  for (let i = 0; i < lines.length; i++) {
    const trimmed = lines[i].trim();
    const useMatch = trimmed.match(/^(?:use|import|#include|require)\s+["'<]?([A-Za-z0-9_./:-]+)/);
    if (useMatch) imports.add(useMatch[1]);

    const symMatch =
      trimmed.match(/^(pub\s+)?(?:async\s+)?(fn|struct|enum|trait|type)\s+([A-Za-z0-9_]+)/) ||
      trimmed.match(/^(public\s+|export\s+)?(?:static\s+)?(?:final\s+)?(class|interface|enum|record|struct|protocol|func|def|message|service)\s+([A-Za-z0-9_]+)/);
    if (symMatch) {
      const exported = Boolean(symMatch[1]) || /^[A-Z]/.test(symMatch[3]);
      const rawKind = symMatch[2];
      const kind = rawKind === 'fn' || rawKind === 'func' || rawKind === 'def' ? 'function' : rawKind;
      const name = symMatch[3];
      if (exported) exports.add(name);
      symbols.push({
        name,
        qualifiedName: name,
        kind,
        exported,
        line: i + 1,
        endLine: findBlockEndLine(lines, i, langCode),
        signature: trimmed.replace(/\s*\{$/, ''),
        doc: extractLeadingDoc(lines, i),
      });
    }
  }
  void content;
  return { symbols, imports: Array.from(imports), exports: Array.from(exports) };
}

function stripCommentsAndStrings(line: string): string {
  return line
    .replace(/`[^`]*`/g, '""')
    .replace(/"(?:\\.|[^"\\])*"/g, '""')
    .replace(/'(?:\\.|[^'\\])*'/g, "''")
    .replace(/\/\/.*$/, '');
}

function computeCyclomaticComplexity(content: string): Array<{ name: string; line: number; complexity: number }> {
  const lines = content.split('\n');
  const results: Array<{ name: string; line: number; complexity: number }> = [];
  const fnRe = /(?:^|\s)(?:func\s+(?:\([^)]+\)\s+)?|function\s+|def\s+|fn\s+)([A-Za-z0-9_]+)\s*\(/;
  const branchRe = /\b(if|else\s+if|for|while|case|catch|&&|\|\||\?)\b|(&&|\|\|)/g;

  for (let i = 0; i < lines.length; i++) {
    const m = lines[i].match(fnRe);
    if (!m) continue;
    const endLine = findBlockEndLine(lines, i, 'go');
    const body = lines.slice(i, endLine).join('\n');
    const branches = body.match(branchRe)?.length ?? 0;
    results.push({ name: m[1], line: i + 1, complexity: 1 + branches });
  }
  return results;
}

interface SecurityPatternFinding {
  category: string;
  severity: 'error' | 'warning' | 'info';
  pattern: string;
  line: number;
  content: string;
}

const SECRET_TOKEN_REDACT_RE =
  /(AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{20,}|xox[baprs]-[0-9A-Za-z-]{10,}|-----BEGIN (?:RSA |EC |DSA |OPENSSH )?PRIVATE KEY-----)/g;
const SECRET_QUOTED_REDACT_RE = /([=:]\s*)(['"])([^'"\s]{8,})(['"])/g;

function redactSecretLine(line: string): string {
  const redacted = line
    .replace(SECRET_TOKEN_REDACT_RE, '[REDACTED]')
    .replace(SECRET_QUOTED_REDACT_RE, '$1$2[REDACTED]$4');
  return redacted === line ? '[REDACTED secret value]' : redacted;
}

export function isSecretFile(relPath: string): boolean {
  const normalized = relPath.replace(/\\/g, '/').trim();
  if (!normalized || normalized === '.') return false;
  const base = path.posix.basename(normalized).toLowerCase();
  if (base === '.env.example' || base === '.env.sample' || base === '.env.template') {
    return false;
  }
  if (base === '.env' || base.startsWith('.env.')) return true;
  if (
    base === '.npmrc' ||
    base === '.pypirc' ||
    base === '.netrc' ||
    base === '.dockercfg' ||
    base === '.htpasswd' ||
    base === 'id_rsa' ||
    base.startsWith('id_rsa.') ||
    base === 'id_ed25519' ||
    base.startsWith('id_ed25519.') ||
    base === 'id_ecdsa' ||
    base === 'id_dsa' ||
    base === 'credentials.json' ||
    base === 'secrets.json' ||
    base === 'secrets.yaml' ||
    base === 'secrets.yml' ||
    base === 'secrets.toml'
  ) {
    return true;
  }
  if (base.startsWith('service-account') && base.endsWith('.json')) return true;
  const ext = path.posix.extname(base).toLowerCase();
  if (ext === '.pem' || ext === '.key' || ext === '.p12' || ext === '.pfx' || ext === '.jks' || ext === '.keystore') {
    return true;
  }
  return false;
}

function scanPatterns(content: string): SecurityPatternFinding[] {
  const findings: SecurityPatternFinding[] = [];
  const rules: Array<{
    category: string;
    severity: 'error' | 'warning' | 'info';
    pattern: string;
    re: RegExp;
  }> = [
    {
      category: 'security',
      severity: 'error',
      pattern: 'HardcodedSecret',
      re: /(?:api[_-]?key|secret|password|token)\s*[:=]\s*["'][A-Za-z0-9_\-]{16,}["']/i,
    },
    {
      category: 'security',
      severity: 'warning',
      pattern: 'SQLInjection',
      re: /(?:Sprintf|format|query)\s*\([^)]*(?:SELECT|INSERT|UPDATE|DELETE)[^\n]*(?:%[svdx]|\$\{)/i,
    },
    {
      category: 'security',
      severity: 'warning',
      pattern: 'UnsafeEval',
      re: /\b(?:eval|new\s+Function)\s*\(/,
    },
    {
      category: 'security',
      severity: 'warning',
      pattern: 'InsecureTLS',
      re: /InsecureSkipVerify\s*:\s*true|NODE_TLS_REJECT_UNAUTHORIZED\s*=\s*['"]0['"]/,
    },
    {
      category: 'security',
      severity: 'warning',
      pattern: 'WeakCrypto',
      re: /\b(?:crypto\/md5|crypto\/sha1|md5\.New|sha1\.New|createHash\(\s*['"](?:md5|sha1)['"]\s*\))/,
    },
    {
      category: 'quality',
      severity: 'warning',
      pattern: 'SwallowedError',
      re: /catch\s*\([^)]*\)\s*\{\s*\}/,
    },
    {
      category: 'maintainability',
      severity: 'info',
      pattern: 'TodoMarker',
      re: /\b(?:TODO|FIXME|HACK|XXX)\b/,
    },
  ];

  const lines = content.split('\n');
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    for (const rule of rules) {
      if (rule.re.test(line)) {
        const snippet = rule.pattern === 'HardcodedSecret' ? redactSecretLine(line.trim()) : line.trim();
        findings.push({
          category: rule.category,
          severity: rule.severity,
          pattern: rule.pattern,
          line: i + 1,
          content: snippet.slice(0, 160),
        });
      }
    }
  }
  return findings;
}

export class NativeRepoQuiverEngine {
  private root: string;
  private files = new Map<string, IndexedFile>();
  private dependents = new Map<string, Set<string>>();
  private lastScanAt = 0;
  private indexVersion = 0;
  private graphBuilt = false;
  private goModuleName = '';
  private goModMtimeMs = -1;
  private stateFilePath: string;
  private watchers = new Map<string, fs.FSWatcher>();
  private watchDebounce: NodeJS.Timeout | null = null;
  private watchActive = false;
  private pendingWatchPaths = new Set<string>();
  private defaultPageRankCache: { version: number; ranks: Map<string, number> } | null = null;
  private auditCache: { version: number; report: RepositoryAuditResult } | null = null;

  constructor(rootDir: string) {
    this.root = path.resolve(rootDir);
    const stateDir = path.join(os.tmpdir(), 'repoquiver-state');
    fs.mkdirSync(stateDir, { recursive: true });
    this.stateFilePath = path.join(stateDir, 'store.json');
  }

  getRoot(): string {
    return this.root;
  }

  getIndexVersion(): number {
    return this.indexVersion;
  }

  getAutoWatchStatus(): { active: boolean; watchedDirs: number; lastScanAt: string | null } {
    return {
      active: this.watchActive,
      watchedDirs: this.watchers.size,
      lastScanAt: this.lastScanAt > 0 ? new Date(this.lastScanAt).toISOString() : null,
    };
  }

  startAutoWatch(): { active: boolean; watchedDirs: number } {
    this.stopAutoWatch();
    const attachDir = (dir: string) => {
      if (this.watchers.has(dir) || this.watchers.size >= 250) return;
      try {
        const w = fs.watch(dir, { persistent: false }, (_eventType, filename) => {
          if (typeof filename === 'string') {
            if (filename.startsWith('.') && filename !== '.github') return;
            const full = path.join(dir, filename);
            const rel = toPosix(path.relative(this.root, full));
            if (rel.split('/').some((seg) => SKIP_DIRS.has(seg))) return;
            try {
              if (fs.existsSync(full) && fs.statSync(full).isDirectory()) {
                attachDir(full);
              }
            } catch {
              // Ignore transient fs race
            }
            const ext = path.extname(filename).toLowerCase();
            if (!EXT_TO_LANG[ext] && ext !== '') return;
            this.pendingWatchPaths.add(rel);
          }
          this.scheduleWatchSync();
        });
        w.on('error', () => {
          w.close();
          this.watchers.delete(dir);
        });
        this.watchers.set(dir, w);
      } catch {
        // Ignore directories that cannot be watched
      }
    };

    const walkDirs = (dir: string) => {
      attachDir(dir);
      let entries: fs.Dirent[];
      try {
        entries = fs.readdirSync(dir, { withFileTypes: true });
      } catch {
        return;
      }
      for (const entry of entries) {
        if (!entry.isDirectory()) continue;
        if (entry.name.startsWith('.') && entry.name !== '.github') continue;
        if (SKIP_DIRS.has(entry.name)) continue;
        walkDirs(path.join(dir, entry.name));
      }
    };

    walkDirs(this.root);
    this.watchActive = this.watchers.size > 0;
    return { active: this.watchActive, watchedDirs: this.watchers.size };
  }

  stopAutoWatch(): void {
    if (this.watchDebounce) {
      clearTimeout(this.watchDebounce);
      this.watchDebounce = null;
    }
    for (const watcher of this.watchers.values()) {
      try {
        watcher.close();
      } catch {
        // Ignore close errors
      }
    }
    this.watchers.clear();
    this.pendingWatchPaths.clear();
    this.watchActive = false;
  }

  private scheduleWatchSync(): void {
    if (this.watchDebounce) clearTimeout(this.watchDebounce);
    this.watchDebounce = setTimeout(() => {
      this.watchDebounce = null;
      const hinted = Array.from(this.pendingWatchPaths);
      this.pendingWatchPaths.clear();
      const scan = this.ensureIndexed(true);
      if (scan.added > 0 || scan.updated > 0 || scan.removed > 0) {
        const touched = scan.changedPaths.length > 0 ? scan.changedPaths : hinted;
        let issueCount = 0;
        for (const rel of touched) {
          const f = this.files.get(rel);
          if (f && !isTestFile(rel)) {
            issueCount += scanPatterns(f.content).filter((p) => p.severity !== 'info').length;
          }
        }
        const totalSymbols = Array.from(this.files.values()).reduce((sum, f) => sum + f.symbols.length, 0);
        this.appendSyncEvent({
          id: `sync_${crypto.randomBytes(4).toString('hex')}`,
          projectPath: this.root,
          timestamp: new Date().toISOString(),
          trigger: 'auto-watch',
          filesChanged: touched.slice(0, 25),
          added: scan.added,
          updated: scan.updated,
          removed: scan.removed,
          symbolsIndexed: totalSymbols,
          issuesFound: issueCount,
          cyclesFound: 0,
          affectedTests: 0,
          summary: `Auto-indexed ${scan.added} added, ${scan.updated} modified, ${scan.removed} removed file(s) on disk`,
          memoryRecorded: false,
          durationMs: scan.durationMs,
        });
      }
    }, 300);
  }

  private loadState(): StateStore {
    try {
      if (fs.existsSync(this.stateFilePath)) {
        const parsed = JSON.parse(fs.readFileSync(this.stateFilePath, 'utf8')) as Partial<StateStore>;
        return {
          sessions: parsed.sessions ?? {},
          projects: parsed.projects ?? {},
          syncEvents: Array.isArray(parsed.syncEvents) ? parsed.syncEvents : [],
        };
      }
    } catch {
      // Recover with empty store
    }
    return { sessions: {}, projects: {}, syncEvents: [] };
  }

  private appendSyncEvent(event: SyncEvent): void {
    try {
      const store = this.loadState();
      store.syncEvents = [event, ...store.syncEvents].slice(0, 80);
      this.saveState(store);
    } catch {
      // Non-fatal
    }
  }

  getSyncEvents(limit = 25): SyncEvent[] {
    const store = this.loadState();
    return store.syncEvents.filter((e) => e.projectPath === this.root).slice(0, limit);
  }

  private saveState(store: StateStore): void {
    fs.writeFileSync(this.stateFilePath, JSON.stringify(store, null, 2), 'utf8');
  }

  private recordProjectStats(): void {
    try {
      const store = this.loadState();
      const langCounts = new Map<string, number>();
      for (const f of this.files.values()) {
        langCounts.set(f.langName, (langCounts.get(f.langName) ?? 0) + 1);
      }
      const primaryLang =
        Array.from(langCounts.entries()).sort((a, b) => b[1] - a[1])[0]?.[0] ?? 'Unknown';
      const existing = store.projects[this.root];
      store.projects[this.root] = {
        name: path.basename(this.root),
        path: this.root,
        language: primaryLang,
        lastIndexed: new Date().toISOString(),
        indexedFiles: this.files.size,
        sessionCount: existing?.sessionCount ?? 0,
        lastSession: existing?.lastSession,
        lastWork: existing?.lastWork,
      };
      this.saveState(store);
    } catch {
      // Non-fatal
    }
  }

  resolveSafePath(inputPath: string, allowDirectory = false): { abs: string; rel: string } {
    const candidate = path.isAbsolute(inputPath)
      ? path.resolve(inputPath)
      : path.resolve(this.root, inputPath || '.');
    const rel = path.relative(this.root, candidate);
    if (rel.startsWith('..') || path.isAbsolute(rel)) {
      throw new Error(`Path escapes project root: ${inputPath}`);
    }
    if (!fs.existsSync(candidate)) {
      throw new Error(`Path does not exist: ${inputPath}`);
    }
    const realRoot = fs.realpathSync(this.root);
    const realCandidate = fs.realpathSync(candidate);
    const realRel = path.relative(realRoot, realCandidate);
    if (realRel.startsWith('..') || path.isAbsolute(realRel)) {
      throw new Error(`Path escapes project root via symlink: ${inputPath}`);
    }
    const stat = fs.statSync(realCandidate);
    if (!allowDirectory && stat.isDirectory()) {
      throw new Error(`Expected a file, got directory: ${inputPath}`);
    }
    const posixRel = rel === '' ? '.' : toPosix(rel);
    if (!allowDirectory && isSecretFile(posixRel)) {
      throw new Error(`Access denied for sensitive credential/secret file: ${posixRel}`);
    }
    return { abs: realCandidate, rel: posixRel };
  }

  ensureIndexed(force = false): {
    added: number;
    updated: number;
    removed: number;
    unchanged: number;
    changedPaths: string[];
    durationMs: number;
  } {
    const now = Date.now();
    if (!force && this.lastScanAt > 0 && now - this.lastScanAt < 4000 && this.files.size > 0) {
      return { added: 0, updated: 0, removed: 0, unchanged: this.files.size, changedPaths: [], durationMs: 0 };
    }
    const started = Date.now();
    const goModChanged = this.detectGoModule();

    const discovered = new Set<string>();
    const changedPaths: string[] = [];
    let added = 0;
    let updated = 0;
    let unchanged = 0;

    const walk = (dir: string) => {
      if (discovered.size >= MAX_INDEXED_FILES) return;
      let entries: fs.Dirent[];
      try {
        entries = fs.readdirSync(dir, { withFileTypes: true });
      } catch {
        return;
      }
      for (const entry of entries) {
        if (discovered.size >= MAX_INDEXED_FILES) return;
        if (entry.name.startsWith('.') && entry.name !== '.github') continue;
        if (entry.isDirectory()) {
          if (SKIP_DIRS.has(entry.name)) continue;
          walk(path.join(dir, entry.name));
          continue;
        }
        if (!entry.isFile()) continue;
        const ext = path.extname(entry.name).toLowerCase();
        const lang = EXT_TO_LANG[ext];
        if (!lang) continue;

        const absPath = path.join(dir, entry.name);
        const relPath = toPosix(path.relative(this.root, absPath));
        if (isSecretFile(relPath)) continue;
        let stat: fs.Stats;
        try {
          stat = fs.statSync(absPath);
        } catch {
          continue;
        }
        if (stat.size === 0 || stat.size > MAX_FILE_BYTES) continue;
        discovered.add(relPath);

        const existing = this.files.get(relPath);
        if (existing && existing.mtimeMs === stat.mtimeMs && existing.sizeBytes === stat.size) {
          unchanged++;
          continue;
        }

        let content: string;
        try {
          content = fs.readFileSync(absPath, 'utf8');
        } catch {
          continue;
        }
        if (content.includes('\u0000')) continue;

        const lines = content.split('\n');
        const parsed = parseFileSymbolsAndImports(content, lines, lang.code);
        this.files.set(relPath, {
          relPath,
          absPath,
          langCode: lang.code,
          langName: lang.name,
          sizeBytes: stat.size,
          tokens: estimateTokens(content),
          mtimeMs: stat.mtimeMs,
          content,
          lines,
          symbols: parsed.symbols,
          rawImports: parsed.imports,
          exports: parsed.exports,
          resolvedImports: [],
        });
        changedPaths.push(relPath);
        if (existing) updated++;
        else added++;
      }
    };

    walk(this.root);

    let removed = 0;
    for (const key of Array.from(this.files.keys())) {
      if (!discovered.has(key)) {
        this.files.delete(key);
        changedPaths.push(key);
        removed++;
      }
    }

    const mutated = added > 0 || updated > 0 || removed > 0 || goModChanged || !this.graphBuilt;
    if (mutated) {
      this.rebuildDependencyGraph();
      this.graphBuilt = true;
      this.indexVersion += 1;
      this.defaultPageRankCache = null;
      this.auditCache = null;
      this.recordProjectStats();
    }
    this.lastScanAt = Date.now();
    return { added, updated, removed, unchanged, changedPaths, durationMs: Date.now() - started };
  }

  private detectGoModule(): boolean {
    const goModPath = path.join(this.root, 'go.mod');
    try {
      if (!fs.existsSync(goModPath)) {
        const changed = this.goModuleName !== '' || this.goModMtimeMs !== -1;
        this.goModuleName = '';
        this.goModMtimeMs = -1;
        return changed;
      }
      const stat = fs.statSync(goModPath);
      if (stat.mtimeMs === this.goModMtimeMs) {
        return false;
      }
      this.goModMtimeMs = stat.mtimeMs;
      const text = fs.readFileSync(goModPath, 'utf8');
      const m = text.match(/^module\s+(\S+)/m);
      const nextMod = m ? m[1].trim() : '';
      const changed = nextMod !== this.goModuleName;
      this.goModuleName = nextMod;
      return changed;
    } catch {
      return false;
    }
  }

  private rebuildDependencyGraph(): void {
    this.dependents.clear();
    const goDirToFiles = new Map<string, string[]>();
    for (const f of this.files.values()) {
      this.dependents.set(f.relPath, new Set());
      if (f.langCode === 'go' && !isTestFile(f.relPath)) {
        const dir = toPosix(path.dirname(f.relPath));
        const arr = goDirToFiles.get(dir) ?? [];
        arr.push(f.relPath);
        goDirToFiles.set(dir, arr);
      }
    }

    for (const file of this.files.values()) {
      const resolved = new Set<string>();
      const dir = path.dirname(file.relPath);

      for (const imp of file.rawImports) {
        if (file.langCode === 'go' && this.goModuleName && imp.startsWith(this.goModuleName + '/')) {
          const pkgDir = imp.slice(this.goModuleName.length + 1);
          const targets = goDirToFiles.get(pkgDir) ?? [];
          for (const t of targets) {
            if (t !== file.relPath) resolved.add(t);
          }
          continue;
        }

        if (imp.startsWith('.')) {
          const base = toPosix(path.normalize(path.join(dir, imp)));
          const candidates = [
            base,
            `${base}.ts`,
            `${base}.tsx`,
            `${base}.js`,
            `${base}.jsx`,
            `${base}.py`,
            `${base}/index.ts`,
            `${base}/index.tsx`,
            `${base}/index.js`,
            base.replace(/\.js$/, '.ts'),
            base.replace(/\.js$/, '.tsx'),
          ];
          for (const c of candidates) {
            if (this.files.has(c) && c !== file.relPath) {
              resolved.add(c);
              break;
            }
          }
        }
      }

      file.resolvedImports = Array.from(resolved).sort();
      for (const target of file.resolvedImports) {
        const set = this.dependents.get(target);
        if (set) set.add(file.relPath);
      }
    }
  }

  private computePageRank(focusFiles: string[] = []): Map<string, number> {
    if (
      focusFiles.length === 0 &&
      this.defaultPageRankCache &&
      this.defaultPageRankCache.version === this.indexVersion
    ) {
      return this.defaultPageRankCache.ranks;
    }

    const nodes = Array.from(this.files.keys());
    const n = nodes.length;
    const result = new Map<string, number>();
    if (n === 0) return result;

    const indexByPath = new Map<string, number>();
    for (let i = 0; i < n; i++) {
      indexByPath.set(nodes[i], i);
    }

    const outgoing: number[][] = new Array(n);
    for (let i = 0; i < n; i++) {
      const resolved = this.files.get(nodes[i])?.resolvedImports ?? [];
      const targets: number[] = [];
      for (const dep of resolved) {
        const idx = indexByPath.get(dep);
        if (idx !== undefined && idx !== i) {
          targets.push(idx);
        }
      }
      outgoing[i] = targets;
    }

    const personalization = new Float64Array(n);
    const validFocus: number[] = [];
    for (const fp of focusFiles) {
      const idx = indexByPath.get(fp);
      if (idx !== undefined) validFocus.push(idx);
    }
    if (validFocus.length > 0) {
      const baseShare = 0.3 / n;
      const focusShare = 0.7 / validFocus.length;
      personalization.fill(baseShare);
      for (const idx of validFocus) {
        personalization[idx] += focusShare;
      }
    } else {
      personalization.fill(1 / n);
    }

    let ranks = new Float64Array(personalization);
    let next = new Float64Array(n);
    const damping = 0.85;
    const tolerance = 1e-6;

    for (let iter = 0; iter < 25; iter++) {
      let dangling = 0;
      for (let i = 0; i < n; i++) {
        next[i] = (1 - damping) * personalization[i];
      }
      for (let i = 0; i < n; i++) {
        const targets = outgoing[i];
        if (targets.length === 0) {
          dangling += ranks[i];
          continue;
        }
        const share = (damping * ranks[i]) / targets.length;
        for (let j = 0; j < targets.length; j++) {
          next[targets[j]] += share;
        }
      }
      if (dangling > 0) {
        const dFactor = damping * dangling;
        for (let i = 0; i < n; i++) {
          next[i] += dFactor * personalization[i];
        }
      }
      let diff = 0;
      for (let i = 0; i < n; i++) {
        diff += Math.abs(next[i] - ranks[i]);
      }
      const swap = ranks;
      ranks = next;
      next = swap;
      if (diff < tolerance) break;
    }

    for (let i = 0; i < n; i++) {
      result.set(nodes[i], ranks[i]);
    }
    if (focusFiles.length === 0) {
      this.defaultPageRankCache = { version: this.indexVersion, ranks: result };
    }
    return result;
  }

  readSourceFile(relPath: string): {
    path: string;
    language: string;
    tokens: number;
    lineCount: number;
    content: string;
    symbols: IndexedSymbol[];
    imports: string[];
    dependents: string[];
  } {
    this.ensureIndexed();
    const { rel } = this.resolveSafePath(relPath, false);
    const indexed = this.files.get(rel);
    if (indexed) {
      return {
        path: indexed.relPath,
        language: indexed.langName,
        tokens: indexed.tokens,
        lineCount: indexed.lines.length,
        content: indexed.content,
        symbols: indexed.symbols,
        imports: indexed.resolvedImports,
        dependents: Array.from(this.dependents.get(indexed.relPath) ?? []).sort(),
      };
    }
    const content = fs.readFileSync(path.join(this.root, rel), 'utf8');
    return {
      path: rel,
      language: path.extname(rel).slice(1) || 'text',
      tokens: estimateTokens(content),
      lineCount: content.split('\n').length,
      content,
      symbols: [],
      imports: [],
      dependents: [],
    };
  }

  runRepositoryAudit(): RepositoryAuditResult {
    const started = Date.now();
    this.ensureIndexed();

    if (this.auditCache && this.auditCache.version === this.indexVersion) {
      return {
        ...this.auditCache.report,
        durationMs: Date.now() - started,
      };
    }

    const findings: RepositoryAuditResult['findings'] = [];
    const countsBySeverity = { error: 0, warning: 0, info: 0 };
    const complexityHotspots: RepositoryAuditResult['complexityHotspots'] = [];
    const orphanFiles: RepositoryAuditResult['orphanFiles'] = [];
    const dirMap = new Map<string, { files: number; symbols: number; tokens: number }>();

    const entryPointRe = /(?:^|\/)(?:main|index|server|app|vite\.config|eslint\.config)\.[a-z]+$/i;

    for (const file of this.files.values()) {
      const dir = toPosix(path.dirname(file.relPath));
      const dEntry = dirMap.get(dir) ?? { files: 0, symbols: 0, tokens: 0 };
      dEntry.files += 1;
      dEntry.symbols += file.symbols.length;
      dEntry.tokens += file.tokens;
      dirMap.set(dir, dEntry);

      const testFile = isTestFile(file.relPath);

      if (!testFile) {
        const fileFindings = (file.cachedFindings ??= scanPatterns(file.content));
        for (const f of fileFindings) {
          countsBySeverity[f.severity] += 1;
          findings.push({
            file: file.relPath,
            line: f.line,
            category: f.category,
            severity: f.severity,
            pattern: f.pattern,
            content: f.content,
          });
        }

        const cxList = (file.cachedComplexity ??= computeCyclomaticComplexity(file.content));
        for (const cx of cxList) {
          if (cx.complexity >= 4) {
            complexityHotspots.push({
              file: file.relPath,
              name: cx.name,
              line: cx.line,
              complexity: cx.complexity,
              language: file.langName,
            });
          }
        }

        const usedByCount = this.dependents.get(file.relPath)?.size ?? 0;
        if (
          usedByCount === 0 &&
          !entryPointRe.test(file.relPath) &&
          !file.relPath.endsWith('.d.ts') &&
          !file.relPath.startsWith('demo/')
        ) {
          orphanFiles.push({
            path: file.relPath,
            language: file.langName,
            lines: file.lines.length,
            symbols: file.symbols.length,
          });
        }
      }
    }

    // Tarjan's Strongly Connected Components to find real circular import cycles
    let indexCounter = 0;
    const indices = new Map<string, number>();
    const lowlink = new Map<string, number>();
    const onStack = new Set<string>();
    const stack: string[] = [];
    const circularDependencies: string[][] = [];

    const strongConnect = (v: string) => {
      indices.set(v, indexCounter);
      lowlink.set(v, indexCounter);
      indexCounter++;
      stack.push(v);
      onStack.add(v);

      const neighbors = this.files.get(v)?.resolvedImports ?? [];
      for (const w of neighbors) {
        if (!this.files.has(w)) continue;
        if (!indices.has(w)) {
          strongConnect(w);
          lowlink.set(v, Math.min(lowlink.get(v)!, lowlink.get(w)!));
        } else if (onStack.has(w)) {
          lowlink.set(v, Math.min(lowlink.get(v)!, indices.get(w)!));
        }
      }

      if (lowlink.get(v) === indices.get(v)) {
        const component: string[] = [];
        let w: string;
        do {
          w = stack.pop()!;
          onStack.delete(w);
          component.push(w);
        } while (w !== v);
        if (component.length > 1) {
          component.sort();
          circularDependencies.push(component);
        }
      }
    };

    for (const relPath of this.files.keys()) {
      if (!indices.has(relPath)) strongConnect(relPath);
    }

    const sevOrder = { error: 0, warning: 1, info: 2 };
    findings.sort(
      (a, b) =>
        sevOrder[a.severity] - sevOrder[b.severity] ||
        a.file.localeCompare(b.file) ||
        a.line - b.line
    );
    complexityHotspots.sort(
      (a, b) => b.complexity - a.complexity || a.file.localeCompare(b.file)
    );
    orphanFiles.sort((a, b) => b.lines - a.lines || a.path.localeCompare(b.path));
    const directories = Array.from(dirMap.entries())
      .map(([directory, info]) => ({ directory, ...info }))
      .sort((a, b) => b.tokens - a.tokens || a.directory.localeCompare(b.directory));

    const report: RepositoryAuditResult = {
      scannedFiles: this.files.size,
      durationMs: Date.now() - started,
      findings: findings.slice(0, 150),
      countsBySeverity,
      complexityHotspots: complexityHotspots.slice(0, 25),
      circularDependencies,
      orphanFiles: orphanFiles.slice(0, 30),
      directories,
    };
    this.auditCache = { version: this.indexVersion, report };
    return report;
  }

  private async runGit(args: string[]): Promise<string> {
    const { stdout } = await execFileAsync('git', args, {
      cwd: this.root,
      maxBuffer: 8 * 1024 * 1024,
    });
    return stdout;
  }

  private async isGitRepo(): Promise<boolean> {
    try {
      const out = await this.runGit(['rev-parse', '--is-inside-work-tree']);
      return out.trim() === 'true';
    } catch {
      return false;
    }
  }

  async callTool(
    name: string,
    args: Record<string, unknown>
  ): Promise<{ text: string; isError: boolean }> {
    const str = (key: string, def = '') =>
      typeof args[key] === 'string' && args[key].trim() !== '' ? args[key].trim() : def;
    const num = (key: string, def: number, min: number, max: number) => {
      const raw = Number(args[key]);
      if (!Number.isFinite(raw) || raw === 0) return def;
      return Math.max(min, Math.min(max, Math.floor(raw)));
    };
    const bool = (key: string, def: boolean) => {
      if (typeof args[key] === 'boolean') return args[key];
      if (args[key] === 'true') return true;
      if (args[key] === 'false') return false;
      return def;
    };

    try {
      switch (name) {
        case 'get_token_stats': {
          this.ensureIndexed();
          let totalBytes = 0;
          let totalTokens = 0;
          const byLang = new Map<string, number>();
          const all = Array.from(this.files.values());
          for (const f of all) {
            totalBytes += f.sizeBytes;
            totalTokens += f.tokens;
            byLang.set(f.langName, (byLang.get(f.langName) ?? 0) + 1);
          }
          const langs = Array.from(byLang.entries())
            .sort((a, b) => a[0].localeCompare(b[0]))
            .map(([l, c]) => `${l} ${c}`)
            .join(', ');
          const largest = [...all]
            .sort((a, b) => b.tokens - a.tokens)
            .slice(0, 5)
            .map((f) => `  - ${f.relPath} (~${f.tokens} tokens)`)
            .join('\n');
          return {
            isError: false,
            text: [
              `Index for ${this.root}`,
              '',
              `Indexed files: ${all.length}`,
              `Source size: ${totalBytes >> 10} KiB`,
              `Estimated tokens (all files): ~${totalTokens}`,
              langs ? `Languages: ${langs}` : '',
              largest ? `\nLargest files:\n${largest}` : '',
              `\nLast full scan: ${new Date(this.lastScanAt).toISOString()}`,
              'Persistence: live filesystem index',
            ]
              .filter(Boolean)
              .join('\n'),
          };
        }

        case 'get_project_graph': {
          this.ensureIndexed();
          const limit = num('limit', 100, 1, 2000);
          const scope = str('scope');
          const all = Array.from(this.files.values())
            .filter((f) => !scope || f.relPath === scope || f.relPath.startsWith(`${scope}/`))
            .sort((a, b) => a.relPath.localeCompare(b.relPath));

          const byDir = new Map<string, number>();
          for (const f of all) {
            const d = toPosix(path.dirname(f.relPath));
            byDir.set(d, (byDir.get(d) ?? 0) + 1);
          }

          const dirLines = Array.from(byDir.entries())
            .sort((a, b) => a[0].localeCompare(b[0]))
            .map(([d, c]) => `  ${d}/ (${c} files)`)
            .join('\n');

          const fileLines = all
            .slice(0, limit)
            .map(
              (f) =>
                `- ${f.relPath} [${f.langName}] ${f.symbols.length} symbols, imports ${f.resolvedImports.length} local, used by ${this.dependents.get(f.relPath)?.size ?? 0}`
            )
            .join('\n');

          return {
            isError: false,
            text: `Project graph for ${this.root}: ${all.length} files\n\nDirectories:\n${dirLines}\n\nFiles:\n${fileLines}`,
          };
        }

        case 'get_repo_map': {
          this.ensureIndexed();
          const scope = str('scope');
          const maxTokens = num('max_tokens', 3000, 300, 30000);
          const maxFiles = num('max_files', 40, 1, 150);
          const focusFiles = str('focus_files')
            .split(',')
            .map((s) => s.trim())
            .filter(Boolean);

          const ranks = this.computePageRank(focusFiles);
          const candidates = Array.from(this.files.values())
            .filter((f) => !scope || f.relPath === scope || f.relPath.startsWith(`${scope}/`))
            .sort((a, b) => {
              const scoreA = (ranks.get(a.relPath) ?? 0) + (this.dependents.get(a.relPath)?.size ?? 0) * 0.02;
              const scoreB = (ranks.get(b.relPath) ?? 0) + (this.dependents.get(b.relPath)?.size ?? 0) * 0.02;
              return scoreB - scoreA || a.relPath.localeCompare(b.relPath);
            });

          const header = `# Repository Map (${scope || 'project'} — ${candidates.length} indexed files, ranked by architectural centrality)\n`;
          const out: string[] = [header];
          let usedTokens = estimateTokens(header);
          let included = 0;

          for (const file of candidates) {
            if (included >= maxFiles) break;
            const usedBy = this.dependents.get(file.relPath)?.size ?? 0;
            const fileLines: string[] = [
              `${file.relPath} [${file.langName} | used by ${usedBy}, imports ${file.resolvedImports.length}]`,
            ];
            const syms = file.symbols.slice(0, 14);
            for (const s of syms) {
              const range = s.endLine > s.line ? `L${s.line}-${s.endLine}` : `L${s.line}`;
              fileLines.push(`  ${s.signature || `${s.kind} ${s.qualifiedName}`} (${range})`);
            }
            if (file.symbols.length > syms.length) {
              fileLines.push(`  ... +${file.symbols.length - syms.length} more symbols`);
            }
            const block = fileLines.join('\n') + '\n';
            const cost = estimateTokens(block);
            if (included > 0 && usedTokens + cost > maxTokens) break;
            out.push(block);
            usedTokens += cost;
            included++;
          }

          if (candidates.length > included) {
            out.push(`... ${candidates.length - included} additional files omitted (raise max_tokens or narrow scope).`);
          }
          return { isError: false, text: out.join('\n') };
        }

        case 'find_symbol': {
          this.ensureIndexed();
          const query = str('query');
          if (!query) return { isError: true, text: 'query is required' };
          const kind = str('kind').toLowerCase();
          const scope = str('scope');
          const lang = str('language').toLowerCase();
          const exportedOnly = bool('exported_only', false);
          const includeBody = bool('include_body', false);
          const limit = num('limit', 20, 1, 100);
          const qLower = query.toLowerCase();

          const matches: Array<{ file: IndexedFile; sym: IndexedSymbol; score: number }> = [];
          for (const file of this.files.values()) {
            if (scope && file.relPath !== scope && !file.relPath.startsWith(`${scope}/`)) continue;
            if (lang && file.langCode !== lang && file.langName.toLowerCase() !== lang) continue;

            for (const sym of file.symbols) {
              if (kind && sym.kind.toLowerCase() !== kind) continue;
              if (exportedOnly && !sym.exported) continue;
              const nameL = sym.name.toLowerCase();
              const qualL = sym.qualifiedName.toLowerCase();
              let score = 0;
              if (nameL === qLower || qualL === qLower) score = 100;
              else if (nameL.startsWith(qLower) || qualL.startsWith(qLower)) score = 70;
              else if (qualL.includes(qLower)) score = 40;
              if (score > 0) {
                if (sym.exported) score += 10;
                if (!isTestFile(file.relPath)) score += 5;
                matches.push({ file, sym, score });
              }
            }
          }

          matches.sort(
            (a, b) =>
              b.score - a.score ||
              a.file.relPath.localeCompare(b.file.relPath) ||
              a.sym.line - b.sym.line
          );
          const top = matches.slice(0, limit);
          if (top.length === 0) {
            return {
              isError: false,
              text: `No symbol definitions found for "${query}". Try a shorter query, remove kind/language filters, or use search_codebase.`,
            };
          }

          const lines: string[] = [`Found ${top.length} symbol definition(s) for "${query}":`];
          top.forEach(({ file, sym }, idx) => {
            const loc = sym.endLine > sym.line ? `L${sym.line}-${sym.endLine}` : `L${sym.line}`;
            const vis = sym.exported ? ' [exported]' : '';
            lines.push(`\n${idx + 1}. ${sym.qualifiedName} (${sym.kind})${vis} — ${file.relPath}:${loc}`);
            if (sym.signature) lines.push(`   ${sym.signature}`);
            if (sym.doc) lines.push(`   // ${sym.doc}`);
            if (includeBody) {
              const end = Math.min(sym.endLine, sym.line + 119);
              const body = file.lines.slice(sym.line - 1, end).join('\n');
              lines.push(`\`\`\`${file.langCode}\n${body}\n\`\`\``);
              if (sym.endLine > end) lines.push('   [body truncated at 120 lines]');
            }
          });
          return { isError: false, text: lines.join('\n') };
        }

        case 'find_references': {
          this.ensureIndexed();
          const symbol = str('symbol');
          if (!symbol) return { isError: true, text: 'symbol is required' };
          const scope = str('scope');
          const definingPathRaw = str('file_path');
          let definingRel = '';
          const importerPriority = new Set<string>();
          if (definingPathRaw) {
            try {
              definingRel = this.resolveSafePath(definingPathRaw, false).rel;
              for (const dep of this.dependents.get(definingRel) ?? []) {
                importerPriority.add(dep);
              }
            } catch {
              definingRel = toPosix(definingPathRaw).replace(/^\.?\//, '');
            }
          }
          const includeTests = bool('include_tests', true);
          const limit = num('limit', 60, 1, 300);
          const baseName = symbol.includes('.') ? symbol.split('.').pop()! : symbol;
          const wordRe = new RegExp(`\\b${baseName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\b`);

          const defs: string[] = [];
          const usages: string[] = [];
          const testRefs: string[] = [];
          const touchedFiles = new Set<string>();

          const orderedFiles = Array.from(this.files.values()).sort((a, b) => {
            const rank = (rel: string) =>
              rel === definingRel ? 0 : importerPriority.has(rel) ? 1 : 2;
            return rank(a.relPath) - rank(b.relPath) || a.relPath.localeCompare(b.relPath);
          });

          for (const file of orderedFiles) {
            if (scope && file.relPath !== scope && !file.relPath.startsWith(`${scope}/`)) continue;
            const testFile = isTestFile(file.relPath);
            if (testFile && !includeTests) continue;

            for (let i = 0; i < file.lines.length; i++) {
              const raw = file.lines[i];
              const clean = stripCommentsAndStrings(raw);
              if (!wordRe.test(clean)) continue;
              const lineNum = i + 1;
              touchedFiles.add(file.relPath);

              const matchingDef = file.symbols.find(
                (s) => s.line === lineNum && (s.name === baseName || s.qualifiedName === symbol)
              );
              if (matchingDef) {
                defs.push(`  - ${file.relPath}:${lineNum}: ${raw.trim()}`);
                continue;
              }

              const enclosing = file.symbols.find((s) => lineNum >= s.line && lineNum <= s.endLine);
              const kind = clean.includes(`${baseName}(`) ? 'call' : 'ref';
              const caller = enclosing ? ` in ${enclosing.qualifiedName}` : '';
              const entry = `  - ${file.relPath}:${lineNum} [${kind}${caller}]: ${raw.trim()}`;
              if (testFile) {
                if (testRefs.length < limit) testRefs.push(entry);
              } else if (usages.length < limit) {
                usages.push(entry);
              }
            }
          }

          const totalHits = defs.length + usages.length + testRefs.length;
          if (totalHits === 0) {
            return { isError: false, text: `No references found for "${symbol}".` };
          }
          const out: string[] = [
            `References for "${symbol}" (${totalHits} total hits across ${touchedFiles.size} files):`,
          ];
          if (defs.length > 0) out.push(`\nDefinitions (${defs.length}):\n${defs.join('\n')}`);
          if (usages.length > 0) out.push(`\nUsages (${usages.length}):\n${usages.join('\n')}`);
          if (testRefs.length > 0) out.push(`\nTest usages (${testRefs.length}):\n${testRefs.join('\n')}`);
          return { isError: false, text: out.join('\n') };
        }

        case 'analyze_impact': {
          this.ensureIndexed();
          const filePath = str('file_path');
          if (!filePath) return { isError: true, text: 'file_path is required' };
          const { rel } = this.resolveSafePath(filePath, false);
          const file = this.files.get(rel);
          if (!file) return { isError: true, text: `File not found in index: ${filePath}` };

          const symbol = str('symbol');
          const depth = num('depth', 3, 1, 6);

          const direct = Array.from(this.dependents.get(rel) ?? []).sort();
          const visited = new Set<string>([rel, ...direct]);
          const transitive: Array<{ path: string; distance: number }> = [];
          let frontier = [...direct];

          for (let d = 2; d <= depth; d++) {
            const nextFrontier: string[] = [];
            for (const f of frontier) {
              for (const dep of this.dependents.get(f) ?? []) {
                if (!visited.has(dep)) {
                  visited.add(dep);
                  transitive.push({ path: dep, distance: d });
                  nextFrontier.push(dep);
                }
              }
            }
            frontier = nextFrontier;
            if (frontier.length === 0) break;
          }

          const affectedTests = new Set<string>();
          for (const candidate of visited) {
            if (isTestFile(candidate)) affectedTests.add(candidate);
          }
          const stem = path.basename(rel, path.extname(rel));
          const dir = toPosix(path.dirname(rel));
          for (const f of this.files.values()) {
            if (!isTestFile(f.relPath)) continue;
            if (toPosix(path.dirname(f.relPath)) === dir && f.relPath.includes(stem)) {
              affectedTests.add(f.relPath);
            }
          }

          const blast = direct.length + transitive.length;
          const risk =
            blast >= 12 ? 'CRITICAL' : blast >= 5 ? 'HIGH' : blast >= 2 ? 'MEDIUM' : 'LOW';

          const out: string[] = [
            `Impact analysis for ${symbol ? `${rel} :: ${symbol}` : rel}`,
            `Risk level: ${risk}`,
            `Direct dependents: ${direct.length} | Transitive dependents: ${transitive.length} | Affected tests: ${affectedTests.size}`,
          ];

          if (!symbol) {
            const exportedSyms = file.symbols.filter((s) => s.exported).slice(0, 15);
            if (exportedSyms.length > 0) {
              out.push('\nExported API surface:');
              for (const s of exportedSyms) {
                out.push(`  - ${s.signature || `${s.kind} ${s.qualifiedName}`} (L${s.line})`);
              }
            }
          }

          if (direct.length > 0) {
            out.push('\nDirect dependents (distance 1):');
            for (const d of direct) out.push(`  - ${d}`);
          }
          if (transitive.length > 0) {
            out.push(`\nTransitive dependents (distance 2..${depth}):`);
            for (const t of transitive.slice(0, 25)) out.push(`  - ${t.path} (distance ${t.distance})`);
          }
          if (symbol) {
            const refRes = await this.callTool('find_references', { symbol, file_path: rel, limit: 25 });
            if (!refRes.isError && refRes.text.includes('Usages')) {
              out.push(`\nSymbol callers & references for "${symbol}":\n${refRes.text}`);
            }
          }
          if (affectedTests.size > 0) {
            out.push('\nAffected tests to run:');
            for (const t of Array.from(affectedTests).sort()) out.push(`  - ${t}`);
          }

          if (await this.isGitRepo()) {
            try {
              const logOut = await this.runGit([
                'log',
                '-n',
                '40',
                '--name-only',
                '--pretty=format:---',
                '--',
                rel,
              ]);
              const commits = logOut.split('---').map((c) => c.trim()).filter(Boolean);
              const counts = new Map<string, number>();
              for (const chunk of commits) {
                for (const line of chunk.split('\n')) {
                  const p = line.trim();
                  if (p && p !== rel) counts.set(p, (counts.get(p) ?? 0) + 1);
                }
              }
              const coupled = Array.from(counts.entries())
                .filter(([, c]) => c >= 2)
                .sort((a, b) => b[1] - a[1])
                .slice(0, 8);
              if (coupled.length > 0) {
                out.push('\nHistorical co-change coupling (files often modified together in git):');
                for (const [p, c] of coupled) {
                  const pct = Math.round((c / Math.max(1, commits.length)) * 100);
                  out.push(`  - ${p} (${c}/${commits.length} commits, ${pct}%)`);
                }
              }
            } catch {
              // Ignore git co-change errors
            }
          }

          return { isError: false, text: out.join('\n') };
        }

        case 'search_codebase': {
          this.ensureIndexed();
          const query = str('query');
          if (!query) return { isError: true, text: 'query is required' };
          const scope = str('scope');
          const lang = str('language').toLowerCase();
          const excludeRaw = str('exclude');
          const excludes = excludeRaw
            ? excludeRaw.split(',').map((p) => globToRegExp(p.trim()))
            : [];
          const isRegex = bool('regex', false);
          const limit = num('limit', 10, 1, 100);

          let matcher: RegExp | null = null;
          if (isRegex) {
            matcher = new RegExp(query, 'i');
          }
          const terms = query
            .toLowerCase()
            .split(/\s+/)
            .filter((t) => t.length > 0);
          const isGlob = !isRegex && (query.includes('*') || query.includes('?'));
          const globRe = isGlob ? globToRegExp(query) : null;

          const scored: Array<{ file: IndexedFile; score: number; hits: Array<{ line: number; text: string }> }> = [];
          for (const file of this.files.values()) {
            if (scope && file.relPath !== scope && !file.relPath.startsWith(`${scope}/`)) continue;
            if (lang && file.langCode !== lang && file.langName.toLowerCase() !== lang) continue;
            if (excludes.some((re) => re.test(file.relPath))) continue;

            if (globRe) {
              if (globRe.test(file.relPath)) {
                scored.push({ file, score: 10, hits: [] });
              }
              continue;
            }

            let score = 0;
            const hits: Array<{ line: number; text: string }> = [];
            if (matcher) {
              for (let i = 0; i < file.lines.length; i++) {
                if (matcher.test(file.lines[i])) {
                  score += 2;
                  if (hits.length < 5) hits.push({ line: i + 1, text: file.lines[i].trim() });
                }
              }
            } else {
              const pathLower = file.relPath.toLowerCase();
              for (const t of terms) {
                if (pathLower.includes(t)) score += 6;
                for (const s of file.symbols) {
                  if (s.qualifiedName.toLowerCase().includes(t)) score += 4;
                }
              }
              for (let i = 0; i < file.lines.length; i++) {
                const lower = file.lines[i].toLowerCase();
                let lineScore = 0;
                for (const t of terms) {
                  if (lower.includes(t)) lineScore++;
                }
                if (lineScore > 0) {
                  score += lineScore;
                  if (hits.length < 5) hits.push({ line: i + 1, text: file.lines[i].trim() });
                }
              }
            }

            if (score > 0) scored.push({ file, score, hits });
          }

          scored.sort((a, b) => b.score - a.score || a.file.relPath.localeCompare(b.file.relPath));
          const top = scored.slice(0, limit);
          if (top.length === 0) {
            return { isError: false, text: `No results for "${query}".` };
          }
          const out: string[] = [`Found ${top.length} results for "${query}":`];
          top.forEach((item, idx) => {
            out.push(`\n${idx + 1}. ${item.file.relPath}`);
            for (const h of item.hits) {
              out.push(`   ${h.line}: ${h.text}`);
            }
          });
          return { isError: false, text: out.join('\n') };
        }

        case 'get_task_context': {
          this.ensureIndexed();
          const task = str('task');
          const anchor = str('file_path');
          if (!task && !anchor) {
            return { isError: true, text: 'provide a task description, a file_path, or both' };
          }
          const scope = str('scope');
          const excludeTests = bool('exclude_tests', false);
          const budget = num('max_tokens', 8000, 500, 100000);
          const maxFiles = num('max_files', 12, 1, 50);

          const words = task
            .toLowerCase()
            .replace(/[^a-z0-9_]+/g, ' ')
            .split(/\s+/)
            .filter((w) => w.length >= 3);

          const scores = new Map<string, number>();
          for (const file of this.files.values()) {
            if (scope && file.relPath !== scope && !file.relPath.startsWith(`${scope}/`)) continue;
            if (excludeTests && isTestFile(file.relPath)) continue;
            let score = 0;
            if (anchor && file.relPath === anchor) score += 100;
            const pathL = file.relPath.toLowerCase();
            const contentL = file.content.toLowerCase();
            for (const w of words) {
              if (pathL.includes(w)) score += 12;
              if (file.symbols.some((s) => s.qualifiedName.toLowerCase().includes(w))) score += 8;
              if (contentL.includes(w)) score += 2;
            }
            if (score > 0) scores.set(file.relPath, score);
          }

          // 1-hop graph expansion from top seeds
          const seeds = Array.from(scores.entries())
            .sort((a, b) => b[1] - a[1])
            .slice(0, 5);
          for (const [seedPath, seedScore] of seeds) {
            const seedFile = this.files.get(seedPath);
            for (const imp of seedFile?.resolvedImports ?? []) {
              if (!excludeTests || !isTestFile(imp)) {
                scores.set(imp, (scores.get(imp) ?? 0) + seedScore * 0.35);
              }
            }
            for (const dep of this.dependents.get(seedPath) ?? []) {
              if (!excludeTests || !isTestFile(dep)) {
                scores.set(dep, (scores.get(dep) ?? 0) + seedScore * 0.25);
              }
            }
          }

          const ranked = Array.from(scores.entries())
            .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
            .slice(0, maxFiles);

          const out: string[] = [`# Task Context: ${task || anchor}\n`];
          let used = estimateTokens(out[0]);
          for (const [rel] of ranked) {
            const file = this.files.get(rel);
            if (!file) continue;
            const fullSection = `## ${file.relPath}\n\`\`\`${file.langCode}\n${file.content}\n\`\`\`\n`;
            const fullCost = estimateTokens(fullSection);
            if (used + fullCost <= budget) {
              out.push(fullSection);
              used += fullCost;
            } else {
              const outline = file.symbols
                .slice(0, 25)
                .map((s) => `// L${s.line}-${s.endLine}: ${s.signature || s.qualifiedName}`)
                .join('\n');
              const outlineSection = `## ${file.relPath}\n\`\`\`${file.langCode}\n// outline (trimmed to fit token budget)\n${outline || file.lines.slice(0, 30).join('\n')}\n\`\`\`\n`;
              const outlineCost = estimateTokens(outlineSection);
              if (used + outlineCost <= budget) {
                out.push(outlineSection);
                used += outlineCost;
              }
            }
          }
          return { isError: false, text: out.join('\n') };
        }

        case 'get_related_files': {
          this.ensureIndexed();
          const filePath = str('file_path');
          if (!filePath) return { isError: true, text: 'file_path is required' };
          const { rel } = this.resolveSafePath(filePath, false);
          const file = this.files.get(rel);
          if (!file) return { isError: true, text: `File not found in index: ${filePath}` };
          const depth = num('depth', 2, 1, 8);
          const direction = str('direction', 'both');

          const collect = (start: string, getNext: (p: string) => string[]) => {
            const seen = new Set<string>([start]);
            const result: Array<{ path: string; distance: number }> = [];
            let frontier = [start];
            for (let d = 1; d <= depth; d++) {
              const next: string[] = [];
              for (const cur of frontier) {
                for (const n of getNext(cur)) {
                  if (!seen.has(n)) {
                    seen.add(n);
                    result.push({ path: n, distance: d });
                    next.push(n);
                  }
                }
              }
              frontier = next;
              if (frontier.length === 0) break;
            }
            return result;
          };

          const deps =
            direction === 'dependents'
              ? []
              : collect(rel, (p) => this.files.get(p)?.resolvedImports ?? []);
          const usedBy =
            direction === 'dependencies'
              ? []
              : collect(rel, (p) => Array.from(this.dependents.get(p) ?? []).sort());

          if (deps.length === 0 && usedBy.length === 0) {
            return {
              isError: false,
              text: `No local files import or are imported by ${rel} (searched depth ${depth}).`,
            };
          }
          const out: string[] = [`Files related to ${rel} (depth ${depth}):`];
          if (deps.length > 0) {
            out.push('\nDepends on:');
            for (const d of deps) out.push(`  - ${d.path} (distance ${d.distance})`);
          }
          if (usedBy.length > 0) {
            out.push('\nUsed by:');
            for (const u of usedBy) out.push(`  - ${u.path} (distance ${u.distance})`);
          }
          return { isError: false, text: out.join('\n') };
        }

        case 'get_file_context': {
          this.ensureIndexed();
          const filePath = str('file_path');
          if (!filePath) return { isError: true, text: 'file_path is required' };
          const { rel } = this.resolveSafePath(filePath, false);
          const file = this.files.get(rel);
          if (!file) return { isError: true, text: `File not found in index: ${filePath}` };
          const ctxType = str('context_type', 'all');
          const usedBy = Array.from(this.dependents.get(rel) ?? []).sort();

          const out: string[] = [
            `File: ${file.relPath}`,
            `Language: ${file.langName} | Lines: ${file.lines.length} | Tokens: ~${file.tokens}`,
          ];
          if (ctxType === 'all' || ctxType === 'imports') {
            out.push(`\nImports (${file.rawImports.length}):`);
            for (const imp of file.rawImports) out.push(`  - ${imp}`);
          }
          if (ctxType === 'all' || ctxType === 'dependencies') {
            out.push(`\nLocal dependencies (${file.resolvedImports.length}):`);
            for (const dep of file.resolvedImports) out.push(`  - ${dep}`);
            out.push(`\nUsed by (${usedBy.length}):`);
            for (const dep of usedBy) out.push(`  - ${dep}`);
          }
          if (ctxType === 'all' || ctxType === 'exports') {
            out.push(`\nSymbols (${file.symbols.length}):`);
            for (const s of file.symbols) {
              const range = s.endLine > s.line ? `L${s.line}-${s.endLine}` : `L${s.line}`;
              const exp = s.exported ? ' [exported]' : '';
              out.push(`  - ${s.qualifiedName} (${s.kind})${exp} (${range}): ${s.signature}`);
            }
          }
          if (ctxType === 'all' && (await this.isGitRepo())) {
            try {
              const logOut = await this.runGit([
                'log',
                '--follow',
                '-n',
                '5',
                '--pretty=format:%h %ad %an — %s',
                '--date=short',
                '--',
                rel,
              ]);
              if (logOut.trim()) {
                out.push('\nRecent commits:');
                for (const line of logOut.trim().split('\n')) {
                  out.push(`  - ${line}`);
                }
              }
            } catch {
              // Non-fatal if file is untracked
            }
          }
          return { isError: false, text: out.join('\n') };
        }

        case 'index_project': {
          const targetPath = str('path');
          let scopeLabel = this.root;
          let scopePrefix = '';
          if (targetPath) {
            const safe = this.resolveSafePath(targetPath, true);
            scopeLabel = safe.abs;
            scopePrefix = safe.rel === '.' ? '' : safe.rel;
          }
          const res = this.ensureIndexed(true);
          const scopedCount = scopePrefix
            ? Array.from(this.files.keys()).filter(
                (k) => k === scopePrefix || k.startsWith(`${scopePrefix}/`)
              ).length
            : this.files.size;
          return {
            isError: false,
            text: [
              `Indexed ${scopeLabel} in ${res.durationMs}ms`,
              '',
              `Files in index: ${scopedCount}${scopePrefix ? ` (total project: ${this.files.size})` : ''}`,
              `Added: ${res.added} | Updated: ${res.updated} | Removed: ${res.removed} | Unchanged: ${res.unchanged}`,
            ].join('\n'),
          };
        }

        case 'analyze_code': {
          const filePath = str('file_path');
          if (!filePath) return { isError: true, text: 'file_path is required' };
          const { abs, rel } = this.resolveSafePath(filePath, false);
          const content = fs.readFileSync(abs, 'utf8');
          const lines = content.split('\n');
          const includeSummary = bool('include_summary', true);
          const includePatterns = bool('include_patterns', true);

          const out: string[] = [`Analysis for: ${rel}\n`];
          if (includeSummary) {
            const cx = computeCyclomaticComplexity(content).sort((a, b) => b.complexity - a.complexity);
            const maxCx = cx[0]?.complexity ?? 1;
            out.push(`Lines: ${lines.length} | Estimated tokens: ~${estimateTokens(content)} | Max cyclomatic complexity: ${maxCx}`);
            if (cx.length > 0) {
              out.push('\nTop functions by cyclomatic complexity:');
              for (const fn of cx.slice(0, 8)) {
                out.push(`  - ${fn.name} (L${fn.line}): complexity ${fn.complexity}`);
              }
            }
          }
          if (includePatterns) {
            const findings = scanPatterns(content);
            out.push('');
            if (findings.length === 0) {
              out.push('No security or quality issues detected.');
            } else {
              const grouped = new Map<string, SecurityPatternFinding[]>();
              for (const f of findings) {
                const arr = grouped.get(f.category) ?? [];
                arr.push(f);
                grouped.set(f.category, arr);
              }
              for (const [cat, items] of grouped) {
                out.push(`=== ${cat} (${items.length}) ===`);
                for (const item of items.slice(0, 30)) {
                  out.push(`  [${item.severity}] line ${item.line} ${item.pattern}: ${item.content}`);
                }
              }
            }
          }
          return { isError: false, text: out.join('\n') };
        }

        case 'detect_patterns': {
          const filePath = str('file_path');
          if (!filePath) return { isError: true, text: 'file_path is required' };
          const { abs, rel } = this.resolveSafePath(filePath, false);
          const category = str('category', 'all').toLowerCase();
          const findings = scanPatterns(fs.readFileSync(abs, 'utf8')).filter(
            (f) => category === 'all' || f.category === category
          );
          if (findings.length === 0) {
            return { isError: false, text: `No ${category} issues detected in ${rel}.` };
          }
          return {
            isError: false,
            text: findings
              .map((f) => `[${f.severity}/${f.category}] ${rel}:${f.line} ${f.pattern}: ${f.content}`)
              .join('\n'),
          };
        }

        case 'get_code_summary': {
          this.ensureIndexed();
          const filePath = str('file_path');
          if (!filePath) return { isError: true, text: 'file_path is required' };
          const { rel } = this.resolveSafePath(filePath, false);
          const file = this.files.get(rel);
          if (!file) return { isError: true, text: `File not found in index: ${filePath}` };
          const lower = `${file.relPath}\n${file.content}`.toLowerCase();
          const detectedConcepts: string[] = [];
          for (const [concept, keywords] of Object.entries(CONCEPT_MAP)) {
            const hits = keywords.filter((kw) => lower.includes(kw)).length;
            if (hits >= 2) detectedConcepts.push(concept);
          }
          const out = [
            `Summary for ${file.relPath}`,
            `Language: ${file.langName} | Lines: ${file.lines.length} | Tokens: ~${file.tokens}`,
            `Symbols: ${file.symbols.length} | Exports: ${file.exports.length} | Local imports: ${file.resolvedImports.length} | Used by: ${this.dependents.get(rel)?.size ?? 0}`,
            detectedConcepts.length > 0 ? `Detected concepts: ${detectedConcepts.join(', ')}` : '',
            '',
            'Key signatures:',
            ...file.symbols.slice(0, 20).map((s) => `  - L${s.line}: ${s.signature || s.qualifiedName}`),
          ].filter((line, idx) => line !== '' || idx > 2);
          return { isError: false, text: out.join('\n') };
        }

        case 'semantic_search': {
          const query = str('query');
          if (!query) return { isError: true, text: 'query is required' };
          const qLower = query.toLowerCase();
          const expanded = new Set<string>(qLower.split(/\s+/).filter(Boolean));
          for (const [concept, words] of Object.entries(CONCEPT_MAP)) {
            if (qLower.includes(concept) || words.some((w) => qLower.includes(w))) {
              for (const w of words) expanded.add(w);
            }
          }
          return this.callTool('search_codebase', {
            query: Array.from(expanded).slice(0, 8).join(' '),
            scope: str('file_path'),
            limit: num('limit', 10, 1, 50),
          });
        }

        case 'estimate_tokens': {
          const text = typeof args.text === 'string' ? args.text : '';
          if (!text) return { isError: true, text: 'text is required' };
          const count = estimateTokens(text);
          return {
            isError: false,
            text: `Estimated tokens: ${count} (characters: ${text.length}). Estimate uses ~4 characters per token.`,
          };
        }

        case 'optimize_context': {
          const text = typeof args.text === 'string' ? args.text : '';
          if (!text) return { isError: true, text: 'text is required' };
          const maxTokens = num('max_tokens', 32000, 1, 200000);
          const level = str('level', 'medium').toLowerCase();
          let out = text.replace(/\r\n/g, '\n');

          if (level === 'high') {
            out = out.replace(/\/\*[\s\S]*?\*\//g, '');
            out = out
              .split('\n')
              .map((line) => line.trimEnd())
              .filter((line) => {
                const t = line.trim();
                return t !== '' && !t.startsWith('//') && !t.startsWith('#');
              })
              .join('\n');
          } else if (level === 'medium') {
            out = out
              .split('\n')
              .map((line) => line.trimEnd())
              .filter((line) => !/^\s*(?:\/\/|#|\/\*)\s*[-=*_]{4,}/.test(line))
              .join('\n')
              .replace(/\n{3,}/g, '\n\n');
          } else {
            out = out
              .split('\n')
              .map((line) => line.trimEnd())
              .join('\n')
              .replace(/\n{3,}/g, '\n\n');
          }

          const maxChars = maxTokens * 4;
          if (out.length > maxChars) {
            out = `${out.slice(0, Math.max(0, maxChars - 24))}\n// [truncated to budget]`;
          }
          const orig = estimateTokens(text);
          const opt = estimateTokens(out);
          const savings = orig > 0 ? (((orig - opt) / orig) * 100).toFixed(1) : '0.0';
          return {
            isError: false,
            text: `Original: ~${orig} tokens\nOptimized: ~${opt} tokens\nLevel: ${level}\nBudget: ${maxTokens} tokens\nSavings: ${savings}%\n\n${out}`,
          };
        }

        case 'detect_monorepo': {
          const targetDir = str('path') ? this.resolveSafePath(str('path'), true).abs : this.root;
          const monorepoTools: string[] = [];
          const workspaces: string[] = [];

          if (fs.existsSync(path.join(targetDir, 'pnpm-workspace.yaml'))) monorepoTools.push('pnpm workspaces');
          if (fs.existsSync(path.join(targetDir, 'turbo.json'))) monorepoTools.push('Turborepo');
          if (fs.existsSync(path.join(targetDir, 'nx.json'))) monorepoTools.push('Nx');
          if (fs.existsSync(path.join(targetDir, 'lerna.json'))) monorepoTools.push('Lerna');
          if (fs.existsSync(path.join(targetDir, 'go.work'))) monorepoTools.push('Go workspace (go.work)');

          const rootPkgPath = path.join(targetDir, 'package.json');
          if (fs.existsSync(rootPkgPath)) {
            try {
              const pkg = JSON.parse(fs.readFileSync(rootPkgPath, 'utf8')) as {
                workspaces?: string[] | { packages?: string[] };
              };
              const ws = Array.isArray(pkg.workspaces)
                ? pkg.workspaces
                : Array.isArray(pkg.workspaces?.packages)
                  ? pkg.workspaces.packages
                  : [];
              if (ws.length > 0) {
                monorepoTools.push('npm/yarn workspaces');
                workspaces.push(...ws);
              }
            } catch {
              // Ignore malformed package.json
            }
          }

          const rootCargoPath = path.join(targetDir, 'Cargo.toml');
          if (fs.existsSync(rootCargoPath)) {
            try {
              const cargo = fs.readFileSync(rootCargoPath, 'utf8');
              if (/\[workspace\]/.test(cargo)) monorepoTools.push('Cargo workspace');
            } catch {
              // Ignore
            }
          }

          const markers: Array<{ file: string; lang: string; type: string }> = [
            { file: 'go.mod', lang: 'Go', type: 'go-module' },
            { file: 'package.json', lang: 'JavaScript/TypeScript', type: 'node' },
            { file: 'Cargo.toml', lang: 'Rust', type: 'cargo' },
            { file: 'pyproject.toml', lang: 'Python', type: 'python' },
            { file: 'pom.xml', lang: 'Java', type: 'maven' },
            { file: 'build.gradle', lang: 'Java/Kotlin', type: 'gradle' },
          ];

          const projects: Array<{ relDir: string; name: string; lang: string; type: string; marker: string }> = [];
          const walkProjects = (dir: string, depth: number) => {
            if (depth > 3 || projects.length >= 60) return;
            const relDir = toPosix(path.relative(targetDir, dir)) || '.';
            for (const m of markers) {
              if (fs.existsSync(path.join(dir, m.file))) {
                projects.push({
                  relDir,
                  name: path.basename(dir),
                  lang: m.lang,
                  type: m.type,
                  marker: m.file,
                });
              }
            }
            let entries: fs.Dirent[];
            try {
              entries = fs.readdirSync(dir, { withFileTypes: true });
            } catch {
              return;
            }
            for (const entry of entries) {
              if (!entry.isDirectory()) continue;
              if (entry.name.startsWith('.') || SKIP_DIRS.has(entry.name)) continue;
              walkProjects(path.join(dir, entry.name), depth + 1);
            }
          };
          walkProjects(targetDir, 0);

          const isMonorepo = monorepoTools.length > 0 || new Set(projects.map((p) => p.relDir)).size > 1;
          const out: string[] = [
            `Repository structure for ${targetDir}`,
            `Monorepo detected: ${isMonorepo ? 'yes' : 'no'}`,
            monorepoTools.length > 0 ? `Monorepo tooling: ${monorepoTools.join(', ')}` : '',
            workspaces.length > 0 ? `Declared workspaces: ${workspaces.join(', ')}` : '',
            `\nDetected projects / modules (${projects.length}):`,
          ].filter(Boolean);

          if (projects.length === 0) {
            out.push('  No standard project manifests found.');
          } else {
            projects.forEach((p, idx) => {
              out.push(`${idx + 1}. ${p.name} (${p.lang}) — ${p.relDir} [${p.type} via ${p.marker}]`);
            });
          }
          return { isError: false, text: out.join('\n') };
        }

        case 'get_project_info': {
          const rawPath = str('path');
          if (!rawPath) return { isError: true, text: 'path is required' };
          const targetDir = this.resolveSafePath(rawPath, true).abs;
          const out: string[] = [`Project info for ${targetDir}`];
          let foundAny = false;

          const goMod = path.join(targetDir, 'go.mod');
          if (fs.existsSync(goMod)) {
            foundAny = true;
            const raw = fs.readFileSync(goMod, 'utf8');
            const mod = raw.match(/^module\s+(\S+)/m)?.[1] ?? path.basename(targetDir);
            const goVer = raw.match(/^go\s+(\S+)/m)?.[1] ?? 'unknown';
            out.push(`\n- Go Module: ${mod} (go ${goVer})`);
          }

          const pkgJson = path.join(targetDir, 'package.json');
          if (fs.existsSync(pkgJson)) {
            foundAny = true;
            try {
              const pkg = JSON.parse(fs.readFileSync(pkgJson, 'utf8')) as {
                name?: string;
                version?: string;
                scripts?: Record<string, string>;
                workspaces?: string[] | { packages?: string[] };
              };
              const isTs = fs.existsSync(path.join(targetDir, 'tsconfig.json'));
              out.push(`\n- Node/${isTs ? 'TypeScript' : 'JavaScript'} Package: ${pkg.name ?? path.basename(targetDir)}@${pkg.version ?? '0.0.0'}`);
              if (pkg.scripts && Object.keys(pkg.scripts).length > 0) {
                out.push(`  Scripts: ${Object.keys(pkg.scripts).join(', ')}`);
              }
              const ws = Array.isArray(pkg.workspaces)
                ? pkg.workspaces
                : Array.isArray(pkg.workspaces?.packages)
                  ? pkg.workspaces.packages
                  : [];
              if (ws.length > 0) {
                out.push(`  Workspaces: ${ws.join(', ')}`);
              }
            } catch {
              out.push('\n- Node Package: package.json present');
            }
          }

          const cargoToml = path.join(targetDir, 'Cargo.toml');
          if (fs.existsSync(cargoToml)) {
            foundAny = true;
            out.push('\n- Rust Cargo project (Cargo.toml)');
          }

          const pyProj = path.join(targetDir, 'pyproject.toml');
          if (fs.existsSync(pyProj)) {
            foundAny = true;
            out.push('\n- Python project (pyproject.toml)');
          }

          if (!foundAny) {
            return { isError: false, text: `No project manifests found at: ${targetDir}` };
          }
          return { isError: false, text: out.join('\n') };
        }

        // ---- Git Intelligence ----
        case 'get_git_info': {
          if (!(await this.isGitRepo())) {
            return { isError: false, text: `Git repository not detected at ${this.root}.` };
          }
          const [branch, status, remotes] = await Promise.all([
            this.runGit(['rev-parse', '--abbrev-ref', 'HEAD']),
            this.runGit(['status', '--short']),
            this.runGit(['remote', '-v']),
          ]);
          return {
            isError: false,
            text: [
              `Repository root: ${this.root}`,
              `Active branch: ${branch.trim()}`,
              remotes.trim() ? `\nRemotes:\n${remotes.trim()}` : '',
              status.trim() ? `\nUncommitted changes:\n${status.trim()}` : '\nWorking tree clean.',
            ]
              .filter(Boolean)
              .join('\n'),
          };
        }

        case 'get_commits': {
          if (!(await this.isGitRepo())) return { isError: false, text: 'Git repository not detected.' };
          const limit = num('limit', 10, 1, 200);
          const out = await this.runGit([
            'log',
            `-n`,
            String(limit),
            '--pretty=format:%h | %an | %ad%n  %s%n',
            '--date=format:%Y-%m-%d %H:%M',
          ]);
          return { isError: false, text: out.trim() || 'No commits yet.' };
        }

        case 'get_file_history': {
          if (!(await this.isGitRepo())) return { isError: false, text: 'Git repository not detected.' };
          const fp = str('file_path');
          if (!fp) return { isError: true, text: 'file_path is required' };
          const { rel } = this.resolveSafePath(fp, false);
          const limit = num('limit', 10, 1, 200);
          const out = await this.runGit([
            'log',
            '--follow',
            '-n',
            String(limit),
            '--pretty=format:%h | %an | %ad%n  %s%n',
            '--date=format:%Y-%m-%d %H:%M',
            '--',
            rel,
          ]);
          return { isError: false, text: out.trim() || `No commits touch ${rel}.` };
        }

        case 'get_git_blame': {
          if (!(await this.isGitRepo())) return { isError: false, text: 'Git repository not detected.' };
          const fp = str('file_path');
          if (!fp) return { isError: true, text: 'file_path is required' };
          const { abs, rel } = this.resolveSafePath(fp, false);
          const totalLines = Math.max(1, fs.readFileSync(abs, 'utf8').split('\n').length);
          const hasRange = args.start_line !== undefined || args.end_line !== undefined;
          const gitArgs = ['blame', '--date=short'];
          if (hasRange) {
            const start = num('start_line', 1, 1, totalLines);
            const end = num('end_line', Math.min(start + 150, totalLines), start, totalLines);
            gitArgs.push('-L', `${start},${end}`);
          } else if (totalLines > 200) {
            gitArgs.push('-L', `1,200`);
          }
          gitArgs.push('--', rel);
          const out = await this.runGit(gitArgs);
          return { isError: false, text: out.trim() || `No blame info for ${rel}.` };
        }

        case 'get_code_hotspots': {
          if (!(await this.isGitRepo())) {
            return { isError: false, text: 'No git repository detected — hotspots require git history.' };
          }
          this.ensureIndexed();
          const days = num('days', 90, 1, 3650);
          const limit = num('limit', 15, 1, 50);
          const raw = await this.runGit([
            'log',
            `--since=${days} days ago`,
            '--numstat',
            '--pretty=format:---COMMIT---',
          ]);
          const churn = new Map<string, { commits: number; add: number; del: number }>();
          let seenInCommit = new Set<string>();
          for (const line of raw.split('\n')) {
            if (line === '---COMMIT---') {
              seenInCommit = new Set();
              continue;
            }
            const m = line.match(/^(\d+)\t(\d+)\t(.+)$/);
            if (!m) continue;
            const p = m[3].trim();
            const entry = churn.get(p) ?? { commits: 0, add: 0, del: 0 };
            if (!seenInCommit.has(p)) {
              entry.commits++;
              seenInCommit.add(p);
            }
            entry.add += Number(m[1]);
            entry.del += Number(m[2]);
            churn.set(p, entry);
          }

          const spots = Array.from(churn.entries())
            .map(([p, ch]) => {
              const f = this.files.get(p);
              const usedBy = this.dependents.get(p)?.size ?? 0;
              const maxCx = f
                ? Math.max(1, ...computeCyclomaticComplexity(f.content).map((c) => c.complexity))
                : 1;
              const score = (ch.commits * 12 + ch.add + ch.del) * (1 + maxCx / 10) * (1 + usedBy * 0.15);
              return { path: p, ch, file: f, usedBy, maxCx, score };
            })
            .sort((a, b) => b.score - a.score)
            .slice(0, limit);

          if (spots.length === 0) {
            return { isError: false, text: `No file changes found in the last ${days} days.` };
          }
          const lines: string[] = [`Code hotspots (last ${days} days, top ${spots.length} by churn x complexity x fan-in):\n`];
          spots.forEach((s, idx) => {
            lines.push(`${idx + 1}. ${s.path}`);
            const extra = s.file
              ? ` | size: ${s.file.lines.length} lines, ${s.file.symbols.length} symbols | max complexity: ${s.maxCx} | used by: ${s.usedBy}`
              : '';
            lines.push(`   churn: ${s.ch.commits} commit(s), +${s.ch.add}/-${s.ch.del} lines${extra}`);
          });
          return { isError: false, text: lines.join('\n') };
        }

        case 'search_commits': {
          if (!(await this.isGitRepo())) return { isError: false, text: 'Git repository not detected.' };
          const query = str('query');
          if (!query) return { isError: true, text: 'query is required' };
          const limit = num('limit', 10, 1, 200);
          const out = await this.runGit([
            'log',
            '--all',
            '-i',
            `--grep=${query}`,
            '-n',
            String(limit),
            '--pretty=format:%h | %an | %ad%n  %s%n',
            '--date=format:%Y-%m-%d %H:%M',
          ]);
          return { isError: false, text: out.trim() || `No commit messages match "${query}".` };
        }

        case 'get_contributors': {
          if (!(await this.isGitRepo())) return { isError: false, text: 'Git repository not detected.' };
          const out = await this.runGit(['shortlog', '-sn', '--all']);
          return { isError: false, text: out.trim() || 'No contributors found.' };
        }

        case 'get_diff': {
          if (!(await this.isGitRepo())) return { isError: false, text: 'Git repository not detected.' };
          const from = str('from');
          const to = str('to');
          const fp = str('file_path');
          const safeRel = fp ? this.resolveSafePath(fp, true).rel : '';
          const gitArgs = ['diff'];
          if (to === 'WORKTREE') {
            gitArgs.push(from || 'HEAD');
          } else if (from && to) {
            gitArgs.push(`${from}..${to}`);
          } else if (from) {
            gitArgs.push(from);
          } else {
            gitArgs.push('HEAD~1..HEAD');
          }
          if (safeRel) gitArgs.push('--', safeRel);
          try {
            const out = await this.runGit(gitArgs);
            return { isError: false, text: out.slice(0, 60000) || 'No differences.' };
          } catch {
            // Single-commit repository fallback when HEAD~1 does not exist
            if (!from && !to) {
              const showArgs = ['show', '--format=', '--patch', 'HEAD'];
              if (safeRel) showArgs.push('--', safeRel);
              const out = await this.runGit(showArgs);
              return { isError: false, text: out.slice(0, 60000) || 'No differences.' };
            }
            throw new Error(`Could not compute git diff for ${from || 'HEAD'}${to ? `..${to}` : ''}`);
          }
        }

        case 'get_changed_files': {
          if (!(await this.isGitRepo())) return { isError: false, text: 'Git repository not detected.' };
          const hash = str('commit_hash');
          if (!hash) return { isError: true, text: 'commit_hash is required' };
          const out = await this.runGit(['diff-tree', '--no-commit-id', '--name-status', '-r', hash]);
          return { isError: false, text: out.trim() || `Commit ${hash} changes no files.` };
        }

        case 'review_changes': {
          if (!(await this.isGitRepo())) {
            return {
              isError: false,
              text: 'Git repository not detected in the active workspace. Switch to or clone a Git repository in the sidebar to run live diff change reviews.',
            };
          }
          this.ensureIndexed();
          const from = str('from');
          const to = str('to');
          const includeAnalysis = bool('include_analysis', true);
          const rangeArgs: string[] = [];
          if (from && to && to !== 'WORKTREE') rangeArgs.push(`${from}..${to}`);
          else if (from) rangeArgs.push(from);
          else rangeArgs.push('HEAD');

          const [statOut, hunkOut] = await Promise.all([
            this.runGit(['diff', '--numstat', ...rangeArgs]),
            this.runGit(['diff', '-U0', ...rangeArgs]),
          ]);
          const changed = statOut
            .split('\n')
            .map((l) => l.match(/^(\d+|-)\t(\d+|-)\t(.+)$/))
            .filter((m): m is RegExpMatchArray => Boolean(m))
            .map((m) => ({
              add: Number(m[1]) || 0,
              del: Number(m[2]) || 0,
              path: m[3].trim(),
            }));

          if (changed.length === 0) {
            return { isError: false, text: 'No diff changes found for the requested range.' };
          }

          // Parse changed line ranges per file from unified diff hunks
          const hunksByFile = new Map<string, Array<[number, number]>>();
          let currentDiffFile = '';
          for (const line of hunkOut.split('\n')) {
            if (line.startsWith('+++ b/')) {
              currentDiffFile = line.slice(6).trim();
              continue;
            }
            const hm = line.match(/^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@/);
            if (hm && currentDiffFile) {
              const start = Number(hm[1]);
              const count = hm[2] !== undefined ? Number(hm[2]) : 1;
              const end = count > 0 ? start + count - 1 : start;
              const arr = hunksByFile.get(currentDiffFile) ?? [];
              arr.push([start, end]);
              hunksByFile.set(currentDiffFile, arr);
            }
          }

          const affectedDependents = new Set<string>();
          const affectedTests = new Set<string>();
          const modifiedSymbols: string[] = [];

          const lines: string[] = [
            `# Change Review (${from && to && to !== 'WORKTREE' ? `${from}..${to}` : 'working tree vs HEAD'})\n`,
            `Changed files: ${changed.length}`,
            '\n## Modified Files',
          ];

          for (const ch of changed) {
            lines.push(`- ${ch.path} (+${ch.add}/-${ch.del})`);
            const indexed = this.files.get(ch.path);
            const hunks = hunksByFile.get(ch.path) ?? [];
            if (indexed) {
              for (const sym of indexed.symbols) {
                if (hunks.some(([s, e]) => sym.line <= e && sym.endLine >= s)) {
                  modifiedSymbols.push(`${ch.path} :: ${sym.qualifiedName} (${sym.kind}, L${sym.line}-${sym.endLine})`);
                }
              }
              for (const dep of this.dependents.get(ch.path) ?? []) {
                if (isTestFile(dep)) affectedTests.add(dep);
                else affectedDependents.add(dep);
              }
              const stem = path.basename(ch.path, path.extname(ch.path));
              const dir = toPosix(path.dirname(ch.path));
              for (const cand of this.files.keys()) {
                if (isTestFile(cand) && toPosix(path.dirname(cand)) === dir && cand.includes(stem)) {
                  affectedTests.add(cand);
                }
              }
              if (includeAnalysis && !isTestFile(ch.path)) {
                const findings = (indexed.cachedFindings ??= scanPatterns(indexed.content)).filter(
                  (f) => f.category === 'security' || f.severity === 'error' || f.severity === 'warning'
                );
                for (const f of findings.slice(0, 5)) {
                  lines.push(`  [${f.severity}/${f.category}] L${f.line} ${f.pattern}: ${f.content}`);
                }
              }
            }
          }

          if (modifiedSymbols.length > 0) {
            lines.push(`\n## Modified Symbols (${modifiedSymbols.length})`);
            for (const s of modifiedSymbols.slice(0, 25)) lines.push(`- ${s}`);
          }
          if (affectedDependents.size > 0) {
            lines.push(`\n## Direct Dependents (${affectedDependents.size})`);
            for (const d of Array.from(affectedDependents).sort().slice(0, 20)) lines.push(`- ${d}`);
          }
          if (affectedTests.size > 0) {
            lines.push(`\n## Affected Tests (${affectedTests.size})`);
            for (const t of Array.from(affectedTests).sort().slice(0, 15)) lines.push(`- ${t}`);
          }
          return { isError: false, text: lines.join('\n') };
        }

        // ---- Sessions & Projects ----
        case 'create_session': {
          const store = this.loadState();
          const projectId = str('project_id', this.root);
          const id = `sess_${crypto.randomBytes(6).toString('hex')}`;
          const now = new Date().toISOString();
          store.sessions[id] = { id, projectId, createdAt: now, updatedAt: now, messages: [] };
          if (store.projects[this.root]) {
            store.projects[this.root].sessionCount += 1;
            store.projects[this.root].lastSession = now;
          }
          this.saveState(store);
          return { isError: false, text: `Created session: ${id}\nProject: ${projectId}\nCreated at: ${now}` };
        }

        case 'get_session': {
          const id = str('session_id');
          if (!id) return { isError: true, text: 'session_id is required' };
          const sess = this.loadState().sessions[id];
          if (!sess) return { isError: true, text: `Session not found: ${id}` };
          const last = sess.messages[sess.messages.length - 1];
          return {
            isError: false,
            text: `Session: ${sess.id}\nProject: ${sess.projectId}\nMessages: ${sess.messages.length}\nCreated: ${sess.createdAt}\nUpdated: ${sess.updatedAt}${last ? `\nLast message (${last.role}): ${last.content.slice(0, 300)}` : ''}`,
          };
        }

        case 'list_sessions': {
          const limit = num('limit', 20, 1, 500);
          const all = Object.values(this.loadState().sessions).sort((a, b) =>
            b.updatedAt.localeCompare(a.updatedAt)
          );
          if (all.length === 0) return { isError: false, text: 'No sessions yet. Use create_session to start one.' };
          const lines = [`${all.length} sessions (most recent first):\n`];
          for (const s of all.slice(0, limit)) {
            lines.push(`- ${s.id} | ${s.messages.length} messages | updated ${s.updatedAt.slice(0, 16).replace('T', ' ')}`);
          }
          return { isError: false, text: lines.join('\n') };
        }

        case 'add_message': {
          const id = str('session_id');
          const role = str('role').toLowerCase();
          const content = typeof args.content === 'string' ? args.content : '';
          if (!id || !role || !content) return { isError: true, text: 'session_id, role, and content are required' };
          if (role !== 'user' && role !== 'assistant') {
            return { isError: true, text: 'role must be "user" or "assistant"' };
          }
          if (Buffer.byteLength(content, 'utf8') > 256 * 1024) {
            return { isError: true, text: 'message content exceeds 256 KiB limit' };
          }
          const store = this.loadState();
          const sess = store.sessions[id];
          if (!sess) return { isError: true, text: `Session not found: ${id}` };
          const now = new Date().toISOString();
          sess.messages.push({ role, content, time: now });
          sess.updatedAt = now;
          this.saveState(store);
          return { isError: false, text: `Added ${role} message to session ${id}` };
        }

        case 'get_conversation_history': {
          const id = str('session_id');
          if (!id) return { isError: true, text: 'session_id is required' };
          const sess = this.loadState().sessions[id];
          if (!sess) return { isError: true, text: `Session not found: ${id}` };
          if (sess.messages.length === 0) return { isError: false, text: `No messages in session ${id}` };
          const limit = num('limit', sess.messages.length, 1, 500);
          const slice = sess.messages.slice(-limit);
          return {
            isError: false,
            text: `Conversation history for session ${id}:\n\n${slice.map((m) => `[${m.time.slice(0, 16)}] ${m.role}: ${m.content}`).join('\n')}`,
          };
        }

        case 'list_projects': {
          const limit = num('limit', 10, 1, 100);
          const all = Object.values(this.loadState().projects)
            .sort((a, b) => (b.lastIndexed || '').localeCompare(a.lastIndexed || ''))
            .slice(0, limit);
          if (all.length === 0) return { isError: false, text: 'No projects recorded yet.' };
          return {
            isError: false,
            text: all
              .map(
                (p) =>
                  `- ${p.name}\n  Path: ${p.path}\n  Language: ${p.language}\n  Indexed files: ${p.indexedFiles}${p.lastWork ? `\n  Last work: ${p.lastWork}` : ''}`
              )
              .join('\n\n'),
          };
        }

        case 'search_projects': {
          const q = str('query').toLowerCase();
          if (!q) return { isError: true, text: 'query is required' };
          const matched = Object.values(this.loadState().projects)
            .filter(
              (p) =>
                p.name.toLowerCase().includes(q) ||
                p.path.toLowerCase().includes(q) ||
                p.language.toLowerCase().includes(q) ||
                (p.lastWork ?? '').toLowerCase().includes(q)
            )
            .sort((a, b) => (b.lastIndexed || '').localeCompare(a.lastIndexed || ''));
          if (matched.length === 0) return { isError: false, text: `No projects match "${q}".` };
          return {
            isError: false,
            text: matched
              .map((p) => `- ${p.name} (${p.language}) — ${p.path}${p.lastWork ? ` | Last work: ${p.lastWork}` : ''}`)
              .join('\n'),
          };
        }

        case 'register_project': {
          const store = this.loadState();
          const target = str('path') ? this.resolveSafePath(str('path'), true).abs : this.root;
          const langCounts = new Map<string, number>();
          for (const f of this.files.values()) {
            langCounts.set(f.langName, (langCounts.get(f.langName) ?? 0) + 1);
          }
          const detectedLang = Array.from(langCounts.entries()).sort((a, b) => b[1] - a[1])[0]?.[0] || 'Unknown';
          const lang = str('language', store.projects[target]?.language || detectedLang);
          const lastWork = str('last_work');
          store.projects[target] = {
            name: path.basename(target),
            path: target,
            language: lang,
            indexedFiles: this.files.size,
            sessionCount: store.projects[target]?.sessionCount ?? 0,
            lastIndexed: new Date().toISOString(),
            lastWork,
          };
          this.saveState(store);
          return {
            isError: false,
            text: `Registered project: ${target}\nLanguage: ${lang}${lastWork ? `\nLast work: ${lastWork}` : ''}`,
          };
        }

        case 'get_project_activity': {
          const target = str('path') ? this.resolveSafePath(str('path'), true).abs : this.root;
          const p = this.loadState().projects[target];
          if (!p) return { isError: false, text: `Project not recorded yet: ${target}` };
          return {
            isError: false,
            text: `Activity for ${p.name} (${p.path})\n\nLanguage: ${p.language}\nIndexed files: ${p.indexedFiles}\nSessions: ${p.sessionCount}${p.lastWork ? `\nLast work: ${p.lastWork}` : ''}`,
          };
        }

        case 'sync_after_edit': {
          const rawFiles = str('files');
          const fileList = rawFiles
            ? rawFiles
                .split(',')
                .map((s) => s.trim())
                .filter(Boolean)
            : [];
          const summary = str('summary');
          const recordMemory = bool('record_memory', true);
          const runChecks = bool('run_checks', true);
          const rawTrigger = str('trigger', 'mcp-harness');
          const trigger: SyncEvent['trigger'] =
            rawTrigger === 'post-edit-hook' || rawTrigger === 'manual' || rawTrigger === 'auto-watch'
              ? rawTrigger
              : 'mcp-harness';
          const result = await this.syncAfterEdit({
            files: fileList,
            summary,
            recordMemory,
            runChecks,
            trigger,
          });
          return { isError: false, text: result.report };
        }

        case 'get_harness_brief': {
          const maxTokens = num('max_tokens', 2500, 500, 12000);
          const brief = await this.getHarnessBrief(maxTokens);
          return { isError: false, text: brief };
        }

        default:
          return { isError: true, text: `Unknown MCP tool: ${name}` };
      }
    } catch (err) {
      return {
        isError: true,
        text: err instanceof Error ? err.message : `Error executing ${name}`,
      };
    }
  }

  async syncAfterEdit(opts: {
    files?: string[];
    summary?: string;
    recordMemory?: boolean;
    runChecks?: boolean;
    trigger?: SyncEvent['trigger'];
  } = {}): Promise<{ event: SyncEvent; report: string }> {
    const started = Date.now();
    const scan = this.ensureIndexed(true);

    const touchedSet = new Set<string>(scan.changedPaths);
    for (const rawPath of opts.files ?? []) {
      try {
        const { rel } = this.resolveSafePath(rawPath, false);
        if (rel && rel !== '.') touchedSet.add(rel);
      } catch {
        const normalized = toPosix(rawPath).replace(/^\.?\//, '');
        if (normalized) touchedSet.add(normalized);
      }
    }

    // If no files explicitly passed or changed since last scan, check uncommitted git status
    if (touchedSet.size === 0 && fs.existsSync(path.join(this.root, '.git'))) {
      try {
        const { stdout } = await execFileAsync('git', ['status', '--porcelain'], {
          cwd: this.root,
          timeout: 5000,
        });
        for (const line of stdout.split('\n')) {
          const filePart = line.slice(3).trim();
          if (filePart && !filePart.includes(' -> ')) {
            touchedSet.add(toPosix(filePart));
          } else if (filePart.includes(' -> ')) {
            touchedSet.add(toPosix(filePart.split(' -> ').pop()!.trim()));
          }
        }
      } catch {
        // Non-git or unavailable
      }
    }

    const touchedFiles = Array.from(touchedSet).sort();
    const totalSymbols = Array.from(this.files.values()).reduce((sum, f) => sum + f.symbols.length, 0);

    // Run targeted checks on touched files
    const findings: Array<{ file: string; line: number; severity: string; category: string; pattern: string; content: string }> = [];
    const affectedDependents = new Set<string>();
    const affectedTests = new Set<string>();
    let cyclesInTouched: string[][] = [];

    if (opts.runChecks !== false) {
      for (const rel of touchedFiles) {
        const indexed = this.files.get(rel);
        if (indexed && !isTestFile(rel)) {
          for (const f of scanPatterns(indexed.content)) {
            if (f.severity === 'error' || f.severity === 'warning') {
              findings.push({
                file: rel,
                line: f.line,
                severity: f.severity,
                category: f.category,
                pattern: f.pattern,
                content: f.content,
              });
            }
          }
        }
        // 2-hop dependents & test discovery
        const queue: Array<{ p: string; d: number }> = [{ p: rel, d: 0 }];
        const visited = new Set<string>([rel]);
        while (queue.length > 0) {
          const cur = queue.shift()!;
          if (cur.d >= 2) continue;
          for (const dep of this.dependents.get(cur.p) ?? []) {
            if (visited.has(dep)) continue;
            visited.add(dep);
            if (isTestFile(dep)) affectedTests.add(dep);
            else affectedDependents.add(dep);
            queue.push({ p: dep, d: cur.d + 1 });
          }
        }
        // Co-located test file check
        const baseNoExt = rel.replace(/\.[^.]+$/, '');
        for (const candidate of this.files.keys()) {
          if (isTestFile(candidate) && candidate.startsWith(baseNoExt)) {
            affectedTests.add(candidate);
          }
        }
      }

      if (touchedFiles.length > 0) {
        const audit = this.runRepositoryAudit();
        cyclesInTouched = audit.circularDependencies.filter((cycle) =>
          cycle.some((node) => touchedSet.has(node))
        );
      }
    }

    // Automatically record into persistent autonomous harness memory & project activity
    const recordMemory = opts.recordMemory !== false;
    const summaryText =
      opts.summary?.trim() ||
      (touchedFiles.length > 0
        ? `Updated ${touchedFiles.slice(0, 5).join(', ')}${touchedFiles.length > 5 ? ` (+${touchedFiles.length - 5} more)` : ''}`
        : `Verified index (${this.files.size} files, ${totalSymbols} symbols up to date)`);

    let autoSessionId = '';
    if (recordMemory) {
      const store = this.loadState();
      const hash = crypto.createHash('sha1').update(this.root).digest('hex').slice(0, 8);
      autoSessionId = `auto_${hash}`;
      const now = new Date().toISOString();
      if (!store.sessions[autoSessionId]) {
        store.sessions[autoSessionId] = {
          id: autoSessionId,
          projectId: this.root,
          createdAt: now,
          updatedAt: now,
          messages: [],
        };
      }
      const note = `[sync_after_edit] ${summaryText} | files=${touchedFiles.length} (+${scan.added}/~${scan.updated}/-${scan.removed}) | issues=${findings.length} | cycles=${cyclesInTouched.length} | affected_tests=${affectedTests.size}`;
      store.sessions[autoSessionId].messages.push({ role: 'assistant', content: note, time: now });
      if (store.sessions[autoSessionId].messages.length > 100) {
        store.sessions[autoSessionId].messages = store.sessions[autoSessionId].messages.slice(-100);
      }
      store.sessions[autoSessionId].updatedAt = now;

      const existingProj = store.projects[this.root];
      store.projects[this.root] = {
        name: existingProj?.name ?? path.basename(this.root),
        path: this.root,
        language: existingProj?.language ?? 'Unknown',
        lastIndexed: now,
        indexedFiles: this.files.size,
        sessionCount: Object.values(store.sessions).filter((s) => s.projectId === this.root).length,
        lastSession: now,
        lastWork: summaryText.slice(0, 200),
      };
      this.saveState(store);
    }

    const event: SyncEvent = {
      id: `sync_${crypto.randomBytes(4).toString('hex')}`,
      projectPath: this.root,
      timestamp: new Date().toISOString(),
      trigger: opts.trigger ?? 'mcp-harness',
      filesChanged: touchedFiles.slice(0, 25),
      added: scan.added,
      updated: scan.updated,
      removed: scan.removed,
      symbolsIndexed: totalSymbols,
      issuesFound: findings.length,
      cyclesFound: cyclesInTouched.length,
      affectedTests: affectedTests.size,
      summary: summaryText,
      memoryRecorded: recordMemory,
      durationMs: Date.now() - started,
    };
    this.appendSyncEvent(event);

    const lines: string[] = [
      `# Post-Edit Auto-Sync Complete (${event.durationMs}ms)`,
      `Index updated: ${this.files.size} files, ${totalSymbols} symbols (+${scan.added} added, ~${scan.updated} updated, -${scan.removed} removed)`,
      `Touched files (${touchedFiles.length}): ${touchedFiles.length > 0 ? touchedFiles.slice(0, 15).join(', ') : 'none detected'}`,
      `Regressions / alerts in touched files: ${findings.length}`,
      `Circular import cycles involving touched files: ${cyclesInTouched.length}`,
      `Impacted dependents: ${affectedDependents.size} | Affected test files: ${affectedTests.size}`,
    ];

    if (findings.length > 0) {
      lines.push('\n## Issues to Fix Immediately');
      for (const f of findings.slice(0, 15)) {
        lines.push(`- [${f.severity}/${f.category}] ${f.file}:${f.line} ${f.pattern}: ${f.content}`);
      }
    }
    if (cyclesInTouched.length > 0) {
      lines.push('\n## Circular Import Cycles Introduced');
      for (const cycle of cyclesInTouched.slice(0, 5)) {
        lines.push(`- ${cycle.join(' -> ')} -> ${cycle[0]}`);
      }
    }
    if (affectedTests.size > 0) {
      lines.push('\n## Recommended Tests to Run');
      for (const t of Array.from(affectedTests).sort().slice(0, 10)) {
        lines.push(`- ${t}`);
      }
    }
    if (recordMemory && autoSessionId) {
      lines.push(`\nAutonomous memory updated: session ${autoSessionId} (${summaryText})`);
    }

    return { event, report: lines.join('\n') };
  }

  async getHarnessBrief(maxTokens = 2500): Promise<string> {
    this.ensureIndexed();
    const audit = this.runRepositoryAudit();
    const store = this.loadState();
    const proj = store.projects[this.root];
    const recentSyncs = this.getSyncEvents(5);
    const totalSymbols = Array.from(this.files.values()).reduce((sum, f) => sum + f.symbols.length, 0);
    const totalTokens = Array.from(this.files.values()).reduce((sum, f) => sum + f.tokens, 0);

    const lines: string[] = [
      `# Autonomous RepoQuiver Brief — ${path.basename(this.root)}`,
      `Workspace: ${this.root}`,
      `Index: ${this.files.size} files | ${totalSymbols} symbols | ~${totalTokens} tokens | Auto-Watch: ${this.watchActive ? 'active' : 'on-demand'}`,
      `Health: ${audit.countsBySeverity.error} errors, ${audit.countsBySeverity.warning} warnings | ${audit.circularDependencies.length} circular cycles | ${audit.orphanFiles.length} unreferenced modules`,
    ];

    if (proj?.lastWork) {
      lines.push(`Last recorded work: ${proj.lastWork}`);
    }

    if (fs.existsSync(path.join(this.root, '.git'))) {
      try {
        const [{ stdout: branch }, { stdout: status }] = await Promise.all([
          execFileAsync('git', ['rev-parse', '--abbrev-ref', 'HEAD'], { cwd: this.root, timeout: 4000 }),
          execFileAsync('git', ['status', '--short'], { cwd: this.root, timeout: 4000 }),
        ]);
        const dirtyCount = status.split('\n').filter(Boolean).length;
        lines.push(`Git branch: ${branch.trim()} (${dirtyCount} uncommitted change${dirtyCount === 1 ? '' : 's'})`);
      } catch {
        // Ignore git failure
      }
    }

    if (recentSyncs.length > 0) {
      lines.push('\n## Recent Autonomous Updates');
      for (const ev of recentSyncs) {
        lines.push(`- [${ev.timestamp.slice(0, 16)}] (${ev.trigger}) ${ev.summary}`);
      }
    }

    const mapBudget = Math.max(600, maxTokens - estimateTokens(lines.join('\n')) - 150);
    const mapRes = await this.callTool('get_repo_map', { max_tokens: mapBudget, max_files: 20 });
    if (!mapRes.isError) {
      lines.push('\n## Top Architectural Modules');
      lines.push(mapRes.text);
    }

    lines.push(
      '\n## Autonomous Operating Rule',
      'Always call sync_after_edit(files, summary) automatically after editing files so RepoQuiver updates the symbol graph, checks regressions, and persists project memory without user input.'
    );
    return lines.join('\n');
  }
}
