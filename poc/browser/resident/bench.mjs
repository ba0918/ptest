import assert from 'node:assert/strict';
import { project } from './project.mjs';

const count = Number(process.argv[2] ?? 30);
const engines = ['pw','pw-lightpanda-resources','pw-obscura'];
for (const engine of engines) {
  const app = await project();
  try {
    const samples = {cold: [], resident: []};
    for (const mode of Object.keys(samples)) {
      for (let i = 0; i <= count; i++) {
        const result = await app.run(engine, ['--filter','save'], {cold: mode === 'cold', name: `Alice${i}`});
        assert.equal(result.summary.passed, 1, JSON.stringify(result.failure));
        if (i) samples[mode].push(Math.round(result.ms * 10) / 10);
      }
      const sorted = samples[mode].toSorted((a,b) => a-b);
      const pct = p => sorted[Math.ceil(p * count)-1];
      console.log(JSON.stringify({engine, mode, p50: pct(.5), p95: pct(.95), ms: samples[mode]}));
    }
  } finally {
    await app.close();
  }
}
