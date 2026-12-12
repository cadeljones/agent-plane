import assert from 'node:assert/strict';
import { test } from 'node:test';
import { calculateCost } from '@earendil-works/pi-ai';
import { hostedExtension } from './hosted-extension.mjs';

test('a model completion with token usage finishes without provider billing data', t => {
  const fetch = globalThis.fetch;
  t.after(() => { globalThis.fetch = fetch; });
  let model;
  hostedExtension({ modelId: 'local', modelUrl: 'http://127.0.0.1:8000/v1', sandbox: false })({
    registerProvider(_name, provider) { model = provider.models[0]; },
    on() {},
  });
  const usage = { input: 30, output: 5, cacheRead: 0, cacheWrite: 0, cost: {} };
  assert.equal(calculateCost(model, usage).total, 0);
});
