import assert from 'node:assert/strict';
import { shop } from '../shop.mjs';
import { trial } from '../repair.mjs';
import * as suite from './cases.mjs';

const modes = process.argv.includes('--constants') ? ['constants'] : ['playwright', 'ptest', 'locations', 'source'];
const app = await shop({bundle:true});
try {
  for (const mode of modes) {
    const result = await app.run(mode, suite.cases[0]);
    assert.equal(result.actual, suite.cases[0].expected);
  }
  for (const round of [1, 2]) {
    for (const index of suite.faults.keys()) {
      const order = [...modes.slice(index), ...modes.slice(0,index)];
      if (round === 2) order.reverse();
      for (const mode of order) {
        const result = await trial(app, index, mode, round, suite);
        console.log(JSON.stringify(result));
        if (!result.verified) process.exitCode = 1;
      }
    }
  }
} finally {
  await app.close();
}
