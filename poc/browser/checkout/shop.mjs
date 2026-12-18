import { execFile } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { promisify } from 'node:util';
import assert from 'node:assert/strict';
import { launch, serve } from '../server.mjs';

const exec = promisify(execFile);
const src = Object.fromEntries(readdirSync('checkout/src').sort().map(file =>
  [file, readFileSync(`checkout/src/${file}`, 'utf8')]));
export const files = Object.keys(src);

// This fixture uses one class per file and single-line integer constants only.
function referencedConstants(method, lines) {
  const refs = new Set([...method.matchAll(/\bself::(\w+)/g)].map(m => m[1]));
  return lines.filter(line => {
    const declaration = line.match(/^\s*(?:private |protected |public )?const (\w+) = \d+;$/);
    return declaration && refs.has(declaration[1]);
  });
}

async function estimate(browser, origin, {input}, headers) {
  const context = await browser.newContext({serviceWorkers: 'block'});
  try {
    const [sku, quantity, zone, code] = input;
    const page = await context.newPage();
    const network = [];
    page.setDefaultTimeout(5000);
    page.on('response', res => network.push([new URL(res.url()).pathname, res.status()]));
    if (headers) {
      // Only the Livewire update runs the quote logic. No tags on asset loads.
      await page.route(origin + '/livewire/update', async route => {
        const req = route.request();
        const extra = await headers();
        await route.continue({headers: {...req.headers(), ...extra}});
      });
    }
    const response = await page.goto(origin + '/checkout');
    if (!response.ok()) throw Error(`Checkout HTTP ${response.status()}: ${(await page.locator('body').innerText()).slice(0,200)}`);
    await page.waitForFunction(() => window.Livewire?.all().length === 1);
    await page.getByLabel('Product').selectOption(sku);
    await page.getByLabel('Quantity').fill(String(quantity));
    await page.getByLabel('Delivery').selectOption(zone);
    await page.getByLabel('Coupon').fill(code);
    await page.getByRole('button', {name:'Estimate'}).click();
    const actual = await page.locator('output').innerText();
    const snapshot = await page.locator('main').ariaSnapshot();
    assert.equal(network.filter(([path,status]) => path === '/livewire/update' && status === 200).length, 1);
    return {actual, network, snapshot};
  } finally {
    await context.close();
  }
}

async function instrumented(cwd, browser, origin, scenario, names) {
  const path = join(cwd, 'quote.sock');
  const server = createServer();
  server.listen(path);
  await once(server, 'listening');
  let socket;
  try {
    const connected = once(server, 'connection');
    const task = exec('ptest', ['run', '--coverage', '--format', 'jsonl'], {
      cwd, timeout: 20000, env: {...process.env, QUOTE_SOCKET: path, EXPECTED_QUOTE: scenario.expected},
    }).catch(e => {
      if (e.code !== 1) throw e;
      return e;
    });
    [socket] = await Promise.race([connected, task.then(p => { throw Error(p.stdout + p.stderr); })]);
    const lines = createInterface({input: socket})[Symbol.asyncIterator]();
    const observation = await estimate(browser, origin, scenario, async () => {
      socket.write('{"request":true}\n');
      const {value} = await lines.next();
      return JSON.parse(value);
    });
    socket.end(JSON.stringify(observation) + '\n');
    const {stdout} = await task;
    const events = stdout.trim().split('\n').map(line => JSON.parse(line));
    const summary = events.pop();
    assert.equal(summary.total, 1, stdout);
    assert.equal(summary.failed, Number(observation.actual !== scenario.expected), stdout);
    assert.ok(summary.coverage.lines_covered > 0, stdout);
    // ptest omits completely covered files. This fixture has executable lines in every file.
    const uncovered = events.filter(e => e.type === 'file' && e.lines_covered === 0).map(e => basename(e.path));
    const executed = names.filter(file => !uncovered.includes(file));
    return {...observation, executed};
  } finally {
    socket?.destroy();
    server.close();
  }
}

export async function shop({bundle = false, extend} = {}) {
  const sources = {...src};
  if (bundle) {
    for (const file of readdirSync('checkout/evidence/src')) {
      sources[file] = readFileSync(`checkout/evidence/src/${file}`, 'utf8');
    }
    sources['Coupons.php'] = sources['Coupons.php'].replace('default => 0,',
      "'STACK' => Bundle::discount($subtotal),\n            default => 0,");
  }
  extend?.(sources);
  const names = Object.keys(sources).sort();
  const cwd = mkdtempSync(join(tmpdir(), 'ptest-shop-'));
  let instance, plain, traced;
  const close = async () => {
    plain?.close();
    traced?.close();
    await instance?.close();
    rmSync(cwd, {recursive: true, force: true});
  };
  try {
    for (const entry of ['src','resources','tests','router.php']) {
      cpSync(`checkout/${entry}`, join(cwd,entry), {recursive:true});
    }
    const reset = () => {
      for (const file of names) writeFileSync(join(cwd,'src',file), sources[file]);
    };
    reset();
    for (const file of ['ptest.toml','ptest.so']) cpSync(file, join(cwd,file));
    symlinkSync(resolve('livewire/vendor'), join(cwd,'vendor'));
    for (const dir of ['bootstrap/cache','storage/framework/views','storage/framework/sessions']) {
      mkdirSync(join(cwd,dir), {recursive:true});
    }
    const env = {...process.env, APP_KEY:'base64:' + randomBytes(32).toString('base64'),
      SESSION_DRIVER:'file', CACHE_STORE:'array', LOG_CHANNEL:'single'};
    instance = await launch();
    // Tests replace and re-read a PHP file faster than OPcache revalidates it.
    const phpArgs = ['-d', 'opcache.enable=0'];
    plain = await serve(false, 'router.php', env, cwd, phpArgs);
    traced = await serve(true, 'router.php', env, cwd, phpArgs);
    return {
      close,
      reset, files: names,
      read(file) {
        assert.ok(names.includes(file));
        return readFileSync(join(cwd,'src',file), 'utf8');
      },
      replace(file, from, to) {
        const parts = this.read(file).split(from);
        assert.equal(parts.length, 2);
        writeFileSync(join(cwd,'src',file), parts.join(to));
      },
      async run(mode, scenario) {
        if (mode === 'playwright') return estimate(instance.browser, plain.url, scenario);
        const result = await instrumented(cwd, instance.browser, traced.url, scenario, names);
        if (mode === 'ptest') return result;
        assert.ok(['locations', 'source', 'constants'].includes(mode));
        const {stdout} = await exec(resolve('../../target/debug/examples/quote_hits'), [], {cwd});
        const functions = JSON.parse(stdout);
        assert.deepEqual([...new Set(functions.map(f => f.file))].sort(), result.executed);
        if (mode === 'source' || mode === 'constants') {
          for (const fn of functions) {
            const lines = this.read(fn.file).split('\n');
            fn.source = lines.slice(fn.first - 1, fn.last).join('\n');
            if (mode === 'constants') {
              const constants = referencedConstants(fn.source, lines);
              if (constants.length) fn.constants = constants;
            }
          }
        }
        const {executed, ...observation} = result;
        return {...observation, functions};
      },
    };
  } catch (error) {
    await close();
    throw error;
  }
}
