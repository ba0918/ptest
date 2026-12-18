import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';

const rows = readFileSync(process.argv[2] ?? 'reliability.jsonl', 'utf8')
  .trim().split('\n').map(line => JSON.parse(line));
const engines = ['pw', 'pw-lightpanda', 'pw-lightpanda-resources', 'pw-obscura'];
const names = [...new Set(rows.map(row => row.name))];
const repeats = Math.max(...rows.map(row => row.trial));
const table = {};
const totals = {};

for (const engine of engines) {
  const counts = {detected: 0, 'operation-failed': 0, miss: 0, 'false-alarm': 0, inconclusive: 0, unstable: 0};
  for (const name of names) {
    const runs = rows.filter(row => row.engine === engine && row.name === name);
    assert.deepEqual(runs.map(row => row.trial), Array.from({length: repeats}, (_, i) => i+1),
      `Incomplete or duplicate measurements for ${engine}/${name}`);
    const outcomes = new Set(runs.map(row => row.verdict));
    const verdict = outcomes.size === 1 ? runs[0].verdict : 'unstable';
    assert.ok(Object.hasOwn(counts, verdict));
    counts[verdict]++;
    table[name] ??= {};
    table[name][engine] = verdict;
  }
  totals[engine] = counts;
}
assert.equal(rows.length, names.length * repeats * engines.length);
console.table(table);
console.table(totals);
