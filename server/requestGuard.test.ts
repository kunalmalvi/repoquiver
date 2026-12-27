import test from 'node:test';
import assert from 'node:assert/strict';
import { checkRequest, parseAllowedHosts } from './requestGuard.ts';

const req = (method: string, headers: Record<string, string>) => ({ method, headers });

test('accepts loopback hosts and clients that send no Origin', () => {
  for (const host of ['localhost:3000', '127.0.0.1:3000', '[::1]:3000']) {
    assert.equal(checkRequest(req('POST', { host })), null, host);
  }
});

test('rejects unknown, missing, or malformed hosts (DNS rebinding)', () => {
  for (const host of ['evil.example:3000', '192.168.1.5:3000', 'localhost@evil.example', 'localhost/x', '']) {
    assert.notEqual(checkRequest(req('GET', { host })), null, host);
  }
  assert.notEqual(checkRequest(req('GET', { host: 'localhost:3000', 'x-forwarded-host': 'evil.example' })), null);
});

test('refuses state-changing requests from other origins', () => {
  for (const origin of ['https://evil.example', 'http://localhost:8080', 'null']) {
    assert.notEqual(checkRequest(req('POST', { host: 'localhost:3000', origin })), null, origin);
  }
  assert.equal(checkRequest(req('POST', { host: 'localhost:3000', origin: 'http://localhost:3000' })), null);
});

test('ALLOWED_HOSTS admits a named proxy hostname', () => {
  const extra = parseAllowedHosts(' Workbench.Internal , ');
  assert.deepEqual(extra, ['workbench.internal']);
  const proxied = req('POST', { host: 'workbench.internal', origin: 'https://workbench.internal' });
  assert.equal(checkRequest(proxied, extra), null);
});
