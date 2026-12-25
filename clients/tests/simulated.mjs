// Real HTTP requests to this repository's loopback simulated backend only.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { Client } from '../javascript/dutchman-print.mjs';
const base = process.argv[2];
assert.equal(new URL(base).hostname, '127.0.0.1');
const samples = [];
const transport = globalThis.fetch;
globalThis.fetch = async (url, options) => {
  const reply = await transport(url, options);
  const text = await reply.clone().text();
  assert.ok(text.length <= 16 * 1024 * 1024);
  const media = reply.headers.get('Content-Type')?.split(';')[0];
  assert.equal(reply.headers.get('Cache-Control'), 'no-store');
  samples.push({ method: options.method, path: url.pathname, status: reply.status,
    media, value: reply.status === 204 ? null : media === 'application/json' ? JSON.parse(text) : text });
  return reply;
};
const client = new Client(base);
assert.ok((await client.list()).length >= 2);
const gcode = new TextEncoder().encode('; estimated printing time (normal mode) = 1m\n; nozzle_diameter = 0.4\nG1 X0\n');
let job = await client.prepare('demo', gcode, { contentType: 'text/x.gcode', name: 'node.gcode' });
assert.equal(job.state, 'ready');
assert.ok((await client.jobs('demo')).jobs.some(row => row.id === job.id));
let row = await client.queueAdd(job.id, 'demo');
assert.ok((await client.queue({ details: true })).some(entry => entry.id === row.id));
await client.queueMove(row.id, 0);
await client.proposals({ details: true });
let review = await client.review('clear', 'demo');
await client.confirm(review, review.summary);
review = await client.queueReview(row.id, 'demo');
await assert.rejects(client.start(review, 'unreviewed'), /exact summary/);
job = await client.start(review, review.summary);
assert.equal(job.state, 'printing');
for (const action of ['pause', 'resume']) {
  review = await client.review(action, 'demo');
  await client.confirm(review, review.summary);
}
review = await client.review('stop', 'demo');
assert.equal((await client.stop(review, review.summary)).state, 'idle');
assert.ok(['cancelled', 'ended'].includes((await client.wait(job.id, { seconds: 3 })).state));
job = await client.prepare('demo', gcode, { contentType: 'text/x.gcode' });
row = await client.queueAdd(job.id, 'demo');
assert.equal(await client.queueRemove(row.id), null);
const copies = await client.queueAdd(job.id, 'demo', { copies: 2 });
assert.equal((await client.queueRemove(copies[0].id, { unstartedCopies: true })).length, 2);
review = await client.review('cancel', 'demo', job.id);
await client.confirm(review, review.summary);
assert.equal((await client.job(job.id)).state, 'cancelled');
assert.ok((await client.history()).length > 0);
assert.ok(new TextDecoder().decode(await client.history({ csv: true })).startsWith('printer,printer_kind,'));
assert.ok((await client.historySummary()).total.jobs > 0);
const checked = spawnSync('python3', ['scripts/check-openapi.py', '--samples'], {
  input: JSON.stringify(samples), encoding: 'utf8', timeout: 15000, maxBuffer: 1024 * 1024,
});
assert.equal(checked.status, 0, checked.stderr || checked.error?.message);
console.log('JavaScript client lifecycle and response schemas exercised against the simulated service.');
