import assert from 'node:assert/strict';
import { project } from './project.mjs';
import { infer } from './infer.mjs';

const app = await project({measureBody:true});
const reports = [];
try {
  for (const [from, to] of [
    ["'saved:' . $name", "'saved:'"],
    ["querySelector('#name').value", "querySelector('#name').defaultValue"],
  ]) {
    app.reset();
    app.edit(from, to);
    const {failure, details} = await app.run('pw', ['--filter','save']);
    const {expected, actual} = failure.failures[0];
    reports.push({expected, actual, ...details});
  }
} finally {
  await app.close();
}

const [{receivedBytes: php, ...a}, {receivedBytes: js, ...b}] = reports;
assert.deepEqual(a, b);
assert.deepEqual([php, js], [5, 0]);
// Identical inputs get one blind prediction, not two opportunities to guess.
for (const [fault, evidence] of [['shared', a], ['frontend', reports[1]], ['backend', reports[0]]]) {
  const {suggestion, ...metrics} = infer({
    task: 'Where would you look first? Return {"layer":"frontend"|"backend"|"unknown"}. Use unknown when the evidence cannot distinguish these two causes.',
    spec: 'The frontend posts the name as raw UTF-8 to /api. PHP returns saved: concatenated with the name. The response is displayed verbatim. Either JS sent an empty body or PHP dropped the name. receivedBytes, if present, counts request body bytes read by PHP.',
    evidence,
  });
  const layer = suggestion?.layer;
  assert.ok(['frontend','backend','unknown'].includes(layer));
  console.log(JSON.stringify({fault, evidence, layer, ...metrics}));
}
