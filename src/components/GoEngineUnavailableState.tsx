import { AlertTriangle, RefreshCw, Terminal, CheckCircle2 } from 'lucide-react';
import type { HealthResponse } from '../lib/mcpClient';
import { CopyButton } from './CopyButton';

interface GoEngineUnavailableStateProps {
  health: HealthResponse | null;
  errorMessage?: string;
  retrying: boolean;
  onRetry: () => void;
}

export function GoEngineUnavailableState({
  health,
  errorMessage,
  retrying,
  onRetry,
}: GoEngineUnavailableStateProps) {
  const diagnostics = health?.diagnostics;
  const installCommands = diagnostics?.installCommands ?? {
    goInstall: 'go install github.com/kunalmalvi/repoquiver/cmd/repoquiver@latest',
    localBuild: 'go build -o ./bin/repoquiver ./cmd/repoquiver',
    installerUnix: './install.sh --project . --harness auto',
    installerWindows: '.\\install.ps1 -Project "." -Harness auto',
  };

  const checkedPaths = diagnostics?.checkedPaths ?? [];

  return (
    <section
      aria-label="Go engine connection diagnostics"
      className="mx-auto max-w-4xl space-y-4 py-1"
    >
      <div className="rounded-xl border border-amber-200 bg-white p-5 shadow-xs">
        <div className="flex flex-col gap-4 sm:flex-row sm:items-start sm:justify-between">
          <div className="flex min-w-0 flex-1 items-start gap-3">
            <div className="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-lg border border-amber-200 bg-amber-50 text-amber-700">
              <AlertTriangle className="h-5 w-5" />
            </div>
            <div className="min-w-0 space-y-1">
              <h2 className="text-base font-semibold tracking-tight text-slate-900">
                Authoritative Go Engine Unavailable
              </h2>
              <p className="text-sm text-slate-600">
                {health?.error ||
                  errorMessage ||
                  'The optional RepoQuiver workbench could not locate or connect to the native Go binary.'}
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={onRetry}
            disabled={retrying}
            className="inline-flex h-9 shrink-0 items-center gap-2 rounded-md bg-slate-900 px-3.5 text-xs font-medium text-white transition-colors hover:bg-slate-800 disabled:opacity-50"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${retrying ? 'animate-spin' : ''}`} />
            <span>{retrying ? 'Checking Go binary...' : 'Retry connection'}</span>
          </button>
        </div>

        <div className="mt-4 rounded-lg border border-slate-200 bg-slate-50 px-4 py-2.5 text-xs text-slate-600">
          <span className="font-semibold text-slate-800">Single-Engine Policy:</span>{' '}
          This workbench is a thin presentation client to the authoritative Go MCP server and
          intentionally refuses to fall back to a separate TypeScript indexer, preventing
          conflicting symbols, dependency graphs, or search results.
        </div>
      </div>

      <div className="rounded-xl border border-slate-200 bg-white p-5 space-y-3">
        <div className="flex items-center gap-2">
          <Terminal className="h-4 w-4 text-teal-700" />
          <h3 className="text-sm font-semibold text-slate-900">
            Install or Build the Authoritative Go Binary
          </h3>
        </div>
        <p className="text-xs text-slate-600">
          Install Go 1.23+, build or install <code className="font-mono text-slate-800">repoquiver</code> onto your{' '}
          <code className="font-mono text-slate-800">PATH</code> (or point{' '}
          <code className="font-mono text-slate-800">REPOQUIVER_BIN</code> at the executable), then click{' '}
          <strong>Retry connection</strong>.
        </p>

        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          {[
            { label: 'Install globally via Go', cmd: installCommands.goInstall },
            { label: 'Build locally inside this repository', cmd: installCommands.localBuild },
            { label: 'macOS / Linux installer + harness setup', cmd: installCommands.installerUnix },
            { label: 'Windows PowerShell installer', cmd: installCommands.installerWindows },
          ].map((item) => (
            <div
              key={item.label}
              className="rounded-lg border border-slate-200 bg-slate-50 px-3.5 py-2.5"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-[11px] font-medium text-slate-500">{item.label}</span>
                <CopyButton text={item.cmd} label="Copy" />
              </div>
              <pre className="mt-1 overflow-x-auto font-mono text-xs text-slate-900">
                {item.cmd}
              </pre>
            </div>
          ))}
        </div>
      </div>

      <div className="rounded-xl border border-slate-200 bg-white p-5 space-y-3">
        <div className="flex items-center gap-2">
          <CheckCircle2 className="h-4 w-4 text-slate-500" />
          <h3 className="text-sm font-semibold text-slate-900">Connection Diagnostics</h3>
        </div>

        <dl className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-2">
          <div className="rounded-md border border-slate-100 bg-slate-50 p-3">
            <dt className="text-[11px] font-medium uppercase tracking-wider text-slate-400">
              Active Workspace
            </dt>
            <dd className="mt-1 truncate font-mono text-slate-800" title={health?.projectPath}>
              {health?.projectPath || 'Unknown'}
            </dd>
          </div>
          <div className="rounded-md border border-slate-100 bg-slate-50 p-3">
            <dt className="text-[11px] font-medium uppercase tracking-wider text-slate-400">
              Override Environment Variable
            </dt>
            <dd className="mt-1 font-mono text-slate-800">
              {diagnostics?.envVar || 'REPOQUIVER_BIN'}
            </dd>
          </div>
        </dl>

        {checkedPaths.length > 0 && (
          <div className="pt-0.5">
            <div className="text-[11px] font-medium uppercase tracking-wider text-slate-400">
              Searched Binary Locations
            </div>
            <ul className="mt-1.5 grid grid-cols-1 gap-1 font-mono text-[11px] text-slate-600 sm:grid-cols-2">
              {checkedPaths.map((p) => (
                <li key={p} className="truncate rounded bg-slate-50 px-2 py-1" title={p}>
                  {p}
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
    </section>
  );
}
