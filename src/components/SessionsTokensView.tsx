import { useCallback, useEffect, useRef, useState } from 'react';
import { MessageSquarePlus, Minimize2, Plus, Send } from 'lucide-react';
import { callMcpTool } from '../lib/mcpClient';
import { CopyButton } from './CopyButton';

type Mode = 'sessions' | 'optimizer';

interface SessionSummary {
  id: string;
  messagesCount: number;
  updated: string;
}

function parseSessionList(text: string): SessionSummary[] {
  const out: SessionSummary[] = [];
  for (const line of text.split('\n')) {
    const m = line.trim().match(/^-\s+(\S+)\s+\|\s+(\d+)\s+messages\s+\|\s+updated\s+(.+)$/);
    if (m) {
      out.push({
        id: m[1],
        messagesCount: Number.parseInt(m[2], 10) || 0,
        updated: m[3].trim(),
      });
    }
  }
  return out;
}

export function SessionsTokensView() {
  const [mode, setMode] = useState<Mode>('sessions');

  // Sessions state
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [activeSessionId, setActiveSessionId] = useState('');
  const [historyText, setHistoryText] = useState('');
  const [noteRole, setNoteRole] = useState<'user' | 'assistant'>('user');
  const [noteContent, setNoteContent] = useState('');
  const [sessionLoading, setSessionLoading] = useState(false);
  const [sessionError, setSessionError] = useState('');
  // The latest selection, and the latest transcript request: older answers are dropped.
  const selectedSession = useRef('');
  const historyRequest = useRef(0);

  // Context optimizer state
  const [rawText, setRawText] = useState('');
  const [budget, setBudget] = useState(4000);
  const [level, setLevel] = useState<'low' | 'medium' | 'high'>('medium');
  const [optimizedOutput, setOptimizedOutput] = useState('');
  const [optLoading, setOptLoading] = useState(false);
  const [optError, setOptError] = useState('');

  const showSession = useCallback(async (id: string) => {
    const request = ++historyRequest.current;
    // Never leave another session's transcript under the new heading.
    if (id !== selectedSession.current) setHistoryText(id ? 'Loading transcript...' : '');
    selectedSession.current = id;
    setActiveSessionId(id);
    if (!id) return;
    try {
      const hist = await callMcpTool('get_conversation_history', { session_id: id });
      if (request === historyRequest.current) setHistoryText(hist.text);
    } catch (err) {
      if (request === historyRequest.current) {
        setHistoryText('');
        setSessionError(err instanceof Error ? err.message : 'Failed to read session');
      }
    }
  }, []);

  const refreshSessions = useCallback(
    async (selectId?: string) => {
      const selectionAtStart = selectedSession.current;
      setSessionLoading(true);
      setSessionError('');
      try {
        const res = await callMcpTool('list_sessions', { limit: 30 });
        if (res.isError) {
          setSessionError(res.text);
          return;
        }
        const parsed = parseSessionList(res.text);
        setSessions(parsed);
        // A session picked while the list was loading wins over the requested one.
        const current = selectedSession.current;
        const nextId =
          current !== selectionAtStart ? current : selectId || current || parsed[0]?.id || '';
        await showSession(parsed.some((s) => s.id === nextId) ? nextId : '');
      } catch (err) {
        setSessionError(err instanceof Error ? err.message : 'Failed to load sessions');
      } finally {
        setSessionLoading(false);
      }
    },
    [showSession]
  );

  useEffect(() => {
    void refreshSessions();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  async function handleCreateSession() {
    setSessionLoading(true);
    setSessionError('');
    try {
      const res = await callMcpTool('create_session', {});
      if (res.isError) {
        setSessionError(res.text);
        return;
      }
      const idMatch = res.text.match(/Created session:\s*(\S+)/);
      const createdId = idMatch?.[1];
      await refreshSessions(createdId);
    } catch (err) {
      setSessionError(err instanceof Error ? err.message : 'Failed to create session');
    } finally {
      setSessionLoading(false);
    }
  }

  async function handleSelectSession(id: string) {
    setSessionError('');
    await showSession(id);
  }

  async function handleAppendNote(e: React.FormEvent) {
    e.preventDefault();
    if (!activeSessionId) {
      setSessionError('Create or select a session first.');
      return;
    }
    if (!noteContent.trim()) {
      setSessionError('Enter a note or message to append.');
      return;
    }
    setSessionLoading(true);
    setSessionError('');
    try {
      const res = await callMcpTool('add_message', {
        session_id: activeSessionId,
        role: noteRole,
        content: noteContent.trim(),
      });
      if (res.isError) {
        setSessionError(res.text);
        return;
      }
      setNoteContent('');
      await refreshSessions();
    } catch (err) {
      setSessionError(err instanceof Error ? err.message : 'Failed to save message');
    } finally {
      setSessionLoading(false);
    }
  }

  async function handleOptimize(e: React.FormEvent) {
    e.preventDefault();
    if (!rawText.trim()) {
      setOptError('Paste code or text to estimate and optimize.');
      return;
    }
    setOptLoading(true);
    setOptError('');
    try {
      const res = await callMcpTool('optimize_context', {
        text: rawText,
        max_tokens: budget,
        level,
      });
      if (res.isError) {
        setOptError(res.text);
        setOptimizedOutput('');
      } else {
        setOptimizedOutput(res.text);
      }
    } catch (err) {
      setOptError(err instanceof Error ? err.message : 'Context optimization failed');
    } finally {
      setOptLoading(false);
    }
  }

  const liveInputTokens = rawText ? Math.ceil(rawText.length / 4) : 0;

  return (
    <div className="space-y-5">
      <div
        role="tablist"
        aria-label="Sessions and token tools"
        className="inline-flex rounded-lg border border-slate-200 bg-white p-1"
      >
        <button
          type="button"
          role="tab"
          aria-selected={mode === 'sessions'}
          onClick={() => setMode('sessions')}
          className={`rounded-md px-3.5 py-1.5 text-xs font-medium transition-colors whitespace-nowrap ${
            mode === 'sessions'
              ? 'bg-slate-900 text-white'
              : 'text-slate-600 hover:bg-slate-50 hover:text-slate-900'
          }`}
        >
          Persistent Sessions
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={mode === 'optimizer'}
          onClick={() => setMode('optimizer')}
          className={`rounded-md px-3.5 py-1.5 text-xs font-medium transition-colors whitespace-nowrap ${
            mode === 'optimizer'
              ? 'bg-slate-900 text-white'
              : 'text-slate-600 hover:bg-slate-50 hover:text-slate-900'
          }`}
        >
          Context Optimizer
        </button>
      </div>

      {mode === 'sessions' ? (
        <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
          <aside className="rounded-lg border border-slate-200 bg-white lg:col-span-4">
            <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3">
              <h2 className="text-xs font-semibold text-slate-900">
                Sessions ({sessions.length})
              </h2>
              <button
                type="button"
                onClick={() => void handleCreateSession()}
                disabled={sessionLoading}
                className="inline-flex h-7 items-center gap-1 rounded-md bg-blue-700 px-2.5 text-xs font-medium text-white hover:bg-blue-800 disabled:opacity-50"
              >
                <Plus className="h-3.5 w-3.5" />
                <span>New session</span>
              </button>
            </div>
            <div className="max-h-[480px] divide-y divide-slate-100 overflow-y-auto">
              {sessions.length === 0 ? (
                <div className="px-4 py-10 text-center text-xs text-slate-500">
                  No persisted sessions yet. Create one to store engineering notes across runs.
                </div>
              ) : (
                sessions.map((s) => (
                  <button
                    key={s.id}
                    type="button"
                    onClick={() => void handleSelectSession(s.id)}
                    className={`block w-full px-4 py-3 text-left transition-colors ${
                      activeSessionId === s.id ? 'bg-blue-50/80' : 'hover:bg-slate-50'
                    }`}
                  >
                    <div className="font-mono text-xs font-medium text-slate-900 truncate">
                      {s.id}
                    </div>
                    <div className="mt-0.5 text-[11px] text-slate-500 tabular-nums">
                      {s.messagesCount} message{s.messagesCount === 1 ? '' : 's'} · {s.updated}
                    </div>
                  </button>
                ))
              )}
            </div>
          </aside>

          <section className="flex flex-col rounded-lg border border-slate-200 bg-white lg:col-span-8">
            <div className="flex items-center justify-between border-b border-slate-200 px-5 py-3.5">
              <div>
                <h2 className="text-sm font-semibold text-slate-900">
                  {activeSessionId ? `Session ${activeSessionId}` : 'Session Transcript'}
                </h2>
                <p className="text-[11px] text-slate-500">
                  Persisted on disk via MCP session tools.
                </p>
              </div>
              <CopyButton text={historyText} label="Copy transcript" />
            </div>

            <div className="flex-1 p-5 space-y-4">
              {sessionError && (
                <div role="alert" className="rounded-md border border-red-200 bg-red-50 px-3.5 py-2 text-xs text-red-700">
                  {sessionError}
                </div>
              )}

              {activeSessionId ? (
                <>
                  <pre className="max-h-72 overflow-auto rounded-md border border-slate-200 bg-slate-50 p-4 font-mono text-xs leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                    {historyText || 'No messages recorded in this session yet.'}
                  </pre>

                  <form onSubmit={handleAppendNote} className="space-y-3 border-t border-slate-200 pt-4">
                    <div className="flex items-center justify-between gap-3">
                      <label htmlFor="session-note" className="text-xs font-medium text-slate-700">
                        Append note to session
                      </label>
                      <select
                        aria-label="Message role"
                        value={noteRole}
                        onChange={(e) => setNoteRole(e.target.value as 'user' | 'assistant')}
                        className="h-7 rounded border border-slate-200 bg-white px-2 text-xs text-slate-700"
                      >
                        <option value="user">user</option>
                        <option value="assistant">assistant</option>
                      </select>
                    </div>
                    <textarea
                      id="session-note"
                      rows={3}
                      value={noteContent}
                      onChange={(e) => setNoteContent(e.target.value)}
                      placeholder="Log architectural decisions, impact findings, or follow-up tasks..."
                      className="w-full rounded-md border border-slate-200 bg-slate-50 px-3 py-2 text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
                    />
                    <div className="flex justify-end">
                      <button
                        type="submit"
                        disabled={sessionLoading}
                        className="inline-flex h-8 items-center gap-1.5 rounded-md bg-blue-700 px-3.5 text-xs font-medium text-white hover:bg-blue-800 disabled:opacity-50"
                      >
                        <Send className="h-3.5 w-3.5" />
                        <span>Save note</span>
                      </button>
                    </div>
                  </form>
                </>
              ) : (
                <div className="flex flex-col items-center justify-center py-12 text-center">
                  <MessageSquarePlus className="h-6 w-6 text-slate-300" />
                  <p className="mt-2 text-xs text-slate-500">
                    Create a new session to track codebase investigations and decisions.
                  </p>
                </div>
              )}
            </div>
          </section>
        </div>
      ) : (
        <div className="space-y-5">
          <section className="rounded-lg border border-slate-200 bg-white p-5">
            <form onSubmit={handleOptimize} className="space-y-4">
              <div className="flex items-center justify-between gap-2">
                <label htmlFor="optimizer-input" className="text-xs font-medium text-slate-700">
                  Source code or prompt text to optimize
                </label>
                <span className="font-mono text-[11px] text-slate-500 tabular-nums">
                  ~{liveInputTokens} input tokens
                </span>
              </div>
              <textarea
                id="optimizer-input"
                rows={7}
                value={rawText}
                onChange={(e) => setRawText(e.target.value)}
                placeholder="Paste any source file, stack trace, or context snippet to compress to a token budget..."
                className="w-full rounded-md border border-slate-200 bg-slate-50 p-3 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-blue-600 focus:bg-white focus:outline-none"
              />

              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex flex-wrap items-center gap-3">
                  <label className="inline-flex items-center gap-2 text-xs text-slate-700">
                    <span>Level</span>
                    <select
                      aria-label="Compression level"
                      value={level}
                      onChange={(e) => setLevel(e.target.value as 'low' | 'medium' | 'high')}
                      className="h-8 rounded-md border border-slate-200 bg-white px-2 text-xs text-slate-800"
                    >
                      <option value="low">low</option>
                      <option value="medium">medium</option>
                      <option value="high">high</option>
                    </select>
                  </label>

                  <label className="inline-flex items-center gap-2 text-xs text-slate-700">
                    <span>Max tokens</span>
                    <input
                      type="number"
                      min={100}
                      max={200000}
                      value={budget}
                      onChange={(e) => setBudget(Number(e.target.value) || 4000)}
                      className="h-8 w-28 rounded-md border border-slate-200 bg-slate-50 px-2.5 font-mono text-xs text-slate-900 tabular-nums"
                    />
                  </label>
                </div>

                <button
                  type="submit"
                  disabled={optLoading}
                  className="inline-flex h-8 items-center gap-1.5 rounded-md bg-blue-700 px-3.5 text-xs font-medium text-white hover:bg-blue-800 disabled:opacity-50"
                >
                  <Minimize2 className="h-3.5 w-3.5" />
                  <span>{optLoading ? 'Optimizing...' : 'Optimize context'}</span>
                </button>
              </div>
            </form>

            {optError && (
              <div role="alert" className="mt-4 rounded-md border border-red-200 bg-red-50 px-3.5 py-2 text-xs text-red-700">
                {optError}
              </div>
            )}
          </section>

          {optimizedOutput && (
            <section className="rounded-lg border border-slate-200 bg-white">
              <div className="flex items-center justify-between border-b border-slate-200 px-5 py-3">
                <h2 className="text-sm font-semibold text-slate-900">Optimized Output</h2>
                <CopyButton text={optimizedOutput} label="Copy result" />
              </div>
              <div className="p-5">
                <pre className="max-h-96 overflow-auto rounded-md border border-slate-200 bg-slate-50 p-4 font-mono text-xs leading-relaxed text-slate-800 whitespace-pre-wrap break-words">
                  {optimizedOutput}
                </pre>
              </div>
            </section>
          )}
        </div>
      )}
    </div>
  );
}
