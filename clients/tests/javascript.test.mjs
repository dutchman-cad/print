import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Client, ApiError, segment } from '../javascript/dutchman-print.mjs';

const challenge = (action = 'start') => ({ id: 'challenge', summary: 'Review this exact text?',
  action, printer: 'demo /?#', job: ['start', 'cancel'].includes(action) ? 'opaque' : null, expires_at: 123 });
const answer = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

// The tests replace one global transport sequentially; no network is used here.
test('caller must return exact text, same client, one use and fresh header', async () => {
  const original = globalThis.fetch;
  const calls = [];
  const replies = [answer(challenge(), 201), answer({ state: 'printing' })];
  globalThis.fetch = async (url, options) => { calls.push({ url, options }); return replies.shift(); };
  try {
    const c = new Client('http://127.0.0.1:8730');
    const r = await c.review('start', 'demo /?#', 'opaque');
    for (const wrong of ['', true, r.summary + ' ']) {
      await assert.rejects(c.start(r, wrong), /exact summary/);
    }
    await assert.rejects(new Client(c.base).start(r, r.summary), /fresh review/);
    assert.equal(calls.length, 1);
    await c.start(r, r.summary);
    assert.match(calls[1].options.headers['Plugin-Confirmation'], /^[0-9a-f]{64}$/);
    assert.equal(calls[1].options.redirect, 'error');
    await assert.rejects(c.start(r, r.summary), /fresh review/);
    assert.equal(calls.length, 2);
  } finally { globalThis.fetch = original; }
});

test('uncertain Start never retries and does not prevent a later Stop', async () => {
  const original = globalThis.fetch;
  const calls = [];
  let step = 0;
  globalThis.fetch = async (url, options) => {
    calls.push({ url, options });
    step++;
    if (step === 1) return answer(challenge(), 201);
    if (step === 2) throw new Error('Synthetic disconnect');
    if (step === 3) return answer(challenge('stop'), 201);
    return answer({ state: 'idle' });
  };
  try {
    const c = new Client('http://127.0.0.1');
    const r = await c.review('start', 'demo /?#', 'opaque');
    await assert.rejects(c.start(r, r.summary), error => error instanceof ApiError && error.sent === null);
    await assert.rejects(c.start(r, r.summary), /fresh review/);
    const stop = await c.review('stop', 'demo /?#');
    await c.stop(stop, stop.summary);
    assert.equal(calls.length, 4);
    assert.match(calls[3].url.href, /demo%20%2F%3F%23\/stop$/);
  } finally { globalThis.fetch = original; }
});

test('Stop can complete while a Start request has no answer', async () => {
  const original = globalThis.fetch;
  let release;
  let started;
  const entered = new Promise(resolve => { started = resolve; });
  globalThis.fetch = async (url, options) => {
    if (url.pathname.endsWith('/confirmations')) return answer(challenge(JSON.parse(options.body).action), 201);
    if (url.pathname.endsWith('/start')) {
      started();
      return new Promise(resolve => { release = resolve; });
    }
    return answer({ state: 'idle' });
  };
  try {
    const c = new Client('http://127.0.0.1');
    const r = await c.review('start', 'demo /?#', 'opaque');
    const pending = c.start(r, r.summary);
    await entered;
    const stop = await c.review('stop', 'demo /?#');
    assert.equal((await c.stop(stop, stop.summary)).state, 'idle');
    release(answer({ state: 'printing' }));
    await pending;
  } finally { globalThis.fetch = original; }
});

test('sent false, bounds, id encoding and wait are explicit', async () => {
  assert.equal(segment('a /?#'), 'a%20%2F%3F%23');
  for (const value of ['', '.', '..']) assert.throws(() => segment(value));
  const c = new Client('http://127.0.0.1');
  assert.throws(() => c.queueAdd('x'.repeat(5000), 'demo'), /4096/);
  assert.throws(() => c.prepare('demo', new Uint8Array()), /200 MiB/);
  const original = globalThis.fetch;
  let calls = 0;
  globalThis.fetch = async () => { calls++; return answer({ error: 'Nothing sent.', sent: false }, 409); };
  try {
    await assert.rejects(c.queueRemove('opaque'), error => error.sent === false && error.status === 409);
    assert.equal(calls, 1);
    globalThis.fetch = async (url, options) => {
      assert.equal(options.method, 'GET');
      return answer({ state: 'done' });
    };
    assert.equal((await c.wait('opaque')).state, 'done');
    await assert.rejects(c.wait('opaque', { seconds: Infinity }), /3600/);
  } finally { globalThis.fetch = original; }
});

test('incomplete or mismatched review cannot authorize Start', async () => {
  const original = globalThis.fetch;
  try {
    for (const body of [{ ...challenge(), summary: undefined }, { ...challenge(), summary: '' },
      { ...challenge(), printer: 'other' }, { ...challenge(), job: null }]) {
      let calls = 0;
      globalThis.fetch = async () => { calls++; return answer(body, 201); };
      await assert.rejects(new Client('http://127.0.0.1').review('start', 'demo /?#', 'opaque'), ApiError);
      assert.equal(calls, 1);
    }
  } finally { globalThis.fetch = original; }
});
