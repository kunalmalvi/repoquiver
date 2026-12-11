import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { NativeRepoQuiverEngine, isSecretFile } from './engine.ts';
import { RepoQuiverRuntime, validateGitRepoUrl } from './mcpBridge.ts';
import { handleMcpJsonRpc } from './mcpProtocol.ts';
import {
  buildAiSelfInstallPrompt,
  detectHarnesses,
  generateHarnessBundles,
  installAutoHarnesses,
  installHarnessBundle,
  uninstallHarnesses,
} from './harnessConfig.ts';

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

test('validateGitRepoUrl enforces strict https public repository URLs and blocks SSRF targets', () => {
  const ok = validateGitRepoUrl('https://github.com/kunalmalvi/repoquiver');
  assert.equal(ok.valid, true);
  assert.equal(ok.slug, 'kunalmalvi-repoquiver');

  const blocked = [
    'http://github.com/a/b',
    'file:///etc/passwd',
    'https://localhost/a/b',
    'https://127.0.0.1/a/b',
    'https://[::1]/a/b',
    'https://0.0.0.0/a/b',
    'https://10.0.0.1/a/b',
    'https://172.16.0.5/a/b',
    'https://192.168.1.10/a/b',
    'https://169.254.169.254/latest/meta-data',
    'https://internal.local/a/b',
    'https://git.corp.internal/a/b',
    'https://user:secret@github.com/a/b',
    'not-a-url',
  ];
  for (const url of blocked) {
    assert.equal(validateGitRepoUrl(url).valid, false, `Expected URL to be blocked: ${url}`);
  }
});

test('secret files and symlink escapes are blocked and HardcodedSecret values are redacted', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-sec-test-'));
  const outsideDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-outside-test-'));
  try {
    fs.writeFileSync(path.join(tmpDir, '.env'), 'DATABASE_URL=postgres://secret\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, '.env.example'), 'DATABASE_URL=postgres://example\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, 'server.key'), '-----BEGIN PRIVATE KEY-----\nsecret\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, 'credentials.json'), '{"token":"abc"}\n', 'utf8');
    fs.writeFileSync(
      path.join(tmpDir, 'leak.ts'),
      'export const apiKey = "sk-99887766554433221100aabbcc";\n',
      'utf8'
    );
    const outsideFile = path.join(outsideDir, 'outside.ts');
    fs.writeFileSync(outsideFile, 'export const secret = 1;\n', 'utf8');
    fs.symlinkSync(outsideFile, path.join(tmpDir, 'escape-link.ts'));

    assert.equal(isSecretFile('.env'), true);
    assert.equal(isSecretFile('.env.local'), true);
    assert.equal(isSecretFile('.env.example'), false);
    assert.equal(isSecretFile('certs/server.pem'), true);

    const engine = new NativeRepoQuiverEngine(tmpDir);
    assert.throws(() => engine.readSourceFile('.env'), /Access denied/);
    assert.throws(() => engine.readSourceFile('server.key'), /Access denied/);
    assert.throws(() => engine.readSourceFile('credentials.json'), /Access denied/);
    assert.throws(() => engine.readSourceFile('escape-link.ts'), /escapes project root via symlink/);
    // .env.example template remains readable
    assert.match(engine.readSourceFile('.env.example').content, /example/);

    // HardcodedSecret findings must redact literal value
    const audit = engine.runRepositoryAudit();
    const secretFinding = audit.findings.find((f) => f.pattern === 'HardcodedSecret' && f.file === 'leak.ts');
    assert.ok(secretFinding, 'Expected HardcodedSecret finding on leak.ts');
    assert.doesNotMatch(secretFinding.content, /sk-99887766554433221100aabbcc/);
    assert.match(secretFinding.content, /\[REDACTED\]/);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
    fs.rmSync(outsideDir, { recursive: true, force: true });
  }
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

test('sync_after_edit re-indexes modified files, detects regressions, finds affected tests, and updates persistent memory', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-sync-test-'));
  try {
    fs.writeFileSync(path.join(tmpDir, 'auth.ts'), 'export function verifyToken(t: string) { return t.length > 0; }\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, 'auth.test.ts'), 'import { verifyToken } from "./auth";\nconsole.log(verifyToken("x"));\n', 'utf8');

    const engine = new NativeRepoQuiverEngine(tmpDir);
    engine.ensureIndexed(true);

    // Simulate AI editing auth.ts with a new symbol + an insecure secret regression
    fs.writeFileSync(
      path.join(tmpDir, 'auth.ts'),
      'const apiKey = "sk-1234567890abcdefghijklmnop";\nexport function verifyToken(t: string) { return t.length > 0; }\nexport function refreshToken() { return apiKey; }\n',
      'utf8'
    );

    const res = await engine.syncAfterEdit({
      summary: 'Added refreshToken helper',
      trigger: 'mcp-harness',
    });

    assert.equal(res.event.updated, 1);
    assert.ok(res.event.filesChanged.includes('auth.ts'));
    assert.ok(res.event.issuesFound >= 1);
    assert.ok(res.event.affectedTests >= 1);
    assert.equal(res.event.memoryRecorded, true);
    assert.match(res.report, /HardcodedSecret/);
    assert.match(res.report, /auth\.test\.ts/);
    assert.match(res.report, /Autonomous memory updated/);

    // Verify new symbol is immediately queryable
    const sym = await engine.callTool('find_symbol', { query: 'refreshToken' });
    assert.match(sym.text, /refreshToken/);

    // Verify sync journal persisted
    const events = engine.getSyncEvents(5);
    assert.ok(events.length >= 1);
    assert.equal(events[0].summary, 'Added refreshToken helper');
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('handleMcpJsonRpc handles initialize, resources/read, prompts/list, and tools/call autonomously', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-rpc-test-'));
  const runtime = new RepoQuiverRuntime(tmpDir);
  try {
    fs.writeFileSync(path.join(tmpDir, 'index.ts'), 'export function hello() { return "world"; }\n', 'utf8');

    const init = await handleMcpJsonRpc(runtime, {
      jsonrpc: '2.0',
      id: 1,
      method: 'initialize',
      params: { protocolVersion: '2024-11-05' },
    });
    assert.ok(init && init.result);
    const initResult = init.result as { instructions: string; capabilities: { resources: unknown; prompts: unknown } };
    assert.match(initResult.instructions, /sync_after_edit/);
    assert.ok(initResult.capabilities.resources);
    assert.ok(initResult.capabilities.prompts);

    const resources = await handleMcpJsonRpc(runtime, { jsonrpc: '2.0', id: 2, method: 'resources/list' });
    const resList = (resources?.result as { resources: Array<{ uri: string }> }).resources;
    assert.ok(resList.some((r) => r.uri === 'repoquiver://brief'));

    const brief = await handleMcpJsonRpc(runtime, {
      jsonrpc: '2.0',
      id: 3,
      method: 'resources/read',
      params: { uri: 'repoquiver://brief' },
    });
    const briefText = (brief?.result as { contents: Array<{ text: string }> }).contents[0].text;
    assert.match(briefText, /Autonomous RepoQuiver Brief/);

    const toolsRes = await handleMcpJsonRpc(runtime, { jsonrpc: '2.0', id: 4, method: 'tools/list' });
    const tools = (toolsRes?.result as { tools: Array<{ name: string }> }).tools;
    assert.ok(tools.some((t) => t.name === 'sync_after_edit'));
    assert.ok(tools.some((t) => t.name === 'get_harness_brief'));
  } finally {
    runtime.shutdown();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('installHarnessBundle merges configs non-destructively while preserving existing user files', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-harness-test-'));
  try {
    // Pre-existing user .mcp.json and CLAUDE.md
    fs.writeFileSync(
      path.join(tmpDir, '.mcp.json'),
      JSON.stringify({ mcpServers: { existingTool: { command: 'echo' } } }, null, 2),
      'utf8'
    );
    fs.writeFileSync(path.join(tmpDir, 'CLAUDE.md'), '# Existing Project Notes\nKeep this intact.\n', 'utf8');

    const res = installHarnessBundle({
      projectRoot: tmpDir,
      harnessId: 'claude',
      serverOrigin: 'http://localhost:3000',
      stdioScriptPath: '/opt/repoquiver/server/mcpStdio.ts',
      transport: 'stdio-node',
    });

    assert.equal(res.bundle.installed, true);
    assert.deepEqual(res.writtenFiles, ['.mcp.json', '.claude/settings.json', 'CLAUDE.md']);

    const mcpJson = JSON.parse(fs.readFileSync(path.join(tmpDir, '.mcp.json'), 'utf8')) as {
      mcpServers: Record<string, unknown>;
    };
    assert.ok(mcpJson.mcpServers.existingTool, 'existing MCP server preserved');
    assert.ok(mcpJson.mcpServers.repoquiver, 'repoquiver MCP server added');

    const settingsJson = JSON.parse(fs.readFileSync(path.join(tmpDir, '.claude/settings.json'), 'utf8')) as {
      hooks: { PostToolUse: Array<{ matcher: string }> };
    };
    assert.equal(settingsJson.hooks.PostToolUse[0].matcher, 'Edit|Write|MultiEdit');

    const claudeMd = fs.readFileSync(path.join(tmpDir, 'CLAUDE.md'), 'utf8');
    assert.match(claudeMd, /Existing Project Notes/);
    assert.match(claudeMd, /sync_after_edit/);

    // Non-destructive uninstall must remove RepoQuiver blocks/keys while preserving user files
    const dryUninstall = uninstallHarnesses({ projectRoot: tmpDir, dryRun: true });
    assert.ok(dryUninstall.cleanedFiles.includes('.mcp.json'));
    assert.ok(dryUninstall.cleanedFiles.includes('CLAUDE.md'));
    assert.match(fs.readFileSync(path.join(tmpDir, 'CLAUDE.md'), 'utf8'), /sync_after_edit/);

    const uninstallRes = uninstallHarnesses({ projectRoot: tmpDir });
    assert.ok(uninstallRes.cleanedFiles.includes('.mcp.json'));
    assert.ok(uninstallRes.cleanedFiles.includes('CLAUDE.md'));
    assert.ok(uninstallRes.removedFiles.includes('.claude/settings.json'));

    const afterMcp = JSON.parse(fs.readFileSync(path.join(tmpDir, '.mcp.json'), 'utf8')) as {
      mcpServers: Record<string, unknown>;
    };
    assert.ok(afterMcp.mcpServers.existingTool, 'existing MCP server still preserved after uninstall');
    assert.equal(afterMcp.mcpServers.repoquiver, undefined, 'repoquiver removed after uninstall');

    const afterClaude = fs.readFileSync(path.join(tmpDir, 'CLAUDE.md'), 'utf8');
    assert.match(afterClaude, /Existing Project Notes/);
    assert.doesNotMatch(afterClaude, /REPOQUIVER:AUTO:START/);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('detectHarnesses and installAutoHarnesses wire detected harnesses with offline-capable hooks', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-auto-test-'));
  const fakeHome = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-home-test-'));
  try {
    fs.mkdirSync(path.join(fakeHome, '.claude'), { recursive: true });
    fs.mkdirSync(path.join(tmpDir, '.cursor'), { recursive: true });

    const detected = detectHarnesses(tmpDir, fakeHome);
    assert.equal(detected.claude.detected, true);
    assert.equal(detected.cursor.detected, true);
    assert.equal(detected.windsurf.detected, false);

    // Verify stdio-node uses offline CLI hook, not curl localhost:3000
    const stdioBundles = generateHarnessBundles({
      projectRoot: tmpDir,
      serverOrigin: 'http://localhost:3000',
      stdioScriptPath: '/opt/rq/server/mcpStdio.ts',
      cliScriptPath: '/opt/rq/server/cli.ts',
      transport: 'stdio-node',
      homeDir: fakeHome,
    });
    const claudeSettings = stdioBundles
      .find((b) => b.id === 'claude')!
      .files.find((f) => f.relPath === '.claude/settings.json')!.content;
    assert.match(claudeSettings, /cli\.ts.*sync/);
    assert.doesNotMatch(claudeSettings, /curl/);

    // Verify HTTP transport uses webhook curl hook
    const httpBundles = generateHarnessBundles({
      projectRoot: tmpDir,
      serverOrigin: 'http://localhost:3000',
      stdioScriptPath: '/opt/rq/server/mcpStdio.ts',
      cliScriptPath: '/opt/rq/server/cli.ts',
      transport: 'http',
      homeDir: fakeHome,
    });
    const httpSettings = httpBundles
      .find((b) => b.id === 'claude')!
      .files.find((f) => f.relPath === '.claude/settings.json')!.content;
    assert.match(httpSettings, /\/api\/harness\/sync/);

    const autoRes = installAutoHarnesses({
      projectRoot: tmpDir,
      serverOrigin: 'http://localhost:3000',
      stdioScriptPath: '/opt/rq/server/mcpStdio.ts',
      cliScriptPath: '/opt/rq/server/cli.ts',
      transport: 'stdio-node',
      mode: 'auto',
      homeDir: fakeHome,
    });
    assert.ok(autoRes.selectedHarnesses.includes('claude'));
    assert.ok(autoRes.selectedHarnesses.includes('cursor'));
    assert.ok(autoRes.selectedHarnesses.includes('universal'));
    assert.ok(fs.existsSync(path.join(tmpDir, 'AGENTS.md')));
    assert.ok(fs.existsSync(path.join(tmpDir, '.cursor/rules/repoquiver.mdc')));

    const prompt = buildAiSelfInstallPrompt({
      projectRoot: tmpDir,
      serverOrigin: 'http://localhost:3000',
      cliScriptPath: '/opt/rq/server/cli.ts',
      transport: 'stdio-node',
    });
    assert.match(prompt, /init --project/);
    assert.match(prompt, /sync_after_edit/);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
    fs.rmSync(fakeHome, { recursive: true, force: true });
  }
});

test('server/cli.ts executes init, doctor, and sync end-to-end', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-cli-test-'));
  try {
    fs.writeFileSync(path.join(tmpDir, 'app.ts'), 'export function greet(name: string) { return `Hi ${name}`; }\n', 'utf8');
    const cliPath = path.resolve(process.cwd(), 'server', 'cli.ts');
    const tsxCli = path.resolve(process.cwd(), 'node_modules', 'tsx', 'dist', 'cli.mjs');

    const initOut = execFileSync(
      process.execPath,
      [tsxCli, cliPath, 'init', '--project', tmpDir, '--harness', 'universal', '--json'],
      { encoding: 'utf8', timeout: 15_000 }
    );
    const initJson = JSON.parse(initOut) as { ok: boolean; writtenFiles: string[]; indexedFiles: number; toolCount: number };
    assert.equal(initJson.ok, true);
    assert.equal(initJson.toolCount, 40);
    assert.equal(initJson.indexedFiles, 1);
    assert.ok(initJson.writtenFiles.includes('AGENTS.md'));

    const doctorOut = execFileSync(
      process.execPath,
      [tsxCli, cliPath, 'doctor', '--project', tmpDir, '--json'],
      { encoding: 'utf8', timeout: 15_000 }
    );
    const doctorJson = JSON.parse(doctorOut) as { ok: boolean; installedHarnesses: string[]; toolCount: number };
    assert.equal(doctorJson.ok, true);
    assert.equal(doctorJson.toolCount, 40);
    assert.ok(doctorJson.installedHarnesses.includes('universal'));

    const syncOut = execFileSync(
      process.execPath,
      [tsxCli, cliPath, 'sync', '--project', tmpDir, '--summary', 'CLI post-edit sync test', '--json'],
      { encoding: 'utf8', timeout: 15_000 }
    );
    const syncJson = JSON.parse(syncOut) as { ok: boolean; event: { trigger: string; memoryRecorded: boolean } };
    assert.equal(syncJson.ok, true);
    assert.equal(syncJson.event.trigger, 'post-edit-hook');
    assert.equal(syncJson.event.memoryRecorded, true);

    const uninstallOut = execFileSync(
      process.execPath,
      [tsxCli, cliPath, 'uninstall', '--project', tmpDir, '--json'],
      { encoding: 'utf8', timeout: 15_000 }
    );
    const uninstallJson = JSON.parse(uninstallOut) as { ok: boolean; removedFiles: string[] };
    assert.equal(uninstallJson.ok, true);
    assert.ok(uninstallJson.removedFiles.includes('AGENTS.md'));
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('steady-state rescans preserve indexVersion, cache repository audits, and invalidate on file edits', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-cache-test-'));
  try {
    fs.writeFileSync(path.join(tmpDir, 'hub.ts'), 'export function core() { return 1; }\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, 'leaf1.ts'), 'import { core } from "./hub";\nexport const a = core();\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, 'leaf2.ts'), 'import { core } from "./hub";\nexport const b = core();\n', 'utf8');

    const engine = new NativeRepoQuiverEngine(tmpDir);
    const firstScan = engine.ensureIndexed(true);
    assert.equal(firstScan.added, 3);
    const v1 = engine.getIndexVersion();
    assert.equal(v1, 1);

    // Forced rescan with zero file changes must NOT bump indexVersion
    const secondScan = engine.ensureIndexed(true);
    assert.equal(secondScan.added, 0);
    assert.equal(secondScan.updated, 0);
    assert.equal(secondScan.removed, 0);
    assert.equal(engine.getIndexVersion(), v1);

    // First and second audit should report identical clean state
    const audit1 = engine.runRepositoryAudit();
    const audit2 = engine.runRepositoryAudit();
    assert.equal(audit1.scannedFiles, 3);
    assert.equal(audit2.scannedFiles, 3);
    assert.equal(audit2.findings.length, audit1.findings.length);

    // Modify one file on disk -> version bumps and audit cache invalidates immediately
    const newMtime = new Date(Date.now() + 2000);
    fs.writeFileSync(
      path.join(tmpDir, 'leaf2.ts'),
      'import { core } from "./hub";\nconst tls = { InsecureSkipVerify: true };\nexport const b = tls ? core() : 0;\n',
      'utf8'
    );
    fs.utimesSync(path.join(tmpDir, 'leaf2.ts'), newMtime, newMtime);

    const thirdScan = engine.ensureIndexed(true);
    assert.equal(thirdScan.updated, 1);
    assert.equal(engine.getIndexVersion(), v1 + 1);

    const audit3 = engine.runRepositoryAudit();
    assert.ok(audit3.findings.some((f) => f.file === 'leaf2.ts' && f.pattern === 'InsecureTLS'));
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('Float64Array PageRank ranks imported hub files above leaf files and supports focus_files', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-pr-test-'));
  try {
    fs.writeFileSync(path.join(tmpDir, 'hub.ts'), 'export function sharedCore() { return 42; }\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, 'svcA.ts'), 'import { sharedCore } from "./hub";\nexport function runA() { return sharedCore(); }\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, 'svcB.ts'), 'import { sharedCore } from "./hub";\nexport function runB() { return sharedCore(); }\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, 'isolated.ts'), 'export function lonely() { return 0; }\n', 'utf8');

    const engine = new NativeRepoQuiverEngine(tmpDir);
    const defaultMap = await engine.callTool('get_repo_map', { max_tokens: 4000, max_files: 10 });
    assert.equal(defaultMap.isError, false);
    const hubPos = defaultMap.text.indexOf('hub.ts');
    const isolatedPos = defaultMap.text.indexOf('isolated.ts');
    assert.ok(hubPos > 0 && isolatedPos > 0, 'Both hub.ts and isolated.ts should appear in repo map');
    assert.ok(hubPos < isolatedPos, 'Hub file with dependents should rank higher than isolated file');

    // Focus personalization should boost isolated.ts to the top
    const focusedMap = await engine.callTool('get_repo_map', {
      max_tokens: 4000,
      max_files: 10,
      focus_files: ['isolated.ts'],
    });
    assert.equal(focusedMap.isError, false);
    const focusedIsolatedPos = focusedMap.text.indexOf('isolated.ts');
    const focusedSvcAPos = focusedMap.text.indexOf('svcA.ts');
    assert.ok(focusedIsolatedPos < focusedSvcAPos, 'Focused file should rank above unfocused leaf');
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

