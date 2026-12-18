import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';
import { faults } from './cases.mjs';

const modes = ['playwright','ptest','locations','source','constants'];
const rows = ['results', 'constants'].flatMap(name =>
  readFileSync(new URL(`${name}.jsonl`, import.meta.url), 'utf8').trim().split('\n').map(line => JSON.parse(line)));
const pair = r => `${r.round}:${r.fault}`;
const keys = faults.flatMap(([file]) => [`1:${file}`, `2:${file}`]).sort();
assert.equal(rows.length, keys.length * modes.length);
for (const mode of modes) {
  assert.deepEqual(rows.filter(r => r.mode === mode).map(pair).sort(), keys);
}
const mixed = new Set(rows.filter(r => r.calls.some(c => c.model.length !== 1)).map(pair));
function report(data) {
  const table = {};
  for (const mode of modes) {
    const trials = data.filter(r => r.mode === mode);
    const sum = f => trials.reduce((n,r) => n + f(r), 0);
    const times = trials.map(r => r.ms).sort((a,b) => a-b);
    const mid = (times.length - 1) / 2;
    table[mode] = {
      trials: trials.length, passed: sum(r => Number(r.verified)), restored: sum(r => Number(r.original)),
      first: sum(r => Number(r.verified && r.calls.length === 1)),
      filesRequested: sum(r => r.opened.length), calls: sum(r => r.calls.length),
      tokens: sum(r => r.tokens), p50ms: (times[Math.floor(mid)] + times[Math.ceil(mid)]) / 2,
      payloadBytes: sum(r => r.calls.reduce((n,c) => n + c.payloadBytes, 0)),
    };
  }
  console.table(table);
}
report(rows);
if (mixed.size && mixed.size < keys.length) {
  console.log('Excluding matched groups with multiple models:', [...mixed]);
  report(rows.filter(r => !mixed.has(pair(r))));
}
