import assert from 'node:assert/strict';
import { brokenTotals, cases, faults } from './cases.mjs';
import { shop } from './shop.mjs';

const app = await shop();
try {
  for (const mode of ['playwright','ptest']) {
    for (const scenario of cases) {
      const result = await app.run(mode, scenario);
      assert.equal(result.actual, scenario.expected);
    }
  }
  for (const [index, fault] of faults.entries()) {
    app.reset();
    app.replace(...fault);
    const plain = await app.run('playwright', cases[index]);
    const {executed, ...traced} = await app.run('ptest', cases[index]);
    assert.equal(plain.actual, brokenTotals[index]);
    assert.deepEqual(traced, plain);
    assert.ok(executed.includes(fault[0]));
    assert.ok(!executed.includes(index === 0 ? 'Island.php' : 'Mainland.php'));
    console.log(index, plain.actual, executed);
    app.reset();
    assert.equal((await app.run('playwright', cases[index])).actual, cases[index].expected);
  }
} finally {
  await app.close();
}
