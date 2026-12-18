import assert from 'node:assert/strict';
import { project } from './project.mjs';

const app = await project({measureBody:true});
try {
  for (const engine of ['pw', 'pw-lightpanda-resources', 'pw-obscura']) {
    await app.reset();
    const baseline = await app.run(engine, ['--coverage']);
    assert.equal(baseline.summary.passed, 2);
    assert.equal(baseline.summary.coverage.lines_covered, 2);
    await app.edit("'saved:' . $name", "'saved:'");
    const broken = await app.run(engine, ['--affected']);
    assert.equal(broken.summary.affected.selected, 1);
    assert.equal(broken.failure.id, 'save');
    assert.deepEqual(broken.details.network, [['/', 200], ['/api', 200]]);
    assert.match(broken.details.snapshot, /Alice/);
    assert.equal(broken.details.step, 'text');
    await app.reset();
    await app.edit("querySelector('#name').value", "querySelector('#name').defaultValue");
    const client = await app.run(engine, ['--filter', 'save']);
    assert.equal(client.failure.failures[0].actual, broken.failure.failures[0].actual);
    assert.deepEqual(client.details.network, broken.details.network);
    assert.deepEqual([broken.details.receivedBytes, client.details.receivedBytes], [5, 0]);
    await app.reset();
    assert.equal((await app.run(engine, ['--filter','save'], {name:'別の名前'})).summary.passed, 1);
    assert.equal((await app.run(engine, ['--coverage'])).summary.passed, 2);
    console.log(engine, 'coverage, affected, evidence and rerun OK');
  }
  await app.edit('</form>', '</form><style>body::after{content:"";position:fixed;inset:0;z-index:5}</style>');
  assert.equal((await app.run('pw-lightpanda-resources', ['--filter','save'])).summary.passed, 1);
  const mismatch = await app.run('pw', ['--filter','save']);
  assert.equal(mismatch.details.step, 'click');
  assert.deepEqual(mismatch.details.network, [['/', 200]]);
  assert.match(mismatch.details.snapshot, /Save/);
  console.log('Chromium catches the false pass and reports the blocked step');
} finally {
  await app.close();
}
