import test from 'node:test';
import assert from 'node:assert/strict';
import {
  parseTokenStats,
  parseSymbolMatches,
  parseImpactReport,
  parseProjectFiles,
  parseHotspots,
  coerceToolArguments,
  getToolCategory,
  parseGraphTotals,
  booleanDefault,
} from './mcpParsers';

test('parseTokenStats extracts file counts, token totals, languages, and largest files', () => {
  const sample = `Index for /app/applet

Indexed files: 74
Source size: 612 KiB
Estimated tokens (all files): ~158420
Languages: go 58, ts 12, js 2, py 2

Largest files:
  - internal/mcp/handlers.go (~15200 tokens)
  - internal/indexer/indexer.go (~9100 tokens)

Last full scan: 2026-12-09T23:00:00Z
Persistence: on disk`;

  const parsed = parseTokenStats(sample);
  assert.equal(parsed.root, '/app/applet');
  assert.equal(parsed.indexedFiles, 74);
  assert.equal(parsed.sizeKiB, 612);
  assert.equal(parsed.totalTokens, 158420);
  assert.deepEqual(parsed.languages[0], { name: 'go', count: 58 });
  assert.equal(parsed.largestFiles.length, 2);
  assert.deepEqual(parsed.largestFiles[0], {
    path: 'internal/mcp/handlers.go',
    tokens: 15200,
  });
  assert.equal(parsed.persistence, 'on disk');
});

test('parseSymbolMatches parses signatures, docs, exported badges, and code bodies', () => {
  const sample = `Found 2 symbol definition(s) for "FindSymbols":

1. Indexer.FindSymbols (method) [exported] — internal/indexer/indexer.go:L412-478
   func (i *Indexer) FindSymbols(opts SymbolSearchOptions) []SymbolMatch
   // FindSymbols searches indexed symbol definitions across the project.
\`\`\`go
func (i *Indexer) FindSymbols(opts SymbolSearchOptions) []SymbolMatch {
    return nil
}
\`\`\`

2. handleFindSymbol (function) — internal/mcp/handlers.go:L180-245
   func handleFindSymbol(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error)`;

  const results = parseSymbolMatches(sample);
  assert.equal(results.length, 2);
  assert.equal(results[0].name, 'Indexer.FindSymbols');
  assert.equal(results[0].kind, 'method');
  assert.equal(results[0].exported, true);
  assert.equal(results[0].filePath, 'internal/indexer/indexer.go');
  assert.equal(results[0].lineRange, 'L412-478');
  assert.match(results[0].signature, /func \(i \*Indexer\) FindSymbols/);
  assert.equal(results[0].doc, 'FindSymbols searches indexed symbol definitions across the project.');
  assert.match(results[0].body, /return nil/);

  assert.equal(results[1].name, 'handleFindSymbol');
  assert.equal(results[1].exported, false);
  assert.equal(results[1].body, '');
});

test('parseImpactReport extracts risk level, counts, dependents, tests, and co-changes', () => {
  const sample = `Impact analysis for internal/graph/graph.go
Risk level: HIGH
Direct dependents: 3 | Transitive dependents: 5 | Affected tests: 2

Exported API surface:
  - type Graph struct (L18)
  - func (g *Graph) RankFiles(damping float64) map[string]float64 (L240)

Direct dependents (distance 1):
  - internal/indexer/indexer.go
  - internal/mcp/handlers.go
  - internal/contextpack/contextpack.go

Transitive dependents (distance 2..3):
  - cmd/repoquiver/main.go (distance 2)

Affected tests to run:
  - internal/graph/graph_test.go
  - internal/indexer/indexer_test.go

Historical co-change coupling (files often modified together in git):
  - internal/indexer/indexer.go (4/5 commits, 80%)`;

  const report = parseImpactReport(sample);
  assert.equal(report.target, 'internal/graph/graph.go');
  assert.equal(report.riskLevel, 'HIGH');
  assert.equal(report.directCount, 3);
  assert.equal(report.transitiveCount, 5);
  assert.equal(report.affectedTestsCount, 2);
  assert.equal(report.directDependents.length, 3);
  assert.equal(report.affectedTests.length, 2);
  assert.equal(report.coChanges.length, 1);
});

test('parseProjectFiles and parseHotspots extract structured file rows', () => {
  const graphText = `Project graph for /app/applet: 2 files

Files:
- internal/graph/graph.go [Go] 24 symbols, imports 1 local, used by 5
- internal/mcp/handlers.go [Go] 42 symbols, imports 9 local, used by 1`;

  const files = parseProjectFiles(graphText);
  assert.equal(files.length, 2);
  assert.deepEqual(files[0], {
    path: 'internal/graph/graph.go',
    language: 'Go',
    symbols: 24,
    imports: 1,
    usedBy: 5,
  });

  const hotspotText = `Code hotspots (last 90 days, top 1 by churn x complexity x fan-in):

1. internal/mcp/handlers.go
   churn: 6 commit(s), +420/-110 lines | size: 1877 lines, 45 symbols | max complexity: 18 | used by: 2`;

  const hotspots = parseHotspots(hotspotText);
  assert.equal(hotspots.length, 1);
  assert.equal(hotspots[0].commits, 6);
  assert.equal(hotspots[0].maxComplexity, 18);
  assert.equal(hotspots[0].usedBy, 2);
});

test('coerceToolArguments converts numbers and booleans and reports missing required fields', () => {
  const tool = {
    name: 'find_symbol',
    inputSchema: {
      required: ['query'],
      properties: {
        query: { type: 'string' },
        limit: { type: 'number' },
        exported_only: { type: 'boolean' },
      },
    },
  };

  const missing = coerceToolArguments(tool, { query: '   ', limit: '15' });
  assert.deepEqual(missing.missingRequired, ['query']);

  const valid = coerceToolArguments(tool, {
    query: 'RankFiles',
    limit: '25',
    exported_only: true,
  });
  assert.deepEqual(valid.missingRequired, []);
  assert.deepEqual(valid.args, {
    query: 'RankFiles',
    limit: 25,
    exported_only: true,
  });

  assert.equal(getToolCategory('analyze_impact'), 'Impact & Review');
  assert.equal(getToolCategory('get_repo_map'), 'Navigation & Graph');
});

test('parseGraphTotals reports when get_project_graph cut the file list', () => {
  assert.deepEqual(parseGraphTotals('Project graph for /repo: 2500 files (showing 2000; raise limit or set scope)\n\nDirectories:'), {
    total: 2500,
    shown: 2000,
  });
  assert.deepEqual(parseGraphTotals('Project graph for /repo: 3 files\n'), { total: 3, shown: 3 });
  assert.equal(parseGraphTotals('The index for /repo has no supported source files.'), null);
});

test('booleanDefault reflects the defaults the Go schema describes', () => {
  const described = 'Persist summary into project memory (default true)';
  assert.equal(booleanDefault({ type: 'boolean', description: described }), true);
  assert.equal(booleanDefault({ type: 'boolean', description: 'Include bodies (default false)' }), false);
  assert.equal(booleanDefault({ type: 'boolean', default: true }), true);
  assert.equal(booleanDefault({ type: 'boolean' }), false);
});
