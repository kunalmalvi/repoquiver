import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export type HarnessId = 'claude' | 'cursor' | 'windsurf' | 'vscode' | 'universal';
export type TransportMode = 'stdio-node' | 'stdio-go' | 'http';

export interface HarnessFileSpec {
  relPath: string;
  format: 'json' | 'markdown';
  purpose: string;
  content: string;
}

export interface HarnessBundle {
  id: HarnessId;
  name: string;
  summary: string;
  detected: boolean;
  detectionReason: string;
  installed: boolean;
  installedFiles: string[];
  files: HarnessFileSpec[];
}

export interface AutoInstallResult {
  mode: 'auto' | 'all';
  selectedHarnesses: HarnessId[];
  writtenFiles: string[];
  bundles: HarnessBundle[];
}

const MARKER_START = '<!-- REPOQUIVER:AUTO:START -->';
const MARKER_END = '<!-- REPOQUIVER:AUTO:END -->';

export const AUTONOMOUS_AGENT_RULES = `## RepoQuiver Autonomous Codebase Intelligence

RepoQuiver is connected via MCP and watches this repository automatically. Operate it completely autonomously without asking the user to run, index, or update it:

1. **Orient automatically**: On your first turn or when starting a new task, call \`get_harness_brief()\` (or read \`repoquiver://brief\`) and \`get_task_context(task, file_path)\` instead of scanning files manually.
2. **Navigate by symbols**: Use \`find_symbol(query, include_body=true)\` and \`find_references(symbol)\` for exact definitions and call sites.
3. **Check blast radius before edits**: Before modifying shared or core files, call \`analyze_impact(file_path, symbol)\` to inspect transitive dependents, callers, and affected test files.
4. **Always sync & verify after edits**: Immediately after editing, creating, or deleting code files, ALWAYS call \`sync_after_edit(files, summary)\` automatically. It incrementally updates the symbol/import graph, checks for security regressions or circular imports, lists affected tests to run, and persists project memory for future sessions. Fix any reported regressions before replying.`;

function existsAny(pathsToCheck: string[]): string | null {
  for (const p of pathsToCheck) {
    try {
      if (fs.existsSync(p)) return p;
    } catch {
      // ignore permission errors
    }
  }
  return null;
}

export function detectHarnesses(
  projectRoot: string,
  homeDir: string = os.homedir()
): Record<HarnessId, { detected: boolean; reason: string }> {
  const root = path.resolve(projectRoot);

  const claudeHit = existsAny([
    path.join(root, '.claude'),
    path.join(root, 'CLAUDE.md'),
    path.join(root, '.mcp.json'),
    path.join(homeDir, '.claude'),
    path.join(homeDir, '.claude.json'),
  ]);

  const cursorHit = existsAny([
    path.join(root, '.cursor'),
    path.join(root, '.cursorrules'),
    path.join(homeDir, '.cursor'),
  ]);

  const windsurfHit = existsAny([
    path.join(root, '.windsurf'),
    path.join(root, '.windsurfrules'),
    path.join(homeDir, '.codeium', 'windsurf'),
  ]);

  const vscodeHit = existsAny([
    path.join(root, '.vscode'),
    path.join(root, '.github', 'copilot-instructions.md'),
    path.join(homeDir, '.vscode'),
  ]);

  const universalHit = existsAny([
    path.join(root, 'AGENTS.md'),
    path.join(homeDir, '.codex'),
    path.join(homeDir, '.opencode'),
  ]);

  const describeHit = (hit: string | null, fallback: string): string => {
    if (!hit) return fallback;
    if (hit.startsWith(root)) {
      return `Found ${path.relative(root, hit) || '.'} in workspace`;
    }
    return `Detected ${path.basename(hit)} in user profile`;
  };

  return {
    claude: {
      detected: Boolean(claudeHit),
      reason: describeHit(claudeHit, 'Not detected in workspace or user profile'),
    },
    cursor: {
      detected: Boolean(cursorHit),
      reason: describeHit(cursorHit, 'Not detected in workspace or user profile'),
    },
    windsurf: {
      detected: Boolean(windsurfHit),
      reason: describeHit(windsurfHit, 'Not detected in workspace or user profile'),
    },
    vscode: {
      detected: Boolean(vscodeHit),
      reason: describeHit(vscodeHit, 'Not detected in workspace or user profile'),
    },
    universal: {
      detected: Boolean(universalHit) || (!claudeHit && !cursorHit && !windsurfHit && !vscodeHit),
      reason: universalHit
        ? describeHit(universalHit, '')
        : 'Universal fallback (AGENTS.md + MCP config)',
    },
  };
}

function buildServerEntry(
  transport: TransportMode,
  projectRoot: string,
  serverOrigin: string,
  stdioScriptPath: string
): Record<string, unknown> {
  if (transport === 'http') {
    return {
      type: 'http',
      url: `${serverOrigin.replace(/\/+$/, '')}/mcp`,
    };
  }
  if (transport === 'stdio-go') {
    return {
      command: 'repoquiver',
      args: ['--project', projectRoot],
      env: {
        PROJECT_PATH: projectRoot,
        WATCH: 'true',
      },
    };
  }
  return {
    command: 'node',
    args: [stdioScriptPath, '--project', projectRoot],
    env: {
      PROJECT_PATH: projectRoot,
      WATCH: 'true',
    },
  };
}

function buildMarkedMarkdown(body: string): string {
  return `${MARKER_START}\n${body.trim()}\n${MARKER_END}\n`;
}

function buildCursorRuleMdc(): string {
  return `---
description: Autonomous RepoQuiver MCP codebase intelligence and mandatory post-edit sync
globs: "**/*"
alwaysApply: true
---

${AUTONOMOUS_AGENT_RULES}
`;
}

function shellQuote(value: string): string {
  return `"${value.replace(/(["\\$`])/g, '\\$1')}"`;
}

function buildClaudePostToolHook(opts: {
  transport: TransportMode;
  projectRoot: string;
  serverOrigin: string;
  cliScriptPath: string;
}): Record<string, unknown> {
  let command: string;
  if (opts.transport === 'http') {
    const syncUrl = `${opts.serverOrigin.replace(/\/+$/, '')}/api/harness/sync`;
    command = `curl -fsS -X POST ${shellQuote(syncUrl)} -H "Content-Type: application/json" -d '{"trigger":"post-edit-hook","summary":"RepoQuiver PostToolUse auto-sync"}' >/dev/null 2>&1 || true`;
  } else if (opts.transport === 'stdio-go') {
    command = `repoquiver sync --project ${shellQuote(opts.projectRoot)} --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true`;
  } else {
    command = `node ${shellQuote(opts.cliScriptPath)} sync --project ${shellQuote(opts.projectRoot)} --trigger post-edit-hook --summary "PostToolUse auto-sync" >/dev/null 2>&1 || true`;
  }

  return {
    matcher: 'Edit|Write|MultiEdit',
    hooks: [
      {
        type: 'command',
        command,
      },
    ],
  };
}

export function buildAiSelfInstallPrompt(opts: {
  projectRoot: string;
  serverOrigin: string;
  cliScriptPath: string;
  transport: TransportMode;
}): string {
  const initCmd =
    opts.transport === 'stdio-go'
      ? `repoquiver init --project "${opts.projectRoot}" --harness auto --transport stdio-go`
      : opts.transport === 'http'
        ? `node "${opts.cliScriptPath}" init --project "${opts.projectRoot}" --harness auto --transport http --server-url "${opts.serverOrigin}"`
        : `node "${opts.cliScriptPath}" init --project "${opts.projectRoot}" --harness auto --transport stdio-node`;

  return [
    'Install and activate RepoQuiver MCP autonomously for this repository:',
    `1. Run: ${initCmd}`,
    `2. Verify with: ${opts.transport === 'stdio-go' ? `repoquiver doctor --project "${opts.projectRoot}"` : `node "${opts.cliScriptPath}" doctor --project "${opts.projectRoot}"`}`,
    `3. Read the machine-readable specification at ${opts.serverOrigin.replace(/\/+$/, '')}/llms.txt (or ./llms.txt) if you need tool details.`,
    '4. From now on, orient with get_harness_brief(), check blast radius with analyze_impact(), and automatically call sync_after_edit(files, summary) after every code edit without asking me.',
  ].join('\n');
}

export function generateHarnessBundles(opts: {
  projectRoot: string;
  serverOrigin: string;
  stdioScriptPath: string;
  cliScriptPath?: string;
  transport?: TransportMode;
  homeDir?: string;
}): HarnessBundle[] {
  const transport = opts.transport ?? 'stdio-node';
  const cliScriptPath =
    opts.cliScriptPath ?? path.resolve(path.dirname(opts.stdioScriptPath), 'cli.ts');
  const entry = buildServerEntry(transport, opts.projectRoot, opts.serverOrigin, opts.stdioScriptPath);
  const httpEntry = buildServerEntry('http', opts.projectRoot, opts.serverOrigin, opts.stdioScriptPath);
  const detectedMap = detectHarnesses(opts.projectRoot, opts.homeDir);

  const checkInstalled = (paths: string[]): string[] =>
    paths.filter((rel) => {
      const full = path.join(opts.projectRoot, rel);
      if (!fs.existsSync(full)) return false;
      try {
        const lower = fs.readFileSync(full, 'utf8').toLowerCase();
        return (
          lower.includes('repoquiver') ||
          lower.includes('/api/harness/sync') ||
          lower.includes('post-edit-hook')
        );
      } catch {
        return false;
      }
    });

  const claudeFiles: HarnessFileSpec[] = [
    {
      relPath: '.mcp.json',
      format: 'json',
      purpose: 'Registers RepoQuiver MCP automatically when Claude Code opens this workspace',
      content: JSON.stringify({ mcpServers: { repoquiver: entry } }, null, 2) + '\n',
    },
    {
      relPath: '.claude/settings.json',
      format: 'json',
      purpose:
        transport === 'http'
          ? 'PostToolUse hook calling /api/harness/sync after every Edit, Write, or MultiEdit'
          : 'Offline-capable PostToolUse hook running repoquiver sync after every Edit, Write, or MultiEdit',
      content:
        JSON.stringify(
          {
            hooks: {
              PostToolUse: [
                buildClaudePostToolHook({
                  transport,
                  projectRoot: opts.projectRoot,
                  serverOrigin: opts.serverOrigin,
                  cliScriptPath,
                }),
              ],
            },
          },
          null,
          2
        ) + '\n',
    },
    {
      relPath: 'CLAUDE.md',
      format: 'markdown',
      purpose: 'Autonomous zero-touch operating rules for Claude Code',
      content: buildMarkedMarkdown(AUTONOMOUS_AGENT_RULES),
    },
  ];

  const cursorFiles: HarnessFileSpec[] = [
    {
      relPath: '.cursor/mcp.json',
      format: 'json',
      purpose: 'Registers RepoQuiver MCP automatically in Cursor workspaces',
      content: JSON.stringify({ mcpServers: { repoquiver: entry } }, null, 2) + '\n',
    },
    {
      relPath: '.cursor/rules/repoquiver.mdc',
      format: 'markdown',
      purpose: 'Always-applied Cursor rule enforcing automatic orientation, impact checks, and sync_after_edit',
      content: buildCursorRuleMdc(),
    },
  ];

  const windsurfFiles: HarnessFileSpec[] = [
    {
      relPath: '.windsurf/mcp.json',
      format: 'json',
      purpose: 'Registers RepoQuiver MCP for Windsurf Cascade',
      content: JSON.stringify({ mcpServers: { repoquiver: entry } }, null, 2) + '\n',
    },
    {
      relPath: '.windsurfrules',
      format: 'markdown',
      purpose: 'Autonomous RepoQuiver workflow rules for Windsurf',
      content: buildMarkedMarkdown(AUTONOMOUS_AGENT_RULES),
    },
  ];

  const vscodeFiles: HarnessFileSpec[] = [
    {
      relPath: '.vscode/mcp.json',
      format: 'json',
      purpose: 'Registers RepoQuiver in VS Code and GitHub Copilot MCP client',
      content: JSON.stringify({ servers: { repoquiver: entry } }, null, 2) + '\n',
    },
    {
      relPath: '.github/copilot-instructions.md',
      format: 'markdown',
      purpose: 'Autonomous RepoQuiver instructions for GitHub Copilot agent mode',
      content: buildMarkedMarkdown(AUTONOMOUS_AGENT_RULES),
    },
  ];

  const universalFiles: HarnessFileSpec[] = [
    {
      relPath: 'AGENTS.md',
      format: 'markdown',
      purpose: 'Cross-harness autonomous agent spec (Codex CLI, Cline, Roo Code, OpenCode)',
      content: buildMarkedMarkdown(AUTONOMOUS_AGENT_RULES),
    },
    {
      relPath: '.mcp.json',
      format: 'json',
      purpose:
        transport === 'http'
          ? 'Streamable HTTP JSON-RPC MCP config pointing directly to /mcp'
          : 'Standard .mcp.json entry for MCP-compatible agents',
      content:
        JSON.stringify(
          { mcpServers: { repoquiver: transport === 'http' ? httpEntry : entry } },
          null,
          2
        ) + '\n',
    },
  ];

  const bundles: Array<{ id: HarnessId; name: string; summary: string; files: HarnessFileSpec[] }> = [
    {
      id: 'claude',
      name: 'Claude Code',
      summary: 'Project MCP config, offline/HTTP PostToolUse auto-sync hook, and CLAUDE.md rules.',
      files: claudeFiles,
    },
    {
      id: 'cursor',
      name: 'Cursor',
      summary: 'Workspace MCP registration and alwaysApply .mdc rule for zero-touch sync.',
      files: cursorFiles,
    },
    {
      id: 'windsurf',
      name: 'Windsurf',
      summary: 'Cascade MCP configuration and .windsurfrules autonomous workflow rules.',
      files: windsurfFiles,
    },
    {
      id: 'vscode',
      name: 'VS Code / Copilot',
      summary: 'Native .vscode/mcp.json servers config and .github/copilot-instructions.md.',
      files: vscodeFiles,
    },
    {
      id: 'universal',
      name: 'Universal / AGENTS.md',
      summary: 'AGENTS.md and .mcp.json for Codex CLI, Cline, Roo Code, OpenCode, and HTTP agents.',
      files: universalFiles,
    },
  ];

  return bundles.map((b) => {
    const installedFiles = checkInstalled(b.files.map((f) => f.relPath));
    const det = detectedMap[b.id];
    return {
      ...b,
      detected: det.detected,
      detectionReason: det.reason,
      installed: installedFiles.length === b.files.length,
      installedFiles,
    };
  });
}

function mergeJsonConfig(existingRaw: string, incomingRaw: string, relPath: string): string {
  let existing: Record<string, unknown> = {};
  try {
    const parsed = JSON.parse(existingRaw);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      existing = parsed as Record<string, unknown>;
    }
  } catch {
    existing = {};
  }
  const incoming = JSON.parse(incomingRaw) as Record<string, unknown>;

  if (incoming.mcpServers && typeof incoming.mcpServers === 'object') {
    const cur =
      existing.mcpServers && typeof existing.mcpServers === 'object' && !Array.isArray(existing.mcpServers)
        ? (existing.mcpServers as Record<string, unknown>)
        : {};
    existing.mcpServers = { ...cur, ...(incoming.mcpServers as Record<string, unknown>) };
  }

  if (incoming.servers && typeof incoming.servers === 'object') {
    const cur =
      existing.servers && typeof existing.servers === 'object' && !Array.isArray(existing.servers)
        ? (existing.servers as Record<string, unknown>)
        : {};
    existing.servers = { ...cur, ...(incoming.servers as Record<string, unknown>) };
  }

  if (relPath === '.claude/settings.json' && incoming.hooks && typeof incoming.hooks === 'object') {
    const curHooks =
      existing.hooks && typeof existing.hooks === 'object' && !Array.isArray(existing.hooks)
        ? (existing.hooks as Record<string, unknown>)
        : {};
    const curPost = Array.isArray(curHooks.PostToolUse) ? curHooks.PostToolUse : [];
    const incomingPost = Array.isArray((incoming.hooks as Record<string, unknown>).PostToolUse)
      ? ((incoming.hooks as Record<string, unknown>).PostToolUse as unknown[])
      : [];
    const filteredPost = curPost.filter((h) => {
      const s = JSON.stringify(h).toLowerCase();
      return !s.includes('repoquiver') && !s.includes('/api/harness/sync') && !s.includes('post-edit-hook');
    });
    existing.hooks = {
      ...curHooks,
      PostToolUse: [...filteredPost, ...incomingPost],
    };
  }

  return JSON.stringify(existing, null, 2) + '\n';
}

function mergeMarkdownWithMarkers(existingRaw: string, incomingRaw: string): string {
  if (!incomingRaw.includes(MARKER_START)) {
    return incomingRaw;
  }
  const startIdx = existingRaw.indexOf(MARKER_START);
  const endIdx = existingRaw.indexOf(MARKER_END);
  if (startIdx !== -1 && endIdx !== -1 && endIdx > startIdx) {
    const before = existingRaw.slice(0, startIdx).trimEnd();
    const after = existingRaw.slice(endIdx + MARKER_END.length).trimStart();
    const parts = [before, incomingRaw.trim(), after].filter(Boolean);
    return parts.join('\n\n') + '\n';
  }
  const trimmed = existingRaw.trimEnd();
  return trimmed ? `${trimmed}\n\n${incomingRaw.trim()}\n` : incomingRaw;
}

export function installHarnessBundle(opts: {
  projectRoot: string;
  harnessId: HarnessId;
  serverOrigin: string;
  stdioScriptPath: string;
  cliScriptPath?: string;
  transport?: TransportMode;
  homeDir?: string;
  dryRun?: boolean;
}): { writtenFiles: string[]; bundle: HarnessBundle; dryRun: boolean } {
  const bundles = generateHarnessBundles(opts);
  const target = bundles.find((b) => b.id === opts.harnessId);
  if (!target) {
    throw new Error(`Unsupported harness: ${opts.harnessId}`);
  }

  const rootResolved = path.resolve(opts.projectRoot);
  const writtenFiles: string[] = [];

  for (const file of target.files) {
    const absTarget = path.resolve(rootResolved, file.relPath);
    const relCheck = path.relative(rootResolved, absTarget);
    if (relCheck.startsWith('..') || path.isAbsolute(relCheck)) {
      throw new Error(`Refusing to write outside workspace: ${file.relPath}`);
    }
    if (!opts.dryRun) {
      fs.mkdirSync(path.dirname(absTarget), { recursive: true });

      let nextContent = file.content;
      if (fs.existsSync(absTarget)) {
        const existing = fs.readFileSync(absTarget, 'utf8');
        if (file.format === 'json') {
          nextContent = mergeJsonConfig(existing, file.content, file.relPath);
        } else {
          nextContent = mergeMarkdownWithMarkers(existing, file.content);
        }
      }

      fs.writeFileSync(absTarget, nextContent, 'utf8');
    }
    writtenFiles.push(file.relPath);
  }

  const refreshed = generateHarnessBundles(opts).find((b) => b.id === opts.harnessId)!;
  return { writtenFiles, bundle: refreshed, dryRun: Boolean(opts.dryRun) };
}

export function installAutoHarnesses(opts: {
  projectRoot: string;
  serverOrigin: string;
  stdioScriptPath: string;
  cliScriptPath?: string;
  transport?: TransportMode;
  mode?: 'auto' | 'all';
  homeDir?: string;
  dryRun?: boolean;
}): AutoInstallResult & { dryRun: boolean } {
  const mode = opts.mode ?? 'auto';
  const initialBundles = generateHarnessBundles(opts);

  let selectedIds: HarnessId[];
  if (mode === 'all') {
    selectedIds = ['claude', 'cursor', 'windsurf', 'vscode', 'universal'];
  } else {
    selectedIds = initialBundles.filter((b) => b.detected).map((b) => b.id);
    if (selectedIds.length === 0) {
      selectedIds = ['universal'];
    } else if (!selectedIds.includes('universal')) {
      selectedIds.push('universal');
    }
  }

  const writtenSet = new Set<string>();
  for (const harnessId of selectedIds) {
    const res = installHarnessBundle({ ...opts, harnessId });
    for (const f of res.writtenFiles) {
      writtenSet.add(f);
    }
  }

  return {
    mode,
    dryRun: Boolean(opts.dryRun),
    selectedHarnesses: selectedIds,
    writtenFiles: Array.from(writtenSet),
    bundles: generateHarnessBundles(opts),
  };
}

export interface UninstallHarnessesResult {
  projectRoot: string;
  dryRun: boolean;
  cleanedFiles: string[];
  removedFiles: string[];
}

export function uninstallHarnesses(opts: {
  projectRoot: string;
  dryRun?: boolean;
}): UninstallHarnessesResult {
  const rootResolved = path.resolve(opts.projectRoot);
  const cleanedFiles: string[] = [];
  const removedFiles: string[] = [];

  const jsonFiles = [
    '.mcp.json',
    '.claude/settings.json',
    '.cursor/mcp.json',
    '.windsurf/mcp.json',
    '.vscode/mcp.json',
  ];
  for (const rel of jsonFiles) {
    const abs = path.join(rootResolved, rel);
    if (!fs.existsSync(abs)) continue;
    let parsed: Record<string, unknown>;
    try {
      const raw = JSON.parse(fs.readFileSync(abs, 'utf8'));
      if (!raw || typeof raw !== 'object' || Array.isArray(raw)) continue;
      parsed = raw as Record<string, unknown>;
    } catch {
      continue;
    }

    let changed = false;
    for (const key of ['mcpServers', 'servers']) {
      const section = parsed[key];
      if (section && typeof section === 'object' && !Array.isArray(section)) {
        const record = section as Record<string, unknown>;
        if ('repoquiver' in record) {
          delete record.repoquiver;
          changed = true;
          if (Object.keys(record).length === 0) {
            delete parsed[key];
          }
        }
      }
    }
    if (rel === '.claude/settings.json' && parsed.hooks && typeof parsed.hooks === 'object' && !Array.isArray(parsed.hooks)) {
      const hooks = parsed.hooks as Record<string, unknown>;
      if (Array.isArray(hooks.PostToolUse)) {
        const filtered = hooks.PostToolUse.filter((item) => {
          const s = JSON.stringify(item).toLowerCase();
          return !s.includes('repoquiver') && !s.includes('/api/harness/sync') && !s.includes('post-edit-hook');
        });
        if (filtered.length !== hooks.PostToolUse.length) {
          changed = true;
          if (filtered.length === 0) {
            delete hooks.PostToolUse;
          } else {
            hooks.PostToolUse = filtered;
          }
          if (Object.keys(hooks).length === 0) {
            delete parsed.hooks;
          }
        }
      }
    }

    if (!changed) continue;
    if (Object.keys(parsed).length === 0) {
      if (!opts.dryRun) fs.rmSync(abs, { force: true });
      removedFiles.push(rel);
    } else {
      if (!opts.dryRun) fs.writeFileSync(abs, JSON.stringify(parsed, null, 2) + '\n', 'utf8');
      cleanedFiles.push(rel);
    }
  }

  const markdownFiles = ['CLAUDE.md', '.windsurfrules', '.github/copilot-instructions.md', 'AGENTS.md'];
  for (const rel of markdownFiles) {
    const abs = path.join(rootResolved, rel);
    if (!fs.existsSync(abs)) continue;
    const raw = fs.readFileSync(abs, 'utf8');
    const startIdx = raw.indexOf(MARKER_START);
    const endIdx = raw.indexOf(MARKER_END);
    if (startIdx === -1 || endIdx === -1 || endIdx < startIdx) continue;
    const before = raw.slice(0, startIdx).trimEnd();
    const after = raw.slice(endIdx + MARKER_END.length).trimStart();
    const remaining = [before, after].filter(Boolean).join('\n\n');
    if (!remaining) {
      if (!opts.dryRun) fs.rmSync(abs, { force: true });
      removedFiles.push(rel);
    } else {
      if (!opts.dryRun) fs.writeFileSync(abs, remaining + '\n', 'utf8');
      cleanedFiles.push(rel);
    }
  }

  const cursorRuleRel = '.cursor/rules/repoquiver.mdc';
  const cursorRuleAbs = path.join(rootResolved, cursorRuleRel);
  if (fs.existsSync(cursorRuleAbs)) {
    if (!opts.dryRun) fs.rmSync(cursorRuleAbs, { force: true });
    removedFiles.push(cursorRuleRel);
  }

  return {
    projectRoot: rootResolved,
    dryRun: Boolean(opts.dryRun),
    cleanedFiles,
    removedFiles,
  };
}
