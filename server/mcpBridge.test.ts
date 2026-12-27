import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  GoEngineUnavailableError,
  GoMcpBridge,
  findAvailableGoBinary,
  isSecretFile,
  readConfinedSourceFile,
  validateGitRepoUrl,
} from './mcpBridge.ts';

test('GoMcpBridge refuses silent fallback and throws GoEngineUnavailableError when Go binary is absent', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-bridge-missing-'));
  const prevBin = process.env.REPOQUIVER_BIN;
  const prevPath = process.env.PATH;
  try {
    process.env.REPOQUIVER_BIN = path.join(tmpDir, 'nonexistent-repoquiver-bin');
    process.env.PATH = tmpDir; // Empty PATH so no repoquiver binary exists

    const probe = findAvailableGoBinary();
    assert.equal(probe.binaryPath, null);
    assert.ok(probe.checkedPaths.includes(process.env.REPOQUIVER_BIN));

    const bridge = new GoMcpBridge(tmpDir);
    await assert.rejects(
      () => bridge.ensureReady(),
      (err: unknown) => {
        assert.ok(err instanceof GoEngineUnavailableError);
        assert.equal(err.code, 'GO_ENGINE_UNAVAILABLE');
        assert.ok(err.diagnostics.checkedPaths.length > 0);
        return true;
      }
    );

    const status = bridge.getStatus();
    assert.equal(status.ok, false);
    assert.equal(status.ready, false);
    assert.equal(status.engineMode, 'unavailable');
    assert.equal(status.toolCount, 0);
    assert.match(status.error || '', /repoquiver/i);

    await assert.rejects(() => bridge.callTool('get_repo_map', {}), GoEngineUnavailableError);
  } finally {
    if (prevBin === undefined) delete process.env.REPOQUIVER_BIN;
    else process.env.REPOQUIVER_BIN = prevBin;
    process.env.PATH = prevPath;
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('GoMcpBridge speaks real JSON-RPC 2.0 over stdio pipes and proxies tools, resources, and notifications', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-bridge-stdio-'));
  const prevBin = process.env.REPOQUIVER_BIN;
  try {
    fs.writeFileSync(path.join(tmpDir, 'hello.go'), 'package main\n\nfunc Hello() string { return "hi" }\n', 'utf8');

    // Minimal executable stdio JSON-RPC 2.0 test peer exercising the real OS child-process pipe bridge
    const peerPath = path.join(tmpDir, 'fake-go-mcp.sh');
    const peerJs = path.join(tmpDir, 'peer.mjs');
    fs.writeFileSync(
      peerJs,
      `
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  const req = JSON.parse(trimmed);
  if (req.id === undefined || String(req.method || '').startsWith('notifications/')) return;
  const reply = (result) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: req.id, result }) + '\\n');
  if (req.method === 'initialize') {
    return reply({ protocolVersion: '2024-11-05', serverInfo: { name: 'RepoQuiver', version: '1.4.0' }, capabilities: { tools: {}, resources: {}, prompts: {} } });
  }
  if (req.method === 'tools/list') {
    return reply({ tools: [{ name: 'get_file_context', description: 'File context' }, { name: 'find_symbol', description: 'Find symbol' }] });
  }
  if (req.method === 'resources/list') {
    return reply({ resources: [{ uri: 'repoquiver://audit', name: 'Audit' }] });
  }
  if (req.method === 'prompts/list') {
    return reply({ prompts: [{ name: 'autonomous-start' }] });
  }
  if (req.method === 'resources/read') {
    return reply({ contents: [{ uri: req.params.uri, mimeType: 'application/json', text: JSON.stringify({ indexedFiles: 1, estimatedTokens: 12, importCycles: [], heuristicAudit: { filesScanned: 1, securityCount: 0, qualityCount: 0, styleCount: 0 }, largestFiles: [{ Path: 'hello.go', Tokens: 12 }] }) }] });
  }
  if (req.method === 'tools/call') {
    if (req.params.name === 'get_file_context') {
      return reply({ isError: false, content: [{ type: 'text', text: 'File: hello.go\\nLanguage: Go\\nLines: 3 | Size: 52 bytes | ~13 tokens\\n\\nExports:\\n  - Hello\\n\\nDepends on (local files):\\n  - internal/core.go\\n\\nUsed by:\\n  - cmd/main.go\\n\\nSymbols:\\n  - [function] func Hello() string (L3)\\n' }] });
    }
    return reply({ isError: false, content: [{ type: 'text', text: 'Matched symbol Hello in hello.go:3' }] });
  }
  reply({});
});
`,
      'utf8'
    );
    fs.writeFileSync(peerPath, `#!/usr/bin/env bash\nexec "${process.execPath}" "${peerJs}" "$@"\n`, { mode: 0o755 });

    process.env.REPOQUIVER_BIN = peerPath;
    const bridge = new GoMcpBridge(tmpDir);
    try {
      await bridge.ensureReady();
      const status = bridge.getStatus();
      assert.equal(status.ok, true);
      assert.equal(status.ready, true);
      assert.equal(status.engineMode, 'go-mcp');
      assert.equal(status.toolCount, 2);
      assert.equal(status.resourceCount, 1);
      assert.equal(status.promptCount, 1);

      const tools = await bridge.listTools();
      assert.equal(tools.length, 2);

      const callRes = await bridge.callTool('find_symbol', { query: 'Hello' });
      assert.equal(callRes.isError, false);
      assert.match(callRes.text, /Matched symbol Hello/);

      const audit = await bridge.getAuditReport();
      assert.equal(audit.indexedFiles, 1);
      assert.deepEqual(audit.largestFiles, [{ path: 'hello.go', tokens: 12 }]);

      const fileRes = await bridge.readSourceFileWithContext('hello.go');
      assert.equal(fileRes.language, 'Go');
      assert.deepEqual(fileRes.imports, ['internal/core.go']);
      assert.deepEqual(fileRes.dependents, ['cmd/main.go']);
      assert.deepEqual(fileRes.symbols.map((sym) => [sym.name, sym.line, sym.exported]), [['Hello', 3, true]]);
      assert.equal(fileRes.indexed, true);
      assert.match(fileRes.content, /func Hello/);

      const notifRes = await bridge.forwardJsonRpc({ jsonrpc: '2.0', method: 'notifications/initialized' });
      assert.equal(notifRes, null);

      const pingRes = await bridge.forwardJsonRpc({ jsonrpc: '2.0', id: 42, method: 'ping' });
      assert.deepEqual(pingRes, { jsonrpc: '2.0', id: 42, result: {} });
    } finally {
      bridge.shutdown();
    }
  } finally {
    if (prevBin === undefined) delete process.env.REPOQUIVER_BIN;
    else process.env.REPOQUIVER_BIN = prevBin;
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('validateGitRepoUrl enforces strict https public repository URLs and blocks SSRF targets', () => {
  const valid = validateGitRepoUrl('https://github.com/kunalmalvi/repoquiver.git');
  assert.equal(valid.valid, true);
  assert.equal(valid.slug, 'kunalmalvi-repoquiver');

  const blocked = [
    '',
    'http://github.com/kunalmalvi/repoquiver',
    'file:///etc/passwd',
    'https://localhost/owner/repo',
    'https://127.0.0.1/owner/repo',
    'https://169.254.169.254/latest/meta-data',
    'https://10.0.0.5/owner/repo',
    'https://192.168.1.10/owner/repo',
    'https://[::1]/owner/repo',
    'https://user:pass@github.com/owner/repo',
    'https://internal.local/owner/repo',
    'https://github.com/only-one-segment',
    'https://github.com/owner/repo\n--upload-pack=evil',
  ];
  for (const url of blocked) {
    assert.equal(validateGitRepoUrl(url).valid, false, `Expected URL to be blocked: ${url}`);
  }
});

test('isSecretFile and readConfinedSourceFile block secrets, path traversal, and symlink escapes', () => {
  assert.equal(isSecretFile('.env'), true);
  assert.equal(isSecretFile('.env.local'), true);
  assert.equal(isSecretFile('.env.production'), true);
  assert.equal(isSecretFile('.env.example'), false);
  assert.equal(isSecretFile('.env.template'), false);
  assert.equal(isSecretFile('certs/server.key'), true);
  assert.equal(isSecretFile('certs/server.pem'), true);
  assert.equal(isSecretFile('.ssh/id_rsa'), true);
  // Go's IsSecretFile rejects `id_ed25519.*`, public half included; the viewer mirrors it.
  assert.equal(isSecretFile('.ssh/id_ed25519.pub'), true);
  for (const blocked of [
    '.git/config',
    'vendor/lib/.git/HEAD',
    '.GIT/config',
    '.repoquiver/index/000001.vlog',
    'config/secrets.toml',
    '.dockercfg',
    '.env.dist',
    '.env.production.example',
  ]) {
    assert.equal(isSecretFile(blocked), true, blocked);
  }
  for (const allowed of ['.env.sample', '.github/workflows/ci.yml', '.gitignore', 'docs/git/notes.md']) {
    assert.equal(isSecretFile(allowed), false, allowed);
  }
  assert.equal(isSecretFile('config/service-account-prod.json'), true);
  assert.equal(isSecretFile('src/main.ts'), false);

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-confine-test-'));
  const outsideDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-outside-'));
  try {
    fs.writeFileSync(path.join(tmpDir, 'safe.ts'), 'export const ok = true;\n', 'utf8');
    fs.writeFileSync(path.join(tmpDir, '.env'), 'SECRET=super-secret\n', 'utf8');
    const outsideSecret = path.join(outsideDir, 'outside.txt');
    fs.writeFileSync(outsideSecret, 'outside-data\n', 'utf8');
    fs.symlinkSync(outsideSecret, path.join(tmpDir, 'escape-link.ts'));

    const safe = readConfinedSourceFile(tmpDir, 'safe.ts');
    assert.equal(safe.path, 'safe.ts');
    assert.match(safe.content, /export const ok = true/);

    assert.throws(() => readConfinedSourceFile(tmpDir, '.env'), /sensitive|secret/i);
    assert.throws(() => readConfinedSourceFile(tmpDir, '../../etc/passwd'), /stay inside/i);
    assert.throws(() => readConfinedSourceFile(tmpDir, 'escape-link.ts'), /outside/i);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
    fs.rmSync(outsideDir, { recursive: true, force: true });
  }
});
