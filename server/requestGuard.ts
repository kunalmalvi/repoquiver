/**
 * The workbench has no authentication, so it must only answer requests aimed at
 * a hostname it knows (defeats DNS rebinding) and must refuse state-changing
 * requests sent by other web pages (defeats cross-site request forgery).
 */

const LOOPBACK_HOSTS = ['localhost', '127.0.0.1', '[::1]'];

export interface GuardedRequest {
  method: string;
  headers: Record<string, string | string[] | undefined>;
}

export function parseAllowedHosts(raw: string | undefined): string[] {
  return (raw ?? '')
    .split(',')
    .map((h) => h.trim().toLowerCase())
    .filter(Boolean);
}

function firstValue(value: string | string[] | undefined): string {
  return (Array.isArray(value) ? value[0] : value)?.split(',')[0]?.trim().toLowerCase() ?? '';
}

function parseAuthority(authority: string): URL | null {
  // Reject anything that would make the URL parser read more than host[:port].
  if (!authority || /[\s/\\?#@]/.test(authority)) return null;
  try {
    return new URL(`http://${authority}`);
  } catch {
    return null;
  }
}

/** Returns why the request must be rejected, or null when it is acceptable. */
export function checkRequest(req: GuardedRequest, extraHosts: string[] = []): string | null {
  const allowed = new Set([...LOOPBACK_HOSTS, ...extraHosts]);
  const host = firstValue(req.headers.host);
  const forwardedHost = firstValue(req.headers['x-forwarded-host']);

  for (const authority of forwardedHost ? [host, forwardedHost] : [host]) {
    const parsed = parseAuthority(authority);
    if (!parsed || !allowed.has(parsed.hostname)) {
      return 'Host not allowed. Add it to ALLOWED_HOSTS to serve this hostname.';
    }
  }

  const origin = firstValue(req.headers.origin);
  if (!origin || ['GET', 'HEAD', 'OPTIONS'].includes(req.method.toUpperCase())) return null;

  let originUrl: URL;
  try {
    originUrl = new URL(origin);
  } catch {
    return 'Cross-origin request refused.';
  }
  const sameOrigin = originUrl.host === host || originUrl.host === forwardedHost;
  return sameOrigin || extraHosts.includes(originUrl.hostname) ? null : 'Cross-origin request refused.';
}
