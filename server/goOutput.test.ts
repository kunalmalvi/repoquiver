import test from 'node:test';
import assert from 'node:assert/strict';
import { parseAuditReport, parseFileContext, parseSyncHistory } from './goOutput.ts';

// Captured from the Go binary's get_file_context, repoquiver://audit and repoquiver://sync-history.
const FILE_CONTEXT = `File: server.ts
Language: TypeScript
Lines: 557 | Size: 19615 bytes | ~4904 tokens

Imports:
  - express
  - ./server/mcpBridge.ts

Exports:
  - App

Depends on (local files):
  - server/mcpBridge.ts
  - docs/with space.ts

Used by:
  - src/main.tsx

Symbols:
  - [variable] const HOST = process.env.HOST || '127.0.0.1'; (L12)
      Loopback by default: the workbench has no authentication.
  - [function] export default function App() (L76-703)
  - [method] func (t *Tree) Walk(fn func(int)) error (L14-20)
  - [method] run( a: number, b: string, ): void (L2)
  - function Plain.Name (L5)

Recent commits:
  - 082d0b0 fix(workbench): bind to loopback (Kiro Agent, 2026-12-27)
`;

test('parseFileContext reads symbols, exports, local imports and dependents from real output', () => {
  const context = parseFileContext(FILE_CONTEXT);
  assert.equal(context.language, 'TypeScript');
  assert.deepEqual(context.imports, ['server/mcpBridge.ts', 'docs/with space.ts']);
  assert.deepEqual(context.exports, ['App']);
  assert.deepEqual(context.dependents, ['src/main.tsx']);
  assert.deepEqual(
    context.symbols.map((s) => [s.qualifiedName, s.kind, s.line, s.endLine, s.exported]),
    [
      ['HOST', 'variable', 12, 12, false],
      ['App', 'function', 76, 703, true],
      ['Tree.Walk', 'method', 14, 20, false],
      ['run', 'method', 2, 2, false],
      ['Plain.Name', 'function', 5, 5, false],
    ]
  );
  assert.equal(context.symbols[0].doc, 'Loopback by default: the workbench has no authentication.');
});

const AUDIT = {
  estimatedTokens: 219458,
  heuristicAudit: { filesScanned: 87, note: 'Heuristic pattern counts.', qualityCount: 84, securityCount: 11, styleCount: 248 },
  importCycles: [['a.go', 'b.go', 'a.go']],
  indexedFiles: 87,
  largestFiles: [{ Path: 'internal/mcp/handlers.go', Tokens: 19386 }],
  storagePersistIssue: '',
  storagePersistent: true,
  tokenEstimator: 'approx-chars-div-4',
  workspace: '/repo',
};

test('parseAuditReport keeps the real audit fields', () => {
  const report = parseAuditReport(JSON.stringify(AUDIT));
  assert.equal(report.heuristicAudit.securityCount, 11);
  assert.deepEqual(report.importCycles, [['a.go', 'b.go', 'a.go']]);
  assert.deepEqual(report.largestFiles, [{ path: 'internal/mcp/handlers.go', tokens: 19386 }]);
  assert.deepEqual(parseAuditReport(JSON.stringify({ ...AUDIT, largestFiles: null })).largestFiles, []);
});

test('parseAuditReport fails on an unexpected shape instead of reporting zeros', () => {
  for (const bad of [
    'Error: index unavailable',
    '{}',
    JSON.stringify({ scannedFiles: 0, findings: [] }),
    JSON.stringify({ ...AUDIT, importCycles: undefined }),
    JSON.stringify({ ...AUDIT, heuristicAudit: { filesScanned: 1 } }),
  ]) {
    assert.throws(() => parseAuditReport(bad), /Unexpected Go output/, bad);
  }
});

test('parseSyncHistory reads the events object Go returns', () => {
  const text = JSON.stringify({
    events: [
      {
        timestamp: '2026-12-27T13:42:12Z',
        summary: 'probe sync',
        touchedFiles: ['src/a.ts'],
        findingsCount: 2,
        cycleCount: 0,
        affectedTests: 1,
        durationMs: 29,
      },
    ],
  });
  const [event] = parseSyncHistory(text);
  assert.deepEqual(event.touchedFiles, ['src/a.ts']);
  assert.equal(event.findingsCount, 2);
  assert.equal(event.affectedTests, 1);
  assert.deepEqual(parseSyncHistory('{"events": []}'), []);
  assert.throws(() => parseSyncHistory('[]'), /Unexpected Go output/);
});
