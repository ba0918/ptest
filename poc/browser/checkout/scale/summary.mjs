import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {faults} from '../evidence/cases.mjs';

const rows = readFileSync(new URL('results.jsonl', import.meta.url),'utf8').trim().split('\n').map(JSON.parse.bind(JSON));
const modes = ['playwright','changed','contrast','all'];
assert.equal(rows.length, modes.length * faults.length * 2);
const table = {};
for (const mode of modes) {
  const trials = rows.filter(r => r.mode === mode);
  for (const [file] of faults) {
    assert.deepEqual(trials.filter(r => r.fault === file).map(r => r.round),[1,2]);
  }
  const sum = f => trials.reduce((n,r) => n + f(r),0);
  const times = trials.map(r => r.ms).sort((a,b) => a-b);
  table[mode] = {
    passed:sum(r => Number(r.verified)), restored:sum(r => Number(r.original)),
    first:sum(r => Number(r.verified && r.calls.length === 1)),
    calls:sum(r => r.calls.length), tokens:sum(r => r.tokens),
    p50ms:(times[2]+times[3])/2, maxBytes:Math.max(...trials.map(r => r.bytes ?? 0)),
  };
}
console.table(table);
