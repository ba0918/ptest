import { spawnSync } from 'node:child_process';
import { cpSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import assert from 'node:assert/strict';

function run(cwd, engine, expectedExit, ...args) {
  const p = spawnSync('ptest', ['run', '--format', 'jsonl', ...args], {
    cwd, encoding: 'utf8', env: {...process.env, POC_ENGINE: engine}, timeout: 20000,
  });
  assert.equal(p.status, expectedExit, p.stderr + p.stdout);
  const events = p.stdout.trim().split('\n').map(line => JSON.parse(line));
  const summary = events.pop();
  assert.equal(summary.type, 'summary');
  return {summary, events};
}

for (const engine of ['pw','pw-lightpanda','pw-obscura']) {
  const dir = mkdtempSync('.loop-');
  try {
    for (const bin of ['lightpanda', 'obscura', 'obscura-worker']) symlinkSync(`../${bin}`, `${dir}/${bin}`);
    for (const file of ['ptest.toml','ptest.so','tests','src','server.mjs','probe.mjs']) {
      cpSync(file, `${dir}/${file}`, {recursive: true});
    }
    const path = `${dir}/src/router.php`;
    const original = readFileSync(path, 'utf8');
    const baseline = run(dir, engine, 0, '--coverage').summary;
    assert.equal(baseline.passed, 2);
    assert.equal(baseline.coverage.lines_covered, 2);
    writeFileSync(path, original.replace("'saved:' . $name", "'saved:'"));
    const {summary, events} = run(dir, engine, 1, '--affected');
    assert.equal(summary.affected.selected, 1);
    assert.equal(events[0].id, 'save');
    const evidence = JSON.parse(events[0].output);
    assert.equal(evidence.actual, 'saved:');
    assert.deepEqual(evidence.network, [['/', 200], ['/api', 200]]);
    writeFileSync(path, original);
    const fixed = run(dir, engine, 0, '--filter', 'save').summary;
    assert.equal(fixed.passed, 1);
    assert.equal(run(dir, engine, 0, '--coverage').summary.passed, 2);
    console.log(JSON.stringify({engine, affected: summary.affected, evidence,
      detectMs: summary.duration_ms, rerunMs: fixed.duration_ms}));
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
}
