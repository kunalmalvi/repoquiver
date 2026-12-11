#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { NativeRepoQuiverEngine } from './engine.ts';
import {
  generateHarnessBundles,
  installAutoHarnesses,
  installHarnessBundle,
  uninstallHarnesses,
} from './harnessConfig.ts';
import type { HarnessId, TransportMode } from './harnessConfig.ts';
import { RepoQuiverRuntime } from './mcpBridge.ts';
import { handleMcpJsonRpc } from './mcpProtocol.ts';
import type { McpJsonRpcRequest } from './mcpProtocol.ts';
import { MCP_TOOL_SCHEMAS } from './toolSchemas.ts';

const VERSION = '1.4.0';
const THIS_FILE = fileURLToPath(import.meta.url);
const STDIO_SCRIPT = path.resolve(path.dirname(THIS_FILE), 'mcpStdio.ts');

interface ParsedArgs {
  command: string;
  flags: Record<string, string | boolean>;
}

function parseCliArgs(argv: string[]): ParsedArgs {
  const flags: Record<string, string | boolean> = {};
  let command = 'serve';
  let i = 0;

  if (argv.length > 0 && !argv[0].startsWith('-')) {
    command = argv[0];
    i = 1;
  }

  while (i < argv.length) {
    const arg = argv[i];
    if (arg === '-h' || arg === '--help') {
      flags.help = true;
      i += 1;
      continue;
    }
    if (arg === '-v' || arg === '--version') {
      flags.version = true;
      i += 1;
      continue;
    }
    if (arg === '-p' && argv[i + 1]) {
      flags.project = argv[i + 1];
      i += 2;
      continue;
    }
    if (arg.startsWith('--')) {
      const eq = arg.indexOf('=');
      if (eq !== -1) {
        flags[arg.slice(2, eq)] = arg.slice(eq + 1);
        i += 1;
      } else if (argv[i + 1] && !argv[i + 1].startsWith('-')) {
        flags[arg.slice(2)] = argv[i + 1];
        i += 2;
      } else {
        flags[arg.slice(2)] = true;
        i += 1;
      }
      continue;
    }
    i += 1;
  }

  return { command, flags };
}

function printUsage(): void {
  process.stdout.write(`RepoQuiver ${VERSION} — Autonomous Codebase Intelligence MCP Server

Usage:
  repoquiver [command] [flags]

Commands:
  init       Auto-detect AI coding harnesses and install MCP configs, agent rules, and post-edit hooks
  uninstall  Safely remove only RepoQuiver-managed MCP entries, marker blocks, and hooks
  serve      Start the MCP stdio server (default when no command is given)
  sync       Run incremental post-edit re-index, heuristic checks, and memory update
  doctor     Verify runtime, Git availability, repository index, and installed AI harness configs

Flags:
  --project <dir>         Target repository directory (default: PROJECT_PATH or current directory)
  --harness <target>      init: auto (default), all, claude, cursor, windsurf, vscode, universal
  --transport <mode>      init: stdio-node (default), stdio-go, or http
  --server-url <url>      init: base URL for HTTP transport (default: http://localhost:3000)
  --dry-run               init/uninstall: preview changes without modifying files
  --files <a,b>           sync: comma-separated list of edited files (auto-detected if omitted)
  --summary <text>        sync: short summary recorded into persistent project memory
  --trigger <source>      sync: post-edit-hook | mcp-harness | manual (default: post-edit-hook)
  --json                  Emit structured JSON output (init, uninstall, sync, doctor)
  --list-tools            Print all ${MCP_TOOL_SCHEMAS.length} MCP tool names and exit
  --version, -v           Print version and exit
  --help, -h              Show this help text

Examples:
  node server/cli.ts init --project /path/to/repo --harness auto --dry-run
  node server/cli.ts uninstall --project /path/to/repo
  node server/cli.ts doctor --project /path/to/repo
  node server/cli.ts sync --project /path/to/repo --summary "Refactored auth middleware"
  node server/cli.ts serve --project /path/to/repo
`);
}

function getStringFlag(flags: Record<string, string | boolean>, key: string, fallback = ''): string {
  const val = flags[key];
  return typeof val === 'string' && val.trim() ? val.trim() : fallback;
}

function resolveProjectDir(flags: Record<string, string | boolean>): string {
  const raw = getStringFlag(flags, 'project', process.env.PROJECT_PATH || process.cwd());
  return path.resolve(raw);
}

function validateTransport(raw: string): TransportMode {
  if (raw === 'http' || raw === 'stdio-go' || raw === 'stdio-node') return raw;
  return 'stdio-node';
}

async function runInit(flags: Record<string, string | boolean>): Promise<number> {
  const projectRoot = resolveProjectDir(flags);
  if (!fs.existsSync(projectRoot) || !fs.statSync(projectRoot).isDirectory()) {
    process.stderr.write(`Error: project directory not found: ${projectRoot}\n`);
    return 1;
  }

  const harnessArg = getStringFlag(flags, 'harness', 'auto').toLowerCase();
  const transport = validateTransport(getStringFlag(flags, 'transport', 'stdio-node'));
  const serverOrigin = getStringFlag(flags, 'server-url', 'http://localhost:3000');
  const dryRun = Boolean(flags['dry-run']);
  const jsonOut = Boolean(flags.json);

  const validSingle: HarnessId[] = ['claude', 'cursor', 'windsurf', 'vscode', 'universal'];
  let selectedHarnesses: HarnessId[] = [];
  let writtenFiles: string[] = [];

  if (harnessArg === 'auto' || harnessArg === 'all') {
    const res = installAutoHarnesses({
      projectRoot,
      serverOrigin,
      stdioScriptPath: STDIO_SCRIPT,
      cliScriptPath: THIS_FILE,
      transport,
      mode: harnessArg,
      dryRun,
    });
    selectedHarnesses = res.selectedHarnesses;
    writtenFiles = res.writtenFiles;
  } else if (validSingle.includes(harnessArg as HarnessId)) {
    const res = installHarnessBundle({
      projectRoot,
      harnessId: harnessArg as HarnessId,
      serverOrigin,
      stdioScriptPath: STDIO_SCRIPT,
      cliScriptPath: THIS_FILE,
      transport,
      dryRun,
    });
    selectedHarnesses = [harnessArg as HarnessId];
    writtenFiles = res.writtenFiles;
  } else {
    process.stderr.write(
      `Error: unsupported --harness "${harnessArg}". Use auto, all, claude, cursor, windsurf, vscode, or universal.\n`
    );
    return 2;
  }

  let indexedFiles = 0;
  if (!dryRun) {
    const engine = new NativeRepoQuiverEngine(projectRoot);
    const stats = engine.ensureIndexed(true);
    indexedFiles = stats.added + stats.updated + stats.unchanged;
  }

  if (jsonOut) {
    process.stdout.write(
      JSON.stringify(
        {
          ok: true,
          version: VERSION,
          dryRun,
          projectRoot,
          transport,
          harnesses: selectedHarnesses,
          writtenFiles,
          indexedFiles,
          toolCount: MCP_TOOL_SCHEMAS.length,
        },
        null,
        2
      ) + '\n'
    );
    return 0;
  }

  process.stdout.write(`RepoQuiver ${VERSION} ${dryRun ? 'dry-run preview' : 'initialized'} for ${projectRoot}\n`);
  process.stdout.write(`  Transport: ${transport}\n`);
  process.stdout.write(`  Harnesses: ${selectedHarnesses.join(', ')}\n`);
  process.stdout.write(`  Files configured (${writtenFiles.length}): ${writtenFiles.join(', ')}\n`);
  if (!dryRun) {
    process.stdout.write(`  Initial index: ${indexedFiles} source files ready (${MCP_TOOL_SCHEMAS.length} MCP tools)\n`);
  }
  return 0;
}

async function runUninstall(flags: Record<string, string | boolean>): Promise<number> {
  const projectRoot = resolveProjectDir(flags);
  if (!fs.existsSync(projectRoot) || !fs.statSync(projectRoot).isDirectory()) {
    process.stderr.write(`Error: project directory not found: ${projectRoot}\n`);
    return 1;
  }
  const dryRun = Boolean(flags['dry-run']);
  const res = uninstallHarnesses({ projectRoot, dryRun });
  if (flags.json) {
    process.stdout.write(JSON.stringify({ ok: true, version: VERSION, ...res }, null, 2) + '\n');
    return 0;
  }
  process.stdout.write(`RepoQuiver ${VERSION} ${dryRun ? 'uninstall dry-run' : 'uninstalled'} for ${projectRoot}\n`);
  process.stdout.write(`  Cleaned files (${res.cleanedFiles.length}): ${res.cleanedFiles.join(', ') || 'none'}\n`);
  process.stdout.write(`  Removed files (${res.removedFiles.length}): ${res.removedFiles.join(', ') || 'none'}\n`);
  return 0;
}

async function runSync(flags: Record<string, string | boolean>): Promise<number> {
  const projectRoot = resolveProjectDir(flags);
  if (!fs.existsSync(projectRoot) || !fs.statSync(projectRoot).isDirectory()) {
    process.stderr.write(`Error: project directory not found: ${projectRoot}\n`);
    return 1;
  }

  const filesRaw = getStringFlag(flags, 'files', '');
  const files = filesRaw
    ? filesRaw
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean)
    : [];
  const summary = getStringFlag(flags, 'summary', 'Autonomous post-edit sync');
  const triggerRaw = getStringFlag(flags, 'trigger', 'post-edit-hook');
  const trigger: 'auto-watch' | 'mcp-harness' | 'post-edit-hook' | 'manual' =
    triggerRaw === 'mcp-harness' || triggerRaw === 'manual' || triggerRaw === 'auto-watch'
      ? triggerRaw
      : 'post-edit-hook';

  const engine = new NativeRepoQuiverEngine(projectRoot);
  engine.ensureIndexed();
  const result = await engine.syncAfterEdit({
    files,
    summary,
    trigger,
    recordMemory: true,
    runChecks: true,
  });

  if (flags.json) {
    process.stdout.write(JSON.stringify({ ok: true, event: result.event }, null, 2) + '\n');
  } else {
    process.stdout.write(`${result.report}\n`);
  }
  return 0;
}

async function runDoctor(flags: Record<string, string | boolean>): Promise<number> {
  const projectRoot = resolveProjectDir(flags);
  const exists = fs.existsSync(projectRoot) && fs.statSync(projectRoot).isDirectory();
  if (!exists) {
    process.stderr.write(`Error: project directory not found: ${projectRoot}\n`);
    return 1;
  }

  let gitVersion = 'unavailable';
  try {
    gitVersion = execFileSync('git', ['--version'], { encoding: 'utf8', timeout: 4000 }).trim();
  } catch {
    // git optional
  }

  const engine = new NativeRepoQuiverEngine(projectRoot);
  const indexStats = engine.ensureIndexed(true);
  const indexedFiles = indexStats.added + indexStats.updated + indexStats.unchanged;
  const bundles = generateHarnessBundles({
    projectRoot,
    serverOrigin: getStringFlag(flags, 'server-url', 'http://localhost:3000'),
    stdioScriptPath: STDIO_SCRIPT,
    cliScriptPath: THIS_FILE,
    transport: validateTransport(getStringFlag(flags, 'transport', 'stdio-node')),
  });

  const installed = bundles.filter((b) => b.installed).map((b) => b.id);
  const detected = bundles.filter((b) => b.detected).map((b) => b.id);

  const report = {
    ok: true,
    version: VERSION,
    nodeVersion: process.version,
    git: gitVersion,
    projectRoot,
    indexedFiles,
    toolCount: MCP_TOOL_SCHEMAS.length,
    detectedHarnesses: detected,
    installedHarnesses: installed,
    ready: indexedFiles >= 0,
  };

  if (flags.json) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    return 0;
  }

  process.stdout.write(`RepoQuiver Doctor (${VERSION})\n`);
  process.stdout.write(`  Node.js:            ${report.nodeVersion}\n`);
  process.stdout.write(`  Git:                ${report.git}\n`);
  process.stdout.write(`  Project:            ${report.projectRoot}\n`);
  process.stdout.write(`  Indexed files:      ${report.indexedFiles} (${report.toolCount} MCP tools ready)\n`);
  process.stdout.write(`  Detected harnesses: ${detected.length ? detected.join(', ') : 'none'}\n`);
  process.stdout.write(`  Installed configs:  ${installed.length ? installed.join(', ') : 'none (run "init --harness auto")'}\n`);
  return 0;
}

async function runServe(flags: Record<string, string | boolean>): Promise<number> {
  const projectRoot = resolveProjectDir(flags);
  const runtime = new RepoQuiverRuntime(projectRoot);
  await runtime.ensureReady();

  process.stderr.write(
    `[RepoQuiver ${VERSION}] Autonomous MCP stdio server ready for ${runtime.getActiveRoot()} (auto-watch: ${runtime.getAutoWatchStatus().active ? 'on' : 'off'})\n`
  );

  const rl = readline.createInterface({
    input: process.stdin,
    crlfDelay: Infinity,
  });

  return new Promise<number>((resolve) => {
    rl.on('line', (line) => {
      const trimmed = line.trim();
      if (!trimmed) return;
      let parsed: McpJsonRpcRequest;
      try {
        parsed = JSON.parse(trimmed) as McpJsonRpcRequest;
      } catch {
        process.stdout.write(
          `${JSON.stringify({
            jsonrpc: '2.0',
            id: null,
            error: { code: -32700, message: 'Parse error: invalid JSON' },
          })}\n`
        );
        return;
      }
      void handleMcpJsonRpc(runtime, parsed).then((response) => {
        if (response) {
          process.stdout.write(`${JSON.stringify(response)}\n`);
        }
      });
    });

    const cleanup = () => {
      runtime.shutdown();
      resolve(0);
    };
    rl.on('close', cleanup);
    process.on('SIGINT', cleanup);
    process.on('SIGTERM', cleanup);
  });
}

async function main(): Promise<void> {
  const { command, flags } = parseCliArgs(process.argv.slice(2));

  if (flags.help || command === 'help') {
    printUsage();
    process.exit(0);
  }
  if (flags.version) {
    process.stdout.write(`repoquiver ${VERSION}\n`);
    process.exit(0);
  }
  if (flags['list-tools']) {
    process.stdout.write(`${MCP_TOOL_SCHEMAS.map((t) => t.name).join('\n')}\n`);
    process.exit(0);
  }

  let code = 0;
  switch (command) {
    case 'init':
      code = await runInit(flags);
      break;
    case 'uninstall':
      code = await runUninstall(flags);
      break;
    case 'sync':
      code = await runSync(flags);
      break;
    case 'doctor':
      code = await runDoctor(flags);
      break;
    case 'serve':
      code = await runServe(flags);
      break;
    default:
      process.stderr.write(`Unknown command: ${command}\nRun with --help for usage.\n`);
      code = 2;
      break;
  }

  process.exit(code);
}

void main().catch((err) => {
  process.stderr.write(`[RepoQuiver] Fatal error: ${err instanceof Error ? err.message : String(err)}\n`);
  process.exit(1);
});
