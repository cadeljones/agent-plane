import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { join } from 'node:path';
import { test } from 'node:test';
import { createSandboxClient } from './sandbox.mjs';

async function fixture(t, handler, timeoutMs) {
  const directory = await mkdtemp('/tmp/pi-sandbox-test-');
  const socketPath = join(directory, 'sandbox.sock');
  const calls = [];
  const server = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    calls.push({ method: req.method, url: req.url, headers: req.headers, body: Buffer.concat(chunks).toString() });
    handler(res, calls.length);
  });
  server.listen(socketPath);
  await once(server, 'listening');
  t.after(async () => {
    server.closeAllConnections();
    await new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
    await rm(directory, { recursive: true, force: true });
  });
  return { call: createSandboxClient('synthetic-test-token', { socketPath, timeoutMs }), calls };
}

const result = { stdout: 'remote-stdout', stderr: 'remote-stderr', exit_code: 7 };

test('sandbox sends only the specified arguments to the authenticated Unix HTTP endpoint', async t => {
  const { call, calls } = await fixture(t, res => res.end(JSON.stringify(result)));
  const operations = [
    ['bash', { command: 'not-executed-locally' }],
    ['read', { path: '../../remote-only' }],
    ['write', { path: 'remote.txt', content: 'original' }],
    ['edit', { path: 'remote.txt', oldText: 'original', newText: 'edited' }],
  ];
  for (const [tool, args] of operations) assert.deepEqual(await call(tool, args), result);
  for (const [index, [tool, args]] of operations.entries()) {
    const req = calls[index];
    assert.equal(req.method, 'POST');
    assert.equal(req.url, '/v1/tools');
    assert.equal(req.headers.authorization, 'Bearer synthetic-test-token');
    assert.equal(req.headers['content-type'], 'application/json');
    assert.equal(req.body, JSON.stringify({ tool, arguments: args }));
  }
});

test('sandbox rejects unknown tools, extra parameters, wrong types and oversized requests without connecting', async t => {
  const { call, calls } = await fixture(t, res => res.end());
  await assert.rejects(call('grep', { path: 'remote' }), /Invalid sandbox tool arguments/);
  await assert.rejects(call('bash', { command: 'echo', cwd: '/' }), /Invalid sandbox tool arguments/);
  await assert.rejects(call('read', { path: 12 }), /Invalid sandbox tool arguments/);
  await assert.rejects(call('write', { path: '.', content: '\u00e9'.repeat(600_000) }), /request exceeds byte limit/);
  assert.equal(calls.length, 0);
});

test('sandbox rejects redirects, transport status failures and malformed result bodies without retrying', async t => {
  const { call, calls } = await fixture(t, (res, index) => {
    if (index === 1) res.writeHead(307, { Location: '/redirect-target' }).end();
    else if (index === 2) res.writeHead(503).end();
    else if (index === 3) res.end('{');
    else res.end(JSON.stringify({ ...result, exit_code: '7' }));
  });
  const args = { path: 'remote' };
  await assert.rejects(call('read', args), /HTTP 307/);
  await assert.rejects(call('read', args), /HTTP 503/);
  await assert.rejects(call('read', args), /Invalid sandbox response/);
  await assert.rejects(call('read', args), /Invalid sandbox response/);
  assert.deepEqual(calls.map(r => r.url), Array(4).fill('/v1/tools'));
});

test('sandbox caps streamed response bytes', async t => {
  const { call } = await fixture(t, res => {
    res.write(Buffer.alloc(100 * 1024, 'x'));
    res.end(Buffer.alloc(30 * 1024, 'x'));
  });
  await assert.rejects(call('read', { path: 'remote' }), /response exceeds byte limit/);
});

test('sandbox enforces a wall-clock timeout even while receiving data', async t => {
  const { call, calls } = await fixture(t, res => {
    res.write('{');
    const interval = setInterval(() => res.write(' '), 5);
    res.on('close', () => clearInterval(interval));
  }, 250);
  await assert.rejects(call('bash', { command: 'remote' }), /timed out/);
  assert.equal(calls.length, 1);
});

test('sandbox aborts an in-flight request without retrying', async t => {
  const controller = new AbortController();
  const { call, calls } = await fixture(t, res => {
    res.write('{');
    controller.abort();
  });
  await assert.rejects(call('bash', { command: 'remote' }, controller.signal), /cancelled/);
  assert.equal(calls.length, 1);
});
