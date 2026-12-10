export interface ToolPropertySchema {
  type?: string;
  description?: string;
  enum?: string[];
  default?: unknown;
  items?: { type?: string };
}

export interface McpToolDefinition {
  name: string;
  description?: string;
  inputSchema?: {
    type?: string;
    properties?: Record<string, ToolPropertySchema>;
    required?: string[];
  };
}

export interface HealthResponse {
  ok: boolean;
  ready: boolean;
  projectPath: string;
  toolCount: number;
  serverInfo?: {
    name?: string;
    version?: string;
  };
  error?: string;
}

export interface ToolCallResponse {
  name: string;
  text: string;
  isError: boolean;
  durationMs: number;
}

export async function fetchHealth(): Promise<HealthResponse> {
  const res = await fetch('/api/health');
  if (!res.ok) {
    throw new Error(`Health check failed (${res.status})`);
  }
  return (await res.json()) as HealthResponse;
}

export async function fetchTools(): Promise<McpToolDefinition[]> {
  const res = await fetch('/api/tools');
  if (!res.ok) {
    const body = await res.json().catch(() => ({}));
    throw new Error((body as { error?: string }).error || `Failed to load tools (${res.status})`);
  }
  const data = (await res.json()) as { tools: McpToolDefinition[] };
  return data.tools ?? [];
}

export async function callMcpTool(
  name: string,
  args: Record<string, unknown> = {}
): Promise<ToolCallResponse> {
  const res = await fetch(`/api/tools/${encodeURIComponent(name)}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ arguments: args }),
  });
  const data = (await res.json().catch(() => ({}))) as Partial<ToolCallResponse> & {
    error?: string;
  };
  if (!res.ok) {
    throw new Error(data.error || `Tool ${name} failed (${res.status})`);
  }
  return {
    name: data.name ?? name,
    text: data.text ?? '',
    isError: Boolean(data.isError),
    durationMs: typeof data.durationMs === 'number' ? data.durationMs : 0,
  };
}
