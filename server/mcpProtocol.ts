import type { RepoQuiverRuntime } from './mcpBridge.ts';

export const AUTONOMOUS_MCP_INSTRUCTIONS = `RepoQuiver is a self-managing, auto-watching codebase intelligence MCP server. Operate it completely autonomously — never ask the user to manually index, refresh, or manage RepoQuiver.

Autonomous Lifecycle Protocol (always follow automatically):
1. SESSION START / ORIENTATION:
   - Read resource repoquiver://brief or call get_harness_brief() on your first turn in a repository to load the PageRank architecture map, recent AI session memory, active git state, and health summary in one call.
   - For any specific engineering task, call get_task_context(task, file_path) before reading raw files manually.
2. NAVIGATION & SAFE EDITING:
   - Use find_symbol(query, include_body=true) and find_references(symbol) instead of blind grep across the repo.
   - Before modifying shared or core files, automatically call analyze_impact(file_path, symbol) to inspect transitive dependents, callers, and affected test files.
3. MANDATORY POST-EDIT AUTO-UPDATE:
   - Live filesystem watching automatically keeps the index current as files change on disk.
   - Immediately after finishing any code edit, refactor, or feature, ALWAYS call sync_after_edit(files, summary) automatically (without asking the user). This re-indexes touched files, rebuilds the import graph, checks for newly introduced security/quality regressions or circular import cycles, lists affected tests to run, and updates persistent project memory for future AI sessions.
   - If sync_after_edit reports security errors, circular imports, or broken callers, fix them before replying to the user.`;

export interface McpJsonRpcRequest {
  jsonrpc?: string;
  id?: string | number | null;
  method: string;
  params?: Record<string, unknown>;
}

export interface McpJsonRpcResponse {
  jsonrpc: '2.0';
  id: string | number | null;
  result?: unknown;
  error?: { code: number; message: string; data?: unknown };
}

const MCP_RESOURCES = [
  {
    uri: 'repoquiver://brief',
    name: 'Autonomous Project Brief',
    description:
      'Live zero-input project brief with PageRank skeleton, recent AI memory, git branch state, and health summary.',
    mimeType: 'text/markdown',
  },
  {
    uri: 'repoquiver://repo-map',
    name: 'PageRank Repository Map',
    description: 'Token-budgeted architectural skeleton ranked by local import graph centrality.',
    mimeType: 'text/plain',
  },
  {
    uri: 'repoquiver://audit',
    name: 'Repository Security & Architecture Audit',
    description: 'Live JSON report of security/quality findings, complexity hotspots, circular import cycles, and unreferenced modules.',
    mimeType: 'application/json',
  },
  {
    uri: 'repoquiver://sync-history',
    name: 'Auto-Sync & Post-Edit Journal',
    description: 'Recent automatic file-watcher updates and post-edit sync verification events.',
    mimeType: 'application/json',
  },
  {
    uri: 'repoquiver://git-status',
    name: 'Git Repository Status',
    description: 'Active branch, remotes, and uncommitted working tree files.',
    mimeType: 'text/plain',
  },
];

const MCP_PROMPTS = [
  {
    name: 'autonomous-start',
    description: 'Automatically orient in the repository using live RepoQuiver context and recent AI session memory.',
    arguments: [
      {
        name: 'task',
        description: 'Task or goal you are about to work on',
        required: true,
      },
    ],
  },
  {
    name: 'safe-change-workflow',
    description: 'Analyze blast radius before modifying a module, apply changes, and run sync_after_edit automatically.',
    arguments: [
      {
        name: 'file_path',
        description: 'Primary file being modified',
        required: true,
      },
      {
        name: 'symbol',
        description: 'Optional symbol being modified',
        required: false,
      },
    ],
  },
  {
    name: 'post-edit-sync',
    description: 'Verify edits, update the symbol graph and persistent project memory via sync_after_edit.',
    arguments: [
      {
        name: 'summary',
        description: 'Short summary of completed edits',
        required: true,
      },
    ],
  },
];

export async function handleMcpJsonRpc(
  runtime: RepoQuiverRuntime,
  req: McpJsonRpcRequest
): Promise<McpJsonRpcResponse | null> {
  const id = req.id ?? null;
  const method = req.method;
  const params = req.params ?? {};

  // JSON-RPC notifications (no id) do not return a response payload
  if (method.startsWith('notifications/')) {
    return null;
  }

  try {
    await runtime.ensureReady();

    switch (method) {
      case 'initialize': {
        const requestedVersion =
          typeof params.protocolVersion === 'string' && params.protocolVersion.trim()
            ? params.protocolVersion.trim()
            : '2024-11-05';
        return {
          jsonrpc: '2.0',
          id,
          result: {
            protocolVersion: requestedVersion,
            capabilities: {
              tools: { listChanged: true },
              resources: { subscribe: false, listChanged: true },
              prompts: { listChanged: true },
            },
            serverInfo: {
              name: 'RepoQuiver',
              version: '1.3.0',
            },
            instructions: AUTONOMOUS_MCP_INSTRUCTIONS,
          },
        };
      }

      case 'ping':
        return { jsonrpc: '2.0', id, result: {} };

      case 'tools/list': {
        const tools = await runtime.listTools();
        return {
          jsonrpc: '2.0',
          id,
          result: { tools },
        };
      }

      case 'tools/call': {
        const name = typeof params.name === 'string' ? params.name.trim() : '';
        if (!name) {
          return {
            jsonrpc: '2.0',
            id,
            error: { code: -32602, message: 'Missing required parameter "name"' },
          };
        }
        const rawArgs = params.arguments;
        const args =
          rawArgs && typeof rawArgs === 'object' && !Array.isArray(rawArgs)
            ? (rawArgs as Record<string, unknown>)
            : {};
        const toolRes = await runtime.callTool(name, args);
        return {
          jsonrpc: '2.0',
          id,
          result: {
            content: [{ type: 'text', text: toolRes.text }],
            isError: toolRes.isError,
          },
        };
      }

      case 'resources/list':
        return {
          jsonrpc: '2.0',
          id,
          result: { resources: MCP_RESOURCES },
        };

      case 'resources/read': {
        const uri = typeof params.uri === 'string' ? params.uri.trim() : '';
        if (!uri) {
          return {
            jsonrpc: '2.0',
            id,
            error: { code: -32602, message: 'Missing required parameter "uri"' },
          };
        }
        if (uri === 'repoquiver://brief') {
          const text = await runtime.getHarnessBrief(2800);
          return {
            jsonrpc: '2.0',
            id,
            result: { contents: [{ uri, mimeType: 'text/markdown', text }] },
          };
        }
        if (uri === 'repoquiver://repo-map') {
          const res = await runtime.callTool('get_repo_map', { max_tokens: 3500, max_files: 40 });
          return {
            jsonrpc: '2.0',
            id,
            result: { contents: [{ uri, mimeType: 'text/plain', text: res.text }] },
          };
        }
        if (uri === 'repoquiver://audit') {
          const audit = runtime.runRepositoryAudit();
          return {
            jsonrpc: '2.0',
            id,
            result: {
              contents: [{ uri, mimeType: 'application/json', text: JSON.stringify(audit, null, 2) }],
            },
          };
        }
        if (uri === 'repoquiver://sync-history') {
          const events = runtime.getSyncEvents(25);
          return {
            jsonrpc: '2.0',
            id,
            result: {
              contents: [{ uri, mimeType: 'application/json', text: JSON.stringify(events, null, 2) }],
            },
          };
        }
        if (uri === 'repoquiver://git-status') {
          const res = await runtime.callTool('get_git_info', {});
          return {
            jsonrpc: '2.0',
            id,
            result: { contents: [{ uri, mimeType: 'text/plain', text: res.text }] },
          };
        }
        return {
          jsonrpc: '2.0',
          id,
          error: { code: -32602, message: `Unknown resource URI: ${uri}` },
        };
      }

      case 'prompts/list':
        return {
          jsonrpc: '2.0',
          id,
          result: { prompts: MCP_PROMPTS },
        };

      case 'prompts/get': {
        const name = typeof params.name === 'string' ? params.name.trim() : '';
        const promptArgs =
          params.arguments && typeof params.arguments === 'object'
            ? (params.arguments as Record<string, unknown>)
            : {};

        if (name === 'autonomous-start') {
          const task = typeof promptArgs.task === 'string' ? promptArgs.task : 'inspect repository';
          const brief = await runtime.getHarnessBrief(2200);
          return {
            jsonrpc: '2.0',
            id,
            result: {
              description: 'Autonomous task bootstrap with live repository brief',
              messages: [
                {
                  role: 'user',
                  content: {
                    type: 'text',
                    text: `Task: ${task}\n\nUse RepoQuiver automatically (get_task_context, find_symbol, analyze_impact) and always finish with sync_after_edit(files, summary).\n\n${brief}`,
                  },
                },
              ],
            },
          };
        }

        if (name === 'safe-change-workflow') {
          const filePath = typeof promptArgs.file_path === 'string' ? promptArgs.file_path : '';
          const symbol = typeof promptArgs.symbol === 'string' ? promptArgs.symbol : '';
          return {
            jsonrpc: '2.0',
            id,
            result: {
              description: 'Pre-edit impact check + post-edit sync workflow',
              messages: [
                {
                  role: 'user',
                  content: {
                    type: 'text',
                    text: `Before editing ${filePath || 'target file'}${symbol ? ` (${symbol})` : ''}, call analyze_impact to check callers, dependents, and affected tests. After completing edits, immediately call sync_after_edit(files, summary) to update the index, verify zero security/cycle regressions, and persist project memory.`,
                  },
                },
              ],
            },
          };
        }

        if (name === 'post-edit-sync') {
          const summary = typeof promptArgs.summary === 'string' ? promptArgs.summary : 'Completed edits';
          return {
            jsonrpc: '2.0',
            id,
            result: {
              description: 'Post-edit automatic re-index, regression check, and memory update',
              messages: [
                {
                  role: 'user',
                  content: {
                    type: 'text',
                    text: `Immediately call sync_after_edit with summary "${summary}" to refresh the symbol graph, verify no security regressions or circular imports were introduced, identify affected tests, and save project memory.`,
                  },
                },
              ],
            },
          };
        }

        return {
          jsonrpc: '2.0',
          id,
          error: { code: -32602, message: `Unknown prompt: ${name}` },
        };
      }

      default:
        return {
          jsonrpc: '2.0',
          id,
          error: { code: -32601, message: `Method not found: ${method}` },
        };
    }
  } catch (err) {
    return {
      jsonrpc: '2.0',
      id,
      error: {
        code: -32603,
        message: err instanceof Error ? err.message : 'Internal MCP error',
      },
    };
  }
}
