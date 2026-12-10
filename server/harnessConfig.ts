import fs from 'node:fs';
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
  installed: boolean;
  installedFiles: string[];
  files: HarnessFileSpec[];
}

const MARKER_START = '<!-- REPOQUIVER:AUTO:START -->';
const MARKER_END = '<!-- REPOQUIVER:AUTO:END -->';

export const AUTONOMOUS_AGENT_RULES = `## RepoQuiver Autonomous Codebase Intelligence

RepoQuiver is connected via MCP and auto-watches this repository. Operate it completely autonomously without asking the user to run, index, or update it:

1. **Orient automatically**: On your first turn or when starting a new task, call \`get_harness_brief()\` (or read \`repoquiver://brief\`) and \`get_task_context(task, file_path)\` instead of scanning files manually.
2. **Navigate by symbols**: Use \`find_symbol(query, include_body=true)\` and \`find_references(symbol)\` for exact definitions and call sites.
3. **Check blast radius before edits**: Before modifying shared or core files, call \`analyze_impact(file_path, symbol)\` to inspect dependents, callers, and affected tests.
4. **Always sync & verify after edits**: Immediately after editing, creating, or deleting code files, ALWAYS call \`sync_after_edit(files, summary)\` automatically. It incrementally updates the symbol/import graph, checks for security regressions or circular imports, reports affected tests to run, and updates persistent project memory for future sessions. Fix any reported regressions before replying.`;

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
      args: ['--project', projectRoot, '--watch'],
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

function buildClaudePostToolHook(serverOrigin: string): Record<string, unknown> {
  const syncUrl = `${serverOrigin.replace(/\/+$/, '')}/api/harness/sync`;
  return {
    matcher: 'Edit|Write|MultiEdit',
    hooks: [
      {
        type: 'command',
        command: `curl -fsS -X POST "${syncUrl}" -H "Content-Type: application/json" -d '{"trigger":"post-edit-hook","summary":"RepoQuiver PostToolUse auto-sync"}' >/dev/null 2>&1 || true`,
      },
    ],
  };
}

export function generateHarnessBundles(opts: {
  projectRoot: string;
  serverOrigin: string;
  stdioScriptPath: string;
  transport?: TransportMode;
}): HarnessBundle[] {
  const transport = opts.transport ?? 'stdio-node';
  const entry = buildServerEntry(transport, opts.projectRoot, opts.serverOrigin, opts.stdioScriptPath);
  const httpEntry = buildServerEntry('http', opts.projectRoot, opts.serverOrigin, opts.stdioScriptPath);

  const checkInstalled = (paths: string[]): string[] =>
    paths.filter((rel) => {
      const full = path.join(opts.projectRoot, rel);
      if (!fs.existsSync(full)) return false;
      try {
        const lower = fs.readFileSync(full, 'utf8').toLowerCase();
        return lower.includes('repoquiver') || lower.includes('/api/harness/sync');
      } catch {
        return false;
      }
    });

  const claudeFiles: HarnessFileSpec[] = [
    {
      relPath: '.mcp.json',
      format: 'json',
      purpose: 'Auto-registers RepoQuiver MCP server when Claude Code opens this repository',
      content: JSON.stringify({ mcpServers: { repoquiver: entry } }, null, 2) + '\n',
    },
    {
      relPath: '.claude/settings.json',
      format: 'json',
      purpose: 'PostToolUse lifecycle hook that auto-syncs RepoQuiver after every Edit/Write/MultiEdit',
      content:
        JSON.stringify(
          {
            hooks: {
              PostToolUse: [buildClaudePostToolHook(opts.serverOrigin)],
            },
          },
          null,
          2
        ) + '\n',
    },
    {
      relPath: 'CLAUDE.md',
      format: 'markdown',
      purpose: 'Zero-touch autonomous operating instructions for Claude Code',
      content: buildMarkedMarkdown(AUTONOMOUS_AGENT_RULES),
    },
  ];

  const cursorFiles: HarnessFileSpec[] = [
    {
      relPath: '.cursor/mcp.json',
      format: 'json',
      purpose: 'Auto-registers RepoQuiver MCP server in Cursor workspaces',
      content: JSON.stringify({ mcpServers: { repoquiver: entry } }, null, 2) + '\n',
    },
    {
      relPath: '.cursor/rules/repoquiver.mdc',
      format: 'markdown',
      purpose: 'Always-applied Cursor rule enforcing automatic orientation, impact check, and sync_after_edit',
      content: buildCursorRuleMdc(),
    },
  ];

  const windsurfFiles: HarnessFileSpec[] = [
    {
      relPath: '.windsurf/mcp.json',
      format: 'json',
      purpose: 'Registers RepoQuiver MCP server for Windsurf Cascade',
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
      purpose: 'Auto-registers RepoQuiver in VS Code / GitHub Copilot MCP client',
      content: JSON.stringify({ servers: { repoquiver: entry } }, null, 2) + '\n',
    },
    {
      relPath: '.github/copilot-instructions.md',
      format: 'markdown',
      purpose: 'Autonomous RepoQuiver workflow instructions for GitHub Copilot agent mode',
      content: buildMarkedMarkdown(AUTONOMOUS_AGENT_RULES),
    },
  ];

  const universalFiles: HarnessFileSpec[] = [
    {
      relPath: 'AGENTS.md',
      format: 'markdown',
      purpose: 'Cross-harness autonomous agent spec (Codex CLI, Antigravity, Cline, Roo Code, OpenCode)',
      content: buildMarkedMarkdown(AUTONOMOUS_AGENT_RULES),
    },
    {
      relPath: '.mcp.json',
      format: 'json',
      purpose: 'Streamable HTTP JSON-RPC MCP config pointing directly to this live /mcp endpoint',
      content: JSON.stringify({ mcpServers: { repoquiver: httpEntry } }, null, 2) + '\n',
    },
  ];

  const bundles: Array<{ id: HarnessId; name: string; summary: string; files: HarnessFileSpec[] }> = [
    {
      id: 'claude',
      name: 'Claude Code',
      summary: 'Project MCP config + PostToolUse auto-sync hook + CLAUDE.md autonomous rules.',
      files: claudeFiles,
    },
    {
      id: 'cursor',
      name: 'Cursor',
      summary: 'Workspace MCP server registration + alwaysApply .mdc rule for zero-touch sync.',
      files: cursorFiles,
    },
    {
      id: 'windsurf',
      name: 'Windsurf',
      summary: 'Cascade MCP configuration + .windsurfrules autonomous workflow instructions.',
      files: windsurfFiles,
    },
    {
      id: 'vscode',
      name: 'VS Code / Copilot',
      summary: 'Native .vscode/mcp.json servers config + .github/copilot-instructions.md.',
      files: vscodeFiles,
    },
    {
      id: 'universal',
      name: 'Universal / HTTP MCP',
      summary: 'AGENTS.md + direct HTTP JSON-RPC /mcp endpoint for Codex, Cline, and custom harnesses.',
      files: universalFiles,
    },
  ];

  return bundles.map((b) => {
    const installedFiles = checkInstalled(b.files.map((f) => f.relPath));
    return {
      ...b,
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
    const filteredPost = curPost.filter((h) => !JSON.stringify(h).toLowerCase().includes('repoquiver') && !JSON.stringify(h).includes('/api/harness/sync'));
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
  transport?: TransportMode;
}): { writtenFiles: string[]; bundle: HarnessBundle } {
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
    writtenFiles.push(file.relPath);
  }

  const refreshed = generateHarnessBundles(opts).find((b) => b.id === opts.harnessId)!;
  return { writtenFiles, bundle: refreshed };
}
