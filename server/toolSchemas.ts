export interface ToolSchemaProperty {
  type: 'string' | 'number' | 'boolean';
  description: string;
  enum?: string[];
}

export interface ToolSchemaDefinition {
  name: string;
  description: string;
  inputSchema: {
    type: 'object';
    properties: Record<string, ToolSchemaProperty>;
    required?: string[];
  };
}

function prop(type: 'string' | 'number' | 'boolean', description: string, enumValues?: string[]): ToolSchemaProperty {
  const out: ToolSchemaProperty = { type, description };
  if (enumValues) out.enum = enumValues;
  return out;
}

export const MCP_TOOL_SCHEMAS: ToolSchemaDefinition[] = [
  {
    name: 'get_repo_map',
    description:
      'Architectural skeleton of the repository ranked by PageRank centrality over the local import graph, showing top files and public symbol signatures within a token budget.',
    inputSchema: {
      type: 'object',
      properties: {
        scope: prop('string', 'Optional directory to restrict the map to'),
        max_tokens: prop('number', 'Token budget for the map (default 3000, max 30000)'),
        max_files: prop('number', 'Maximum files to include (default 40, max 150)'),
        focus_files: prop('string', 'Optional comma-separated file paths to bias centrality toward'),
      },
    },
  },
  {
    name: 'find_symbol',
    description:
      'Find symbol definitions (functions, methods, structs, classes, interfaces, types, enums, traits) across the codebase with signatures, line ranges, doc comments, and optional source body.',
    inputSchema: {
      type: 'object',
      required: ['query'],
      properties: {
        query: prop('string', 'Symbol name, partial name, or qualified name such as Store.Save'),
        kind: prop('string', 'Optional filter: function, method, type, struct, class, interface, enum, trait, constant'),
        scope: prop('string', 'Optional directory or file to search within'),
        language: prop('string', 'Optional language filter (e.g. go, ts, py, rs, java, cpp)'),
        exported_only: prop('boolean', 'Only return exported/public symbols (default false)'),
        include_body: prop('boolean', 'Include full source body of matched symbols (default false)'),
        limit: prop('number', 'Maximum symbols to return (default 20, max 100)'),
      },
    },
  },
  {
    name: 'find_references',
    description:
      'Find all word-boundary references and call sites of a symbol across the indexed codebase, skipping comments and strings, and tagging each hit with its enclosing caller symbol.',
    inputSchema: {
      type: 'object',
      required: ['symbol'],
      properties: {
        symbol: prop('string', 'Symbol name or qualified name (e.g. Save or Store.Save)'),
        file_path: prop('string', 'Optional defining file path to prioritize its importers'),
        scope: prop('string', 'Optional directory to restrict the search to'),
        include_tests: prop('boolean', 'Include references inside test files (default true)'),
        limit: prop('number', 'Maximum non-test references to return (default 60, max 300)'),
      },
    },
  },
  {
    name: 'analyze_impact',
    description:
      'Blast-radius analysis before modifying a file or symbol: direct and transitive dependents, symbol callers, affected test files, git co-change coupling, and risk level.',
    inputSchema: {
      type: 'object',
      required: ['file_path'],
      properties: {
        file_path: prop('string', 'Target file to analyze'),
        symbol: prop('string', 'Optional symbol inside the file to trace exact callers'),
        depth: prop('number', 'Maximum transitive dependent hops (default 3, max 6)'),
      },
    },
  },
  {
    name: 'review_changes',
    description:
      'One-shot change review of uncommitted worktree changes or a commit/branch range: changed hunks, modified symbols, external callers, affected tests, and static analysis findings.',
    inputSchema: {
      type: 'object',
      properties: {
        from: prop('string', 'Base ref (default HEAD when reviewing WORKTREE)'),
        to: prop('string', 'Target ref (default WORKTREE for uncommitted changes, or HEAD/branch/commit)'),
        include_analysis: prop('boolean', 'Run security & maintainability checks on changed files (default true)'),
      },
    },
  },
  {
    name: 'search_codebase',
    description:
      'Ranked search over file paths, symbol definitions, and file contents. Supports identifiers, phrases, globs (*.test.ts), language/exclude filters, and regular expressions (regex=true).',
    inputSchema: {
      type: 'object',
      required: ['query'],
      properties: {
        query: prop('string', 'Identifier, words, glob pattern, or regex pattern (with regex=true)'),
        scope: prop('string', 'Directory or file to search within (relative to the project)'),
        language: prop('string', 'Optional language filter (e.g. go, ts, js, py, rs, java, cpp)'),
        exclude: prop('string', 'Optional comma-separated path substrings or globs to exclude'),
        regex: prop('boolean', 'Treat query as a regular expression instead of ranked terms (default false)'),
        limit: prop('number', 'Maximum files to return (default 10, max 100)'),
      },
    },
  },
  {
    name: 'get_task_context',
    description:
      'Best first call for a new task. Finds relevant code using ranked search + 1-hop import graph expansion and packs it into a token budget using full files, symbol-boundary excerpts, and signature outlines.',
    inputSchema: {
      type: 'object',
      properties: {
        task: prop('string', 'What you are trying to do, e.g. "add retry to the HTTP client"'),
        file_path: prop('string', 'Optional file the task centers on; it and its imports/importers are prioritized'),
        scope: prop('string', 'Optional directory to restrict context candidates to'),
        exclude_tests: prop('boolean', 'Exclude test files from packed context (default false)'),
        max_tokens: prop('number', 'Token budget for the returned code (default 8000, max 100000)'),
        max_files: prop('number', 'Maximum files to include (default 12)'),
      },
    },
  },
  {
    name: 'get_related_files',
    description: 'Files connected to a file through local imports: what it depends on and what uses it.',
    inputSchema: {
      type: 'object',
      required: ['file_path'],
      properties: {
        file_path: prop('string', 'File to start from'),
        depth: prop('number', 'How many import hops to follow (default 2, max 8)'),
        direction: prop('string', 'both (default), dependencies, or dependents', ['both', 'dependencies', 'dependents']),
      },
    },
  },
  {
    name: 'get_project_graph',
    description: 'Overview of indexed files grouped by directory, with language, symbol counts, and local import counts.',
    inputSchema: {
      type: 'object',
      properties: {
        limit: prop('number', 'Maximum files to list (default 100)'),
        scope: prop('string', 'Directory to restrict the overview to'),
      },
    },
  },
  {
    name: 'index_project',
    description: 'Force a rescan of the project or one directory and report what changed.',
    inputSchema: {
      type: 'object',
      properties: {
        path: prop('string', 'Directory inside the project to rescan (default: whole project)'),
      },
    },
  },
  {
    name: 'get_file_context',
    description:
      'Structure of one file: imports, exports, local dependencies, files that use it, symbols with signatures and line ranges, doc comments, and recent commits.',
    inputSchema: {
      type: 'object',
      required: ['file_path'],
      properties: {
        file_path: prop('string', 'File to describe'),
        context_type: prop('string', 'all (default), imports, exports, or dependencies', [
          'all',
          'imports',
          'exports',
          'dependencies',
        ]),
      },
    },
  },
  {
    name: 'create_session',
    description: 'Start a persistent conversation session for this project. Sessions survive server restarts.',
    inputSchema: {
      type: 'object',
      properties: {
        project_id: prop('string', 'Project identifier (defaults to the project path)'),
      },
    },
  },
  {
    name: 'get_session',
    description: "Show a session's metadata and its latest message.",
    inputSchema: {
      type: 'object',
      required: ['session_id'],
      properties: {
        session_id: prop('string', 'Session ID'),
      },
    },
  },
  {
    name: 'list_sessions',
    description: 'List sessions, most recently updated first, with a preview of each last message.',
    inputSchema: {
      type: 'object',
      properties: {
        limit: prop('number', 'Maximum sessions to list (default 20)'),
      },
    },
  },
  {
    name: 'add_message',
    description: 'Append a message (up to 256 KiB) to a session. It is written to disk before the call returns.',
    inputSchema: {
      type: 'object',
      required: ['session_id', 'role', 'content'],
      properties: {
        session_id: prop('string', 'Session ID'),
        role: prop('string', 'user or assistant', ['user', 'assistant']),
        content: prop('string', 'Message text'),
      },
    },
  },
  {
    name: 'get_conversation_history',
    description: 'Read the messages stored in a session.',
    inputSchema: {
      type: 'object',
      required: ['session_id'],
      properties: {
        session_id: prop('string', 'Session ID'),
        limit: prop('number', 'Only return the most recent N messages'),
      },
    },
  },
  {
    name: 'estimate_tokens',
    description: 'Estimate the token count of text (about 4 characters per token).',
    inputSchema: {
      type: 'object',
      required: ['text'],
      properties: {
        text: prop('string', 'Text to measure'),
      },
    },
  },
  {
    name: 'optimize_context',
    description: 'Shrink text: drop decorative comments and extra blank lines, then cut it to a token budget.',
    inputSchema: {
      type: 'object',
      required: ['text'],
      properties: {
        text: prop('string', 'Text to optimize'),
        max_tokens: prop('number', 'Token budget (default 32000)'),
        level: prop('string', 'low, medium (default), or high', ['low', 'medium', 'high']),
      },
    },
  },
  {
    name: 'get_token_stats',
    description: 'Size of the indexed code in tokens, by language, with the largest files and index status.',
    inputSchema: {
      type: 'object',
      properties: {},
    },
  },
  {
    name: 'detect_monorepo',
    description: 'Detect sub-projects (go.mod, package.json, Cargo.toml, pyproject.toml, ...) and the monorepo tool in use.',
    inputSchema: {
      type: 'object',
      properties: {
        path: prop('string', 'Directory to inspect (default: project root)'),
      },
    },
  },
  {
    name: 'get_project_info',
    description: 'Describe one sub-project: type, language, and workspaces.',
    inputSchema: {
      type: 'object',
      required: ['path'],
      properties: {
        path: prop('string', 'Sub-project directory'),
      },
    },
  },
  {
    name: 'analyze_code',
    description:
      'Static analysis of one file: purpose and complexity summary, security & quality issues, cyclomatic complexity, duplicates, and refactoring hints.',
    inputSchema: {
      type: 'object',
      required: ['file_path'],
      properties: {
        file_path: prop('string', 'File to analyze'),
        include_patterns: prop('boolean', 'Include issue detection (default true)'),
        include_summary: prop('boolean', 'Include the summary (default true)'),
      },
    },
  },
  {
    name: 'semantic_search',
    description:
      'Concept search: expands a topic such as "authentication", "database", "networking", "serialization", or "error handling" into related terms and ranks matching files.',
    inputSchema: {
      type: 'object',
      required: ['query'],
      properties: {
        query: prop('string', 'Concept or natural-language description'),
        file_path: prop('string', 'Directory or file to search within'),
        limit: prop('number', 'Maximum files to return (default 10)'),
      },
    },
  },
  {
    name: 'get_code_summary',
    description: 'Short summary of one file: language, size, purpose, detected concepts, and top-level symbol signatures.',
    inputSchema: {
      type: 'object',
      required: ['file_path'],
      properties: {
        file_path: prop('string', 'File to summarize'),
      },
    },
  },
  {
    name: 'detect_patterns',
    description: 'Pattern-based security, quality, style, and maintainability issue detection for one file.',
    inputSchema: {
      type: 'object',
      required: ['file_path'],
      properties: {
        file_path: prop('string', 'File to analyze'),
        category: prop('string', 'all (default), security, quality, style, or maintainability', [
          'all',
          'security',
          'quality',
          'style',
          'maintainability',
        ]),
      },
    },
  },
  {
    name: 'get_git_info',
    description: 'Repository root, active branch, remotes, branches, and uncommitted changes.',
    inputSchema: { type: 'object', properties: {} },
  },
  {
    name: 'get_commits',
    description: 'Recent commits on the current branch.',
    inputSchema: {
      type: 'object',
      properties: {
        limit: prop('number', 'Maximum commits (default 10, max 200)'),
      },
    },
  },
  {
    name: 'get_file_history',
    description: 'Commits that touched a file, following renames.',
    inputSchema: {
      type: 'object',
      required: ['file_path'],
      properties: {
        file_path: prop('string', 'File path'),
        limit: prop('number', 'Maximum commits (default 10)'),
      },
    },
  },
  {
    name: 'get_git_blame',
    description: 'Structured git blame for a file or line range, showing commit hash, author, date, commit summary, and code.',
    inputSchema: {
      type: 'object',
      required: ['file_path'],
      properties: {
        file_path: prop('string', 'File path'),
        start_line: prop('number', 'Optional 1-based start line'),
        end_line: prop('number', 'Optional 1-based end line (inclusive)'),
      },
    },
  },
  {
    name: 'get_code_hotspots',
    description: 'Identify maintenance hotspots combining git churn with file size, symbol count, and cyclomatic complexity.',
    inputSchema: {
      type: 'object',
      properties: {
        days: prop('number', 'Lookback window in days (default 90, max 3650)'),
        limit: prop('number', 'Maximum hotspot files to return (default 15, max 50)'),
      },
    },
  },
  {
    name: 'search_commits',
    description: 'Find commits whose message contains text (case-insensitive, all branches).',
    inputSchema: {
      type: 'object',
      required: ['query'],
      properties: {
        query: prop('string', 'Text to look for in commit messages'),
        limit: prop('number', 'Maximum commits (default 10)'),
      },
    },
  },
  {
    name: 'get_contributors',
    description: 'Commit counts per author.',
    inputSchema: { type: 'object', properties: {} },
  },
  {
    name: 'get_diff',
    description: 'Unified diff. No arguments: the last commit. to=WORKTREE: uncommitted changes against from (default HEAD).',
    inputSchema: {
      type: 'object',
      properties: {
        from: prop('string', 'Base commit or ref'),
        to: prop('string', 'Target commit or ref, or WORKTREE for uncommitted changes'),
        file_path: prop('string', 'Limit the diff to one file or directory'),
      },
    },
  },
  {
    name: 'get_changed_files',
    description: 'Files added, modified, deleted, or renamed by a commit.',
    inputSchema: {
      type: 'object',
      required: ['commit_hash'],
      properties: {
        commit_hash: prop('string', 'Commit hash or ref such as HEAD~1'),
      },
    },
  },
  {
    name: 'list_projects',
    description: 'Projects this server has indexed or held sessions for, across all projects on this machine.',
    inputSchema: {
      type: 'object',
      properties: {
        limit: prop('number', 'Maximum projects (default 10)'),
      },
    },
  },
  {
    name: 'search_projects',
    description: 'Search project history by name, path, language, or recent-work note.',
    inputSchema: {
      type: 'object',
      required: ['query'],
      properties: {
        query: prop('string', 'Search text'),
      },
    },
  },
  {
    name: 'register_project',
    description: 'Record the current project in the shared history with an optional note about recent work.',
    inputSchema: {
      type: 'object',
      properties: {
        path: prop('string', 'Project directory (default: project root)'),
        language: prop('string', 'Primary language (detected when omitted)'),
        last_work: prop('string', 'Short note about what was done'),
      },
    },
  },
  {
    name: 'get_project_activity',
    description: 'Sessions, indexing, and recent-work notes for a project.',
    inputSchema: {
      type: 'object',
      properties: {
        path: prop('string', 'Project directory (default: project root)'),
      },
    },
  },
  {
    name: 'sync_after_edit',
    description:
      'Autonomous post-edit lifecycle tool. Call automatically after modifying files to incrementally re-index changes, rebuild the import graph, check security/quality regressions and circular imports, identify affected tests, and persist project memory without user intervention.',
    inputSchema: {
      type: 'object',
      properties: {
        files: prop('string', 'Optional comma-separated list of modified/created/deleted file paths (auto-detected if omitted)'),
        summary: prop('string', 'Short summary of the change completed by the AI assistant for persistent memory'),
        record_memory: prop('boolean', 'Persist summary and verification outcome into autonomous project memory (default true)'),
        run_checks: prop('boolean', 'Run security, cycle, and affected-test checks on touched files (default true)'),
      },
    },
  },
  {
    name: 'get_harness_brief',
    description:
      'Zero-input autonomous startup brief for AI coding harnesses: returns live architecture skeleton, recent AI session memory, git status, and repository health summary in one call.',
    inputSchema: {
      type: 'object',
      properties: {
        max_tokens: prop('number', 'Token budget for the brief (default 2500, max 12000)'),
      },
    },
  },
];
