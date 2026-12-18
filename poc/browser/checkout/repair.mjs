import assert from 'node:assert/strict';
import { infer } from '../resident/infer.mjs';
import { brokenTotals, cases, faults, rules } from './cases.mjs';
import { files, shop } from './shop.mjs';

const instruction = `Investigate an order estimate failure. You have a filename list, not the code.
Request only the files you need, up to three new files per request and six in total:
{"read":["Example.php"]}. After reading the faulty source, submit one exact unique
substring replacement on a single line: {"file":"Example.php","from":"...","to":"..."}.
Change only one integer, comparison operator or local variable in that line.
Do not change the test or hardcode results. Return one action per response.`;

// Never execute arbitrary generated PHP. Only substitute a single existing local,
// bounded integer or comparison in an otherwise unchanged expression.
function edit(app, opened, proposal) {
  const {file, from, to} = proposal;
  if (!opened.has(file) || typeof from !== 'string' || typeof to !== 'string' ||
      !from || /[\r\n]/.test(from + to)) return false;
  const source = app.read(file);
  const parts = source.split(from);
  if (parts.length !== 2) return false;
  const tokens = s => s.split(/(\$[a-zA-Z_]\w*|\b\d+\b|>=|<=|>|<)/);
  const before = tokens(source);
  const after = tokens(parts.join(to));
  if (before.length !== after.length) return false;
  const diff = after.flatMap((value, i) => value === before[i] ? [] : [i]);
  if (diff.length !== 1 || diff[0] % 2 === 0) return false;
  const old = before[diff[0]], value = after[diff[0]];
  const comparison = /^(?:>=|<=|>|<)$/;
  if (comparison.test(old) !== comparison.test(value)) return false;
  if (value.startsWith('$') && !before.includes(value)) return false;
  if (/^\d/.test(value) && !/^(?:0|[1-9]\d{0,5})$/.test(value)) return false;
  app.replace(file, from, to);
  return {file, old, value};
}

async function trial(app, index, mode, round) {
  app.reset();
  app.replace(...faults[index]);
  const scenario = cases[index];
  const start = performance.now();
  let observation = await app.run(mode, scenario);
  assert.equal(observation.actual, brokenTotals[index]);
  const firstMs = Math.round(performance.now() - start);
  const opened = new Set();
  const calls = [];
  let feedback, verified = false, attempts = 0;
  for (let turn = 0; turn < 5 && attempts < 2; turn++) {
    const {suggestion, ...usage} = infer({
      instruction, rules, files, scenario, observation, feedback,
      source: Object.fromEntries([...opened].map(file => [file, app.read(file)])),
    });
    const action = suggestion ?? {};
    if (Array.isArray(action.read)) {
      const requested = [...new Set(action.read)].filter(file => files.includes(file) && !opened.has(file));
      const read = requested.slice(0, Math.min(3, 6 - opened.size));
      for (const file of read) opened.add(file);
      calls.push({...usage, read});
      feedback = read.length ? undefined : 'No new files available. Submit a replacement.';
      continue;
    }
    attempts++;
    const change = edit(app, opened, action);
    calls.push({...usage, change});
    if (!change) {
      feedback = 'Edit rejected. Read the file first and replace a unique substring changing one token.';
      continue;
    }
    observation = await app.run(mode, scenario);
    if (observation.actual !== scenario.expected) {
      feedback = 'Applied, still failing. The updated source and failure are shown.';
      continue;
    }
    // Both arms must pass the same independent, uninstrumented browser checks.
    verified = true;
    for (const test of cases) {
      const result = await app.run('playwright', test);
      if (result.actual !== test.expected) { verified = false; break; }
    }
    break;
  }
  const sum = key => calls.reduce((total, call) => total + call[key], 0);
  return {round, fault:faults[index][0], mode, verified, firstMs, ms:Math.round(performance.now()-start),
    modelMs:sum('ms'), tokens:sum('input') + sum('cached') + sum('cacheWrite') + sum('output'),
    opened:[...opened], attempts, calls};
}

const app = await shop();
try {
  const modes = ['playwright', 'ptest'];
  for (const mode of modes) assert.equal((await app.run(mode,cases[0])).actual, cases[0].expected);
  for (let round = 1; round <= Number(process.argv[2] ?? 1); round++) {
    for (const index of faults.keys()) {
      for (const mode of (round + index) % 2 ? modes : modes.toReversed()) {
        const result = await trial(app, index, mode, round);
        console.log(JSON.stringify(result));
        if (!result.verified) process.exitCode = 1;
      }
    }
  }
} finally {
  await app.close();
}
