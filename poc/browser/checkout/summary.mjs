import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { faults } from './cases.mjs';

const rows = readFileSync(process.argv[2] ?? 'checkout/repair.jsonl', 'utf8')
  .trim().split('\n').map(line => JSON.parse(line));
const rounds = Math.max(...rows.map(r => r.round));
const modes = ['playwright', 'ptest'];
assert.equal(rows.length, rounds * modes.length * faults.length);
const table = {};
for (const mode of modes) {
  const trials = rows.filter(row => row.mode === mode);
  for (const [fault] of faults) {
    assert.deepEqual(trials.filter(row => row.fault === fault).map(row => row.round),
      Array.from({length: rounds}, (_, i) => i + 1));
  }
  const sum = f => trials.reduce((n, row) => n + f(row), 0);
  const median = key => {
    const values = trials.map(row => row[key]).sort((a,b) => a-b);
    return (values[Math.floor((values.length - 1)/2)] + values[Math.floor(values.length/2)]) / 2;
  };
  table[mode] = {
    trials: trials.length, passed: sum(r => Number(r.verified)),
    files: sum(r => r.opened.length), firstReadHits: sum(r => Number(r.calls[0].read?.includes(r.fault) ?? false)),
    calls: sum(r => r.calls.length), tokens: sum(r => r.tokens),
    firstP50ms: median('firstMs'), totalP50ms: median('ms'),
  };
}
console.table(table);
