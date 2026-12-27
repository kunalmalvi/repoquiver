import test from 'node:test';
import type { TestContext } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { GoMcpBridge, assertPublicHost, isPrivateAddress, validateGitRepoUrl } from './mcpBridge.ts';
import type { BridgeDependencies } from './mcpBridge.ts';

/**
 * Stdio JSON-RPC peer standing in for the Go binary. It answers `initialize`
 * slowly, so a previous child's exit lands while the next handshake is pending,
 * and refuses to start in a directory containing a FAIL_START file.
 */
const PEER = `
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
const project = process.argv[process.argv.indexOf('--project') + 1];
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const req = JSON.parse(line);
  if (req.id === undefined) return;
  const reply = (result) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: req.id, result }) + '\\n');
  if (req.method === 'initialize') {
    if (fs.existsSync(path.join(project, 'FAIL_START'))) process.exit(1);
    return setTimeout(() => reply({ protocolVersion: '2024-11-05' }), 100);
  }
  if (req.method === 'tools/list') return reply({ tools: [{ name: 'whoami' }] });
  if (req.method === 'tools/call') return reply({ content: [{ type: 'text', text: project }] });
  reply({});
});
`;

function setup(t: TestContext, dependencies: BridgeDependencies = {}) {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'rq-switch-'));
  const root = path.join(base, 'root');
  const outside = path.join(base, 'outside');
  for (const dir of [root, outside, path.join(root, 'a'), path.join(root, 'b'), path.join(root, 'bad')]) {
    fs.mkdirSync(dir);
  }
  fs.writeFileSync(path.join(root, 'bad', 'FAIL_START'), '');
  const peerJs = path.join(base, 'peer.mjs');
  const peer = path.join(base, 'peer.sh');
  fs.writeFileSync(peerJs, PEER);
  fs.writeFileSync(peer, `#!/bin/sh\nexec "${process.execPath}" "${peerJs}" "$@"\n`, { mode: 0o755 });

  const previous = process.env.REPOQUIVER_BIN;
  process.env.REPOQUIVER_BIN = peer;
  const bridge = new GoMcpBridge(root, dependencies);
  t.after(() => {
    bridge.shutdown();
    if (previous === undefined) delete process.env.REPOQUIVER_BIN;
    else process.env.REPOQUIVER_BIN = previous;
    fs.rmSync(base, { recursive: true, force: true });
  });
  return { bridge, root, outside };
}

const activeProject = async (bridge: GoMcpBridge) => (await bridge.callTool('whoami')).text;

test('repeated workspace switches succeed although the old child exits during the new handshake', async (t) => {
  const { bridge, root } = setup(t);
  await bridge.ensureReady();
  for (const target of [path.join(root, 'a'), path.join(root, 'b'), root, path.join(root, 'a')]) {
    await bridge.switchWorkspace(target);
    assert.equal(await activeProject(bridge), target);
  }
});

test('requests made during startup wait for the handshake', async (t) => {
  const { bridge } = setup(t);
  const starting = bridge.ensureReady();
  await bridge.ensureReady();
  assert.equal(bridge.getStatus().toolCount, 1);
  await starting;
});

test('a failed switch restores the previous workspace and does not undo a later switch', async (t) => {
  const { bridge, root } = setup(t);
  await bridge.ensureReady();

  await assert.rejects(() => bridge.switchWorkspace(path.join(root, 'bad')));
  assert.equal(bridge.getActiveRoot(), root);
  assert.equal(bridge.getStatus().ready, true);
  assert.equal(await activeProject(bridge), root);
  assert.equal(bridge.listWorkspaces().length, 1);

  const [failed, succeeded] = await Promise.allSettled([
    bridge.switchWorkspace(path.join(root, 'bad')),
    bridge.switchWorkspace(path.join(root, 'a')),
  ]);
  assert.equal(failed.status, 'rejected');
  assert.equal(succeeded.status, 'fulfilled');
  await bridge.whenIdle();
  assert.equal(await activeProject(bridge), path.join(root, 'a'));
});

test('a symlink inside the project cannot switch the workspace outside it', async (t) => {
  const { bridge, root, outside } = setup(t);
  fs.symlinkSync(outside, path.join(root, 'escape'));
  await assert.rejects(() => bridge.switchWorkspace(path.join(root, 'escape')), /must be within/);
  assert.equal(bridge.getActiveRoot(), root);
});

test('a broken stdin pipe does not crash the server', async (t) => {
  const { bridge } = setup(t);
  await bridge.ensureReady();
  const internals = bridge as unknown as { proc: { stdin: NodeJS.WritableStream } };
  const epipe = Object.assign(new Error('write EPIPE'), { code: 'EPIPE' });
  assert.doesNotThrow(() => internals.proc.stdin.emit('error', epipe));
});

test('clone URLs keep hosts apart and lose trailing dots', () => {
  const github = validateGitRepoUrl('https://github.com/owner/repo');
  const gitlab = validateGitRepoUrl('https://gitlab.com/owner/repo');
  const nested = validateGitRepoUrl('https://gitlab.com/group/owner/repo');
  assert.equal(new Set([github.dirName, gitlab.dirName, nested.dirName]).size, 3);
  assert.equal(validateGitRepoUrl('https://GitHub.com./owner/repo.git/').dirName, github.dirName);
  assert.equal(validateGitRepoUrl('https://github.com./owner/repo').normalized, 'https://github.com/owner/repo');
  for (const url of ['https://localhost./a/b', 'https://db.internal./a/b', 'https://127.0.0.1./a/b']) {
    assert.equal(validateGitRepoUrl(url).valid, false, url);
  }
});

test('hosts resolving to private addresses are rejected', async () => {
  for (const address of ['127.0.0.1', '10.1.2.3', '169.254.169.254', '192.168.0.9', '::1', 'fd00::1', '::ffff:10.0.0.1']) {
    assert.equal(isPrivateAddress(address), true, address);
    await assert.rejects(
      () => assertPublicHost('repo.example.com', async () => [{ address: '93.184.216.34' }, { address }]),
      /private address/
    );
  }
  assert.equal(isPrivateAddress('93.184.216.34'), false);
  assert.equal(isPrivateAddress('2606:2800:220:1:248:1893:25c8:1946'), false);
  await assert.rejects(() => assertPublicHost('nope.example.com', async () => Promise.reject(new Error('ENOTFOUND'))), /resolve/);
});

/** Replaces `git` and DNS so clone handling runs without a network. */
function fakeRemote() {
  const state = { origin: '', failPull: false, calls: [] as string[][], onClone: () => {} };
  const dependencies: BridgeDependencies = {
    lookup: async () => [{ address: '93.184.216.34' }],
    runGit: async (args, options) => {
      state.calls.push(args);
      if (args[0] === 'clone') {
        const target = args[args.length - 1];
        fs.mkdirSync(path.join(target, '.git'), { recursive: true });
        state.origin = args[args.length - 2];
        state.onClone();
        options.signal?.throwIfAborted();
      }
      if (args[0] === 'pull' && state.failPull) throw new Error('fatal: unable to access remote');
      return { stdout: args[0] === 'config' ? `${state.origin}\n` : '' };
    },
  };
  return { state, dependencies };
}

function uniqueRepo(t: TestContext) {
  const url = `https://git.example.com/owner/repo-${process.pid}-${Math.random().toString(36).slice(2, 8)}`;
  const dir = path.join(os.tmpdir(), 'repoquiver-workspaces', validateGitRepoUrl(url).dirName);
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return { url, dir };
}

test('an existing clone reports a failed pull and is refused when its origin differs', async (t) => {
  const { state, dependencies } = fakeRemote();
  const { bridge, root } = setup(t, dependencies);
  const { url, dir } = uniqueRepo(t);

  const first = await bridge.cloneAndActivateRepo(url);
  assert.equal(first.path, dir);
  assert.equal(first.warning, undefined);

  state.failPull = true;
  const second = await bridge.cloneAndActivateRepo(url);
  assert.match(second.warning ?? '', /Could not update.*unable to access remote/);
  assert.equal(bridge.listWorkspaces().find((w) => w.path === dir)?.warning, undefined);

  await bridge.switchWorkspace(root);
  state.origin = 'https://other.example.com/owner/repo';
  await assert.rejects(() => bridge.cloneAndActivateRepo(url), /different origin/);
  assert.equal(bridge.getActiveRoot(), root);
});

test('cancelling a clone never switches the workspace, during the download or the activation', async (t) => {
  const { state, dependencies } = fakeRemote();
  const { bridge, root } = setup(t, dependencies);
  await bridge.ensureReady();

  const downloading = uniqueRepo(t);
  const first = new AbortController();
  state.onClone = () => first.abort();
  await assert.rejects(() => bridge.cloneAndActivateRepo(downloading.url, first.signal));
  assert.equal(bridge.getActiveRoot(), root);
  assert.equal(fs.existsSync(downloading.dir), false);

  const activating = uniqueRepo(t);
  const second = new AbortController();
  // The peer takes at least 100ms to answer, so this fires while the new engine is starting.
  state.onClone = () => void setTimeout(() => second.abort(), 30);
  await assert.rejects(() => bridge.cloneAndActivateRepo(activating.url, second.signal));
  assert.equal(bridge.getActiveRoot(), root);
  assert.equal(await activeProject(bridge), root);
  assert.equal(bridge.listWorkspaces().length, 1);
});
