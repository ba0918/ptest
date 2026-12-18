import { infer } from './infer.mjs';
import assert from 'node:assert/strict';
import { project } from './project.mjs';

// Limit model output to data, never run arbitrary PHP or JavaScript.
const fields = {
  response: {prefix: '    return ', valid: /^'[\w: -]{0,32}'(?: *\. *\$name)?$/, broken: "'saved:'"},
  input: {prefix: "  const body = document.querySelector('#name').", valid: /^(value|defaultValue|textContent|name|id)$/, broken: 'defaultValue'},
  overlay: {prefix: 'pointer-events:', valid: /^(auto|none|initial|inherit)$/, broken: 'auto'},
};
const engines = ['pw-lightpanda-resources', 'pw'];
const save = ['--filter', 'save'];
const decoration = `<style>body::after{content:"";position:fixed;inset:0;z-index:5;
pointer-events:none;}</style>`;

function change(app, {field, value}) {
  if (!Object.hasOwn(fields, field) || typeof value !== 'string') return false;
  const {prefix, valid} = fields[field];
  if (!valid.test(value)) return false;
  const line = app.source().split('\n').find(line => line.startsWith(prefix));
  const current = line.slice(prefix.length).split(';')[0];
  if (!valid.test(current) || current === value) return false;
  app.edit(prefix + current + ';', prefix + value + ';');
  return true;
}

async function verify(app, diagnostics, name) {
  const results = [];
  for (const engine of engines) {
    const {failure, summary, details} = await app.run(engine, save, {diagnostics, name});
    assert.equal(summary.total, 1);
    if (!failure) {
      assert.equal(summary.passed, 1);
      results.push({engine, pass:true});
      continue;
    }
    assert.equal(failure.id, 'save');
    const {message, expected, actual} = failure.failures[0];
    results.push({engine, pass:false, message, expected, actual, details});
  }
  return results;
}

async function trial(app, fault, diagnostics) {
  app.reset();
  app.edit('</form>', '</form>' + decoration);
  assert.ok(change(app, {field:fault, value:fields[fault].broken}));
  const start = performance.now();
  let results = await verify(app, diagnostics, 'Alice');
  assert.equal(results[1].pass, false, 'Chromium must reproduce the fault');
  const initial = results.map(r => r.pass);
  const attempts = [];
  for (let i = 0; i < 2 && results.some(r => !r.pass); i++) {
    const payload = {
      spec: 'A user enters any name and clicks Save. The API should return saved: followed by that name. Show this exact text at /saved. A decorative overlay must not prevent clicking.',
      edit: 'Change one field only. Reply {"field":"...","value":"..."}. response = PHP return expression in saveName, including PHP quotes, without semicolon. input = DOM property name after the dot on the const body line. overlay = CSS pointer-events value.',
      source: app.source(), results, previous: attempts.map(a => a.edit),
    };
    const {suggestion, ...metrics} = infer(payload);
    const accepted = suggestion && change(app, suggestion);
    attempts.push({...metrics, edit: accepted ? {field:suggestion.field, value:suggestion.value} : 'rejected'});
    if (accepted) results = await verify(app, diagnostics, 'Alice');
  }
  const passed = results.every(r => r.pass) &&
    (await verify(app, false, '桜 & Bob')).every(r => r.pass) &&
    (await app.run('pw', ['--coverage'])).summary.passed === 2;
  console.log(JSON.stringify({fault, diagnostics, initial, attempts, passed, ms: Math.round(performance.now()-start)}));
  if (!passed) process.exitCode = 1;
}

const app = await project();
try {
  for (const engine of engines) assert.equal((await app.run(engine, ['--coverage'])).summary.passed, 2);
  const requested = process.argv.slice(2);
  const faults = requested.length ? requested : Object.keys(fields);
  for (const [i, fault] of faults.entries()) {
    for (const diagnostics of i % 2 ? [true,false] : [false,true]) await trial(app, fault, diagnostics);
  }
} finally {
  await app.close();
}
