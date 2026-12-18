import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { resolve } from 'node:path';
import { chrome, launch, serve } from './server.mjs';

const exec = promisify(execFile);
const count = Number(process.argv[2] || 100);
const engines = process.argv.slice(3);
const timeout = 1500;
const now = () => performance.now();
const round = n => Math.round(n * 10) / 10;
const result = `location.pathname + ':' + document.querySelector('#done').textContent`;
const state = `document.cookie + ':' + localStorage.getItem('test')`;

async function driver(engine, id) {
  const env = {...process.env, PTEST_BENCH: id, LIGHTPANDA_DISABLE_TELEMETRY: 'true',
    OBSCURA_ALLOW_PRIVATE_NETWORK: '1', AGENT_BROWSER_DEFAULT_TIMEOUT: String(timeout)};
  for (const key of Object.keys(env)) if (/^(no|https?|all)_proxy$/i.test(key)) delete env[key];
  if (engine.startsWith('pw')) {
    const {browser, close} = await launch(engine, env);
    const page = await browser.newPage().catch(async e => { await close(); throw e; });
    page.setDefaultTimeout(timeout);
    const actions = {
      open: url => page.goto(url),
      fill: (selector, value) => page.fill(selector, value),
      click: selector => page.click(selector),
      wait: selector => page.waitForSelector(selector),
      eval: expr => page.evaluate(expr),
      snapshot: () => page.locator('body').ariaSnapshot(),
    };
    return {close, async run(...steps) {
      let value;
      for (const [action, ...args] of steps) value = await actions[action](...args);
      return value;
    }};
  }
  const cli = (...args) => exec('node_modules/.bin/agent-browser', ['--session', id,
    '--engine', engine, '--executable-path', engine === 'chrome' ? chrome : resolve(engine),
    ...args], {env, timeout: 10000});
  return {close: () => cli('close'), async run(...steps) {
    const task = cli('batch', '--json', '--bail');
    task.child.stdin.end(JSON.stringify(steps));
    const {stdout} = await task.catch(e => {if (!e.stdout) throw e; return e});
    const row = JSON.parse(stdout).at(-1);
    if (!row.success) throw Error(row.error);
    return row.result.result ?? row.result.snapshot ?? row.result.url;
  }};
}

async function checks(run, url) {
  const check = async (...steps) => {
    try { return await run(...steps); }
    catch (e) { return {error: e.message.slice(0, 130)}; }
  };
  const open = ['open', url];
  const login = await check(open, ['fill', '#name', 'Alice'], ['click', '#login'],
    ['wait', '#done'], ['eval', result]);
  const storage = await check(open, ['eval', `localStorage.setItem('test','yes')`],
    open, ['eval', state]);
  const snapshot = await check(['snapshot']);
  const blocked = await check(['open', url + '/blocked'], ['click', '#save']);
  const clicked = await check(['eval', 'Boolean(window.clicked)']);
  return {login, storage, snapshot, blocked, clicked};
}

async function bench(engine, workers) {
  const server = await serve();
  const pool = [];
  const times = [], cold = [], errors = {};
  const flow = run => run(['open', server.url], ['fill', '#name', 'Alice'],
    ['click', '#save'], ['wait', '#done'], ['eval', result]);
  const verify = async run => {
    const value = await flow(run);
    if (value !== '/saved:saved:Alice') throw Error(`unexpected: ${value}`);
  };
  try {
    const launched = await Promise.allSettled(Array.from({length: workers}, async (_, i) => {
      const start = now();
      const d = await driver(engine, `bp${process.pid}w${i}`);
      pool.push(d);
      await verify(d.run);
      cold.push(round(now() - start));
    }));
    const failed = launched.find(x => x.status === 'rejected');
    if (failed) throw failed.reason;
    const start = now();
    await Promise.all(pool.map(async ({run}, i) => {
      for (let n = i; n < count; n += workers) {
        const t = now();
        try { await verify(run); times.push(now() - t); }
        catch (e) {
          const key = e.message.slice(0, 120);
          errors[key] = (errors[key] || 0) + 1;
        }
      }
    }));
    const elapsed = now() - start;
    times.sort((a,b) => a-b);
    const pct = p => round(times[Math.ceil(times.length * p) - 1]);
    const memory = await exec('python3', ['memory.py', `bp${process.pid}w`, String(process.pid)]);
    const summary = {engine, workers, cold, ok: times.length, errors, p50: pct(.5), p95: pct(.95),
      perSecond: round(times.length * 1000 / elapsed), ...JSON.parse(memory.stdout)};
    if (workers === 1) summary.checks = await checks(pool[0].run, server.url);
    console.log(JSON.stringify(summary));
    return true;
  } catch (e) {
    console.log(JSON.stringify({engine, workers, error: e.message.slice(0, 400)}));
    return false;
  } finally {
    await Promise.allSettled(pool.map(d => d.close()));
    server.close();
  }
}

for (const engine of engines.length ? engines : ['pw','chrome','lightpanda','obscura']) {
  for (const workers of count < 8 ? [1] : [1,4,8]) {
    if (!await bench(engine, workers)) break;
  }
}
