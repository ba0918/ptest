import { mkdirSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { launch, serve } from './server.mjs';
import { fixture } from './fixture.mjs';

async function click(page) {
  await page.locator('button').click();
  return page.locator('#out').innerText();
}

async function event(page, name, action) {
  const [value] = await Promise.all([page.waitForEvent(name), action()]);
  return value;
}

// The same expectations and actions apply to both variants, on all engines.
const scenarios = {
  react: click,
  vue: click,
  livewire: async p => {
    await p.waitForFunction(() => window.Livewire?.all().length === 1);
    await p.locator('button').click();
    await p.waitForFunction(() => document.querySelector('#out')?.textContent !== 'pending');
    return p.locator('#out').innerText();
  },
  overlay: click,
  scroll: click,
  pointer: click,
  pseudoOverlay: click,
  validation: click,
  shadow: click,
  frame: async p => {
    const frame = p.frameLocator('iframe');
    await frame.locator('button').click();
    return frame.locator('#out').innerText();
  },
  stylesheet: async p => p.locator('#out').innerText(),
  externalBlock: click,
  externalHidden: async p => await p.locator('button').isVisible() ? 'OK' : 'hidden',
  responsive: async p => await p.locator('#out').isVisible() ? 'OK' : 'hidden',
  keyboard: async p => {
    await p.locator('input').focus();
    await p.keyboard.press('Tab');
    await p.keyboard.press('Enter');
    return p.locator('#out').innerText();
  },
  select: async p => {
    await p.locator('select').selectOption({label: 'Japan'});
    return p.locator('#out').innerText();
  },
  upload: async p => {
    await p.locator('input').setInputFiles({name: 'a.txt', mimeType: 'text/plain', buffer: Buffer.from('OK')});
    return p.locator('#done').innerText();
  },
  download: async p => {
    const file = await event(p, 'download', () => p.locator('a').click());
    const stream = await file.createReadStream();
    const chunks = [];
    for await (const chunk of stream) chunks.push(chunk);
    return Buffer.concat(chunks).toString();
  },
  dialog: async p => {
    p.once('dialog', d => d.accept().catch(() => {}));
    return click(p);
  },
  popup: async p => {
    const tab = await event(p, 'popup', () => p.locator('a').click());
    return tab.locator('#out').innerText();
  },
  websocket: p => p.locator('#done').innerText(),
  sse: p => p.locator('#done').innerText(),
  async: p => p.locator('#done').innerText(),
  http: async (p, log) => {
    await p.locator('#done').waitFor();
    return log.status === 200 ? 'OK' : `HTTP ${log.status}`;
  },
  exception: async (p, log) => {
    await p.locator('#done').waitFor();
    return log.errors.length ? 'JS error' : 'OK';
  },
};

async function probe(browser, url, name, variant) {
  const context = await browser.newContext({viewport: {width: 800, height: 600}});
  const log = {errors: []};
  let stage = 'load';
  try {
    const page = await context.newPage();
    page.setDefaultTimeout(2000);
    page.on('pageerror', e => log.errors.push(e.message.slice(0, 100)));
    page.on('response', r => {
      if (new URL(r.url()).pathname === '/api') log.status = r.status();
    });
    await page.goto(`${url}/${name === 'livewire' ? 'livewire-test' : name}?variant=${variant}`);
    if (await page.locator('body').getAttribute('data-case') !== `${name}-${variant}`) {
      throw Error('wrong fixture');
    }
    stage = 'action';
    const actual = await scenarios[name](page, log);
    return {pass: actual === 'OK', actual, ...log};
  } catch (e) {
    return {pass: false, stage, error: e.message.split('\n')[0].replaceAll(url, '<origin>'), ...log};
  } finally {
    await context.close();
  }
}

const repeats = Number(process.argv[2] ?? 3);
const names = process.argv.slice(3);
for (const path of ['bootstrap/cache', 'storage/framework/views', 'storage/framework/sessions']) {
  mkdirSync(`livewire/${path}`, {recursive: true});
}
const livewire = await serve(false, 'livewire/router.php', {
  ...process.env, APP_KEY: `base64:${randomBytes(32).toString('base64')}`,
  SESSION_DRIVER: 'file', CACHE_STORE: 'array', LOG_CHANNEL: 'single',
});
const server = await fixture();
try {
  for (const engine of ['pw', 'pw-lightpanda', 'pw-lightpanda-resources', 'pw-obscura']) {
    const instance = await launch(engine);
    try {
      for (let trial = 1; trial <= repeats; trial++) {
        for (const name of names.length ? names : Object.keys(scenarios)) {
          const pair = {};
          for (const variant of trial % 2 ? ['good','bad'] : ['bad','good']) {
            const url = name === 'livewire' ? livewire.url : server.url;
            pair[variant] = await probe(instance.browser, url, name, variant);
          }
          const {good, bad} = pair;
          const verdict = !good.pass ? 'false-alarm' : bad.pass ? 'miss'
            : bad.stage === 'load' ? 'inconclusive' : bad.error ? 'operation-failed' : 'detected';
          console.log(JSON.stringify({engine, trial, name, verdict, good, bad}));
          if (engine === 'pw' && !['detected','operation-failed'].includes(verdict)) process.exitCode = 1;
        }
      }
    } finally {
      await instance.close();
    }
  }
} finally {
  server.close();
  livewire.close();
}
