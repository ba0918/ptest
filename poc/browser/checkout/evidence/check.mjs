import assert from 'node:assert/strict';
import { shop } from '../shop.mjs';
import { cases, faults, brokenTotals } from './cases.mjs';

const app = await shop({bundle:true});
try {
  for (const scenario of cases) {
    assert.equal((await app.run('playwright', scenario)).actual, scenario.expected);
  }
  for (const [i, fault] of faults.entries()) {
    app.reset();
    app.replace(...fault);
    const results = [];
    for (const mode of ['playwright', 'ptest', 'locations', 'source', 'constants']) {
      const {executed, functions, ...observation} = await app.run(mode, cases[i]);
      assert.equal(observation.actual, brokenTotals[i]);
      if (results.length) assert.deepEqual(observation, results[0].observation);
      results.push({executed, functions, observation});
    }
    const [a,b,c,d,e] = results;
    assert.equal(a.executed, undefined);
    assert.equal(b.functions, undefined);
    assert.deepEqual([...new Set(c.functions.map(f => f.file))].sort(), b.executed);
    assert.deepEqual(d.functions.map(({source, ...location}) => location), c.functions);
    assert.ok(c.functions.every(f => f.lines.length && !f.source));
    assert.ok(d.functions.every(f => f.source.includes('function ')));
    assert.equal(d.functions.some(f => f.source.includes(fault[2])), i !== 2);
    assert.deepEqual(e.functions.map(({constants, ...fn}) => fn), d.functions);
    assert.deepEqual(e.functions.flatMap(f => f.constants ?? []),
      [`    private const RATE = ${i === 2 ? 8 : 5};`]);
    assert.equal(b.executed.includes('Island.php'), i === 2);
    assert.equal(b.executed.includes('Mainland.php'), i === 1);
    console.log(fault[0], 'files:', b.executed.length, 'functions:', c.functions.length);
  }
} finally {
  await app.close();
}
