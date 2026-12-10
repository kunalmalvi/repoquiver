import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { NativeRepoQuiverEngine } from './engine.ts';
import { validateGitRepoUrl } from './mcpBridge.ts';

test('NativeRepoQuiverEngine indexes real files, resolves imports, finds symbols, references, and blast-radius impact', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-engine-test-'));
  try {
    fs.writeFileSync(
      path.join(tmpDir, 'go.mod'),
      'module example.com/demo\n\ngo 1.23\n',
      'utf8'
    );
    fs.mkdirSync(path.join(tmpDir, 'core'), { recursive: true });
    fs.mkdirSync(path.join(tmpDir, 'app'), { recursive: true });

    fs.writeFileSync(
      path.join(tmpDir, 'core', 'math.go'),
      `package core

// Add computes the sum of two integers.
func Add(a, b int) int {
	return a + b
}
`,
      'utf8'
    );
    fs.writeFileSync(
      path.join(tmpDir, 'core', 'math_test.go'),
      `package core

import "testing"

func TestAdd(t *testing.T) {
	if Add(1, 2) != 3 {
		t.Fatal("bad sum")
	}
}
`,
      'utf8'
    );
    fs.writeFileSync(
      path.join(tmpDir, 'app', 'main.go'),
      `package main

import "example.com/demo/core"

func ComputeTotal() int {
	return core.Add(10, 20)
}
`,
      'utf8'
    );

    const engine = new NativeRepoQuiverEngine(tmpDir);
    const statsRes = await engine.callTool('get_token_stats', {});
    assert.equal(statsRes.isError, false);
    assert.match(statsRes.text, /Indexed files: 3/);

    const symRes = await engine.callTool('find_symbol', { query: 'Add', include_body: true });
    assert.equal(symRes.isError, false);
    assert.match(symRes.text, /Add \(function\) \[exported\] — core\/math\.go/);
    assert.match(symRes.text, /return a \+ b/);

    const refRes = await engine.callTool('find_references', { symbol: 'Add' });
    assert.equal(refRes.isError, false);
    assert.match(refRes.text, /app\/main\.go:6 \[call in ComputeTotal\]/);
    assert.match(refRes.text, /core\/math_test\.go:6/);

    const impactRes = await engine.callTool('analyze_impact', { file_path: 'core/math.go' });
    assert.equal(impactRes.isError, false);
    assert.match(impactRes.text, /Direct dependents: 1/);
    assert.match(impactRes.text, /app\/main\.go/);
    assert.match(impactRes.text, /core\/math_test\.go/);

    const source = engine.readSourceFile('core/math.go');
    assert.equal(source.language, 'Go');
    assert.deepEqual(source.dependents, ['app/main.go']);
    assert.equal(source.symbols[0].name, 'Add');

    // Path traversal must be rejected
    assert.throws(() => engine.readSourceFile('../etc/passwd'), /escapes project root/);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('validateGitRepoUrl enforces strict https public repository URLs', () => {
  const ok = validateGitRepoUrl('https://github.com/kunalmalvi/repoquiver');
  assert.equal(ok.valid, true);
  assert.equal(ok.slug, 'kunalmalvi-repoquiver');

  assert.equal(validateGitRepoUrl('http://github.com/a/b').valid, false);
  assert.equal(validateGitRepoUrl('file:///etc/passwd').valid, false);
  assert.equal(validateGitRepoUrl('https://localhost/a/b').valid, false);
  assert.equal(validateGitRepoUrl('not-a-url').valid, false);
});

test('runRepositoryAudit detects circular dependencies, security findings, complexity, and orphan modules', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-audit-test-'));
  try {
    fs.writeFileSync(
      path.join(tmpDir, 'a.ts'),
      `import { bFn } from './b';
export function aFn(x: number) {
  if (x > 1 && x < 10) {
    for (let i = 0; i < x; i++) {
      if (i % 2 === 0 || i === 3) return bFn(i);
    }
  }
  return 0;
}
`,
      'utf8'
    );
    fs.writeFileSync(
      path.join(tmpDir, 'b.ts'),
      `import { aFn } from './a';
const tlsFlag = { InsecureSkipVerify: true };
export function bFn(n: number) { return n > 0 ? aFn(n - 1) : (tlsFlag ? 1 : 0); }
`,
      'utf8'
    );
    fs.writeFileSync(
      path.join(tmpDir, 'orphan.ts'),
      `export function unusedHelper() { return 42; }\n`,
      'utf8'
    );

    const engine = new NativeRepoQuiverEngine(tmpDir);
    const audit = engine.runRepositoryAudit();

    assert.equal(audit.scannedFiles, 3);
    assert.equal(audit.circularDependencies.length, 1);
    assert.deepEqual(audit.circularDependencies[0], ['a.ts', 'b.ts']);
    assert.ok(audit.findings.some((f) => f.pattern === 'InsecureTLS' && f.file === 'b.ts'));
    assert.ok(audit.complexityHotspots.some((c) => c.name === 'aFn' && c.complexity >= 4));
    assert.ok(audit.orphanFiles.some((o) => o.path === 'orphan.ts'));
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
