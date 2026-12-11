import type { RepoQuiverRuntime } from './mcpBridge.ts';

export const SUPPORTED_MCP_VERSIONS = ['2025-03-26', '2024-11-05'] as const;
export const DEFAULT_MCP_VERSION = '2025-03-26';

export const AUTONOMOUS_MCP_INSTRUCTIONS = `RepoQuiver is a local-first codebase intelligence MCP server (Go authoritative core with optional local TypeScript fallback). Where supported by the host, operate RepoQuiver automatically without asking the user to manually index or refresh.

Recommended Agent Workflow:
1. SESSION START / ORIENTATION:
   - Read resource repoquiver://brief or call get_harness_brief() on your first turn in a repository to load the PageRank architecture map, recent session memory, active git state, and storage health in one call.
   - For any specific engineering task, call get_task_context(task, file_path) before reading raw files manually.
2. NAVIGATION & SAFE EDITING:
   - Use find_symbol(query, include_body=true) and find_references(symbol) for exact definitions and call sites.
   - Before modifying shared or core files, call analyze_impact(file_path, symbol) to inspect transitive dependents, callers, and affected test files.
3. POST-EDIT SYNCHRONIZATION:
   - Live filesystem watching updates the index automatically as files change on disk.
   - After finishing code edits, call sync_after_edit(files, summary) to incrementally re-index touched files, check local import cycles, run heuristic static checks, list affected tests, and persist project memory for future sessions.

Notes: Token counts are fast approximations (~4 characters per token). Static findings are heuristic checks and do not replace dedicated SAST or test execution. Sensitive credential files (.env, private keys) are excluded.`;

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

const MCP_RESOURCE_TEMPLATES = [
  {
    uriTemplate: 'repoquiver://file/{path}',
    name: 'Project Source File',
    description:
      'Read any non-sensitive source file inside the active repository by project-relative path (sensitive secret files and paths outside the repository are denied).',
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
        description: 'Optional task or goal you are about to work on',
        required: false,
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
        name: 'files',
        description: 'Optional comma-separated modified file paths',
        required: false,
      },
      {
        name: 'summary',
        description: 'Short summary of completed edits',
        required: false,
      },
    ],
  },
];

function negotiateProtocolVersion(requested: unknown): string {
  if (typeof requested === 'string') {
    const trimmed = requested.trim();
    if ((SUPPORTED_MCP_VERSIONS as readonly string[]).includes(trimmed)) {
      return trimmed;
    }
  }
  return DEFAULT_MCP_VERSION;
}

export async function handleMcpJsonRpc(
  runtime: RepoQuiverRuntime,
  req: McpJsonRpcRequest
): Promise<McpJsonRpcResponse | null> {
  if (!req || typeof req !== 'object') {
    return {
      jsonrpc: '2.0',
      id: null,
      error: { code: -32600, message: 'Invalid Request: expected JSON object' },
    };
  }

  const hasId = Object.prototype.hasOwnProperty.call(req, 'id') && req.id !== undefined;
  const id = hasId ? (req.id as string | number | null) : null;
  const method = typeof req.method === 'string' ? req.method.trim() : '';

  if (req.jsonrpc !== undefined && req.jsonrpc !== '2.0') {
    return {
      jsonrpc: '2.0',
      id,
      error: { code: -32600, message: 'Invalid Request: jsonrpc must be "2.0"' },
    };
  }

  if (!method) {
    return {
      jsonrpc: '2.0',
      id,
      error: { code: -32600, message: 'Invalid Request: missing method' },
    };
  }

  // Per JSON-RPC 2.0 & MCP spec, notifications (no id, or notifications/*) MUST NOT return a response.
  if (!hasId || method.startsWith('notifications/')) {
    return null;
  }

  const params =
    req.params && typeof req.params === 'object' && !Array.isArray(req.params)
      ? req.params
      : {};

  try {
    await runtime.ensureReady();

    switch (method) {
      case 'initialize': {
        const protocolVersion = negotiateProtocolVersion(params.protocolVersion);
        return {
          jsonrpc: '2.0',
          id,
          result: {
            protocolVersion,
            capabilities: {
              tools: { listChanged: true },
              resources: { subscribe: false, listChanged: true },
              prompts: { listChanged: true },
              logging: {},
            },
            serverInfo: {
              name: 'RepoQuiver',
              version: '1.4.0',
            },
            instructions: AUTONOMOUS_MCP_INSTRUCTIONS,
          },
        };
      }

      case 'ping':
        return { jsonrpc: '2.0', id, result: {} };

      case 'logging/setLevel':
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

      case 'resources/templates/list':
        return {
          jsonrpc: '2.0',
          id,
          result: { resourceTemplates: MCP_RESOURCE_TEMPLATES },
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
        const goResource = await runtime.readGoResource(uri);
        if (goResource && Array.isArray(goResource.contents) && goResource.contents.length > 0) {
          return {
            jsonrpc: '2.0',
            id,
            result: goResource,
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
        if (uri.startsWith('repoquiver://file/')) {
          const relPath = decodeURIComponent(uri.slice('repoquiver://file/'.length));
          if (!relPath) {
            return {
              jsonrpc: '2.0',
              id,
              error: { code: -32602, message: 'File path is required in repoquiver://file/{path}' },
            };
          }
          const fileData = runtime.readSourceFile(relPath);
          return {
            jsonrpc: '2.0',
            id,
            result: {
              contents: [{ uri, mimeType: 'text/plain', text: fileData.content }],
            },
          };
        }
        return {
          jsonrpc: '2.0',
          id,
          error: { code: -32002, message: `Resource not found: ${uri}` },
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

        const goPromptArgs: Record<string, string> = {};
        for (const [k, v] of Object.entries(promptArgs)) {
          if (typeof v === 'string') goPromptArgs[k] = v;
        }
        const goPrompt = await runtime.getGoPrompt(name, goPromptArgs);
        if (goPrompt && Array.isArray(goPrompt.messages) && goPrompt.messages.length > 0) {
          return {
            jsonrpc: '2.0',
            id,
            result: goPrompt,
          };
        }

        if (name === 'autonomous-start') {
          const task = typeof promptArgs.task === 'string' && promptArgs.task.trim()
            ? promptArgs.task.trim()
            : 'inspect repository';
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
                    text: `Task: ${task}\n\nUse RepoQuiver automatically (get_task_context, find_symbol, analyze_impact) and finish with sync_after_edit(files, summary).\n\n${brief}`,
                  },
                },
              ],
            },
          };
        }

        if (name === 'safe-change-workflow') {
          const filePath = typeof promptArgs.file_path === 'string' ? promptArgs.file_path.trim() : '';
          if (!filePath) {
            return {
              jsonrpc: '2.0',
              id,
              error: { code: -32602, message: 'Missing required prompt argument "file_path"' },
            };
          }
          const symbol = typeof promptArgs.symbol === 'string' ? promptArgs.symbol.trim() : '';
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
                    text: `Before editing ${filePath}${symbol ? ` (${symbol})` : ''}, call analyze_impact to check callers, dependents, and affected tests. After completing edits, call sync_after_edit(files, summary) to update the index, run heuristic security/cycle checks, and persist project memory.`,
                  },
                },
              ],
            },
          };
        }

        if (name === 'post-edit-sync') {
          const files = typeof promptArgs.files === 'string' ? promptArgs.files.trim() : '';
          const summary = typeof promptArgs.summary === 'string' && promptArgs.summary.trim()
            ? promptArgs.summary.trim()
            : 'Completed edits';
          return {
            jsonrpc: '2.0',
            id,
            result: {
              description: 'Post-edit automatic re-index, heuristic check, and memory update',
              messages: [
                {
                  role: 'user',
                  content: {
                    type: 'text',
                    text: `Call sync_after_edit with ${files ? `files="${files}" and ` : ''}summary="${summary}" to refresh the symbol graph, run heuristic security and local import-cycle checks, identify affected tests, and save project memory.`,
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
