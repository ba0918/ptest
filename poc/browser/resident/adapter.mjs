import { createServer } from 'node:net';
import { createInterface } from 'node:readline';
import { once } from 'node:events';
import { launch } from '../server.mjs';

async function session(socket, browser, origin) {
  const input = createInterface({input: socket})[Symbol.asyncIterator]();
  const send = obj => socket.write(JSON.stringify(obj) + '\n');
  const context = await browser.newContext({serviceWorkers: 'block'});
  const network = [], errors = [];
  let step, problem, receivedBytes;
  try {
    const page = await context.newPage();
    page.setDefaultTimeout(1200);
    page.on('response', r => {
      const path = new URL(r.url()).pathname;
      network.push([path, r.status()]);
      const bytes = r.headers()['x-poc-received-bytes'];
      if (path === '/api' && bytes !== undefined) receivedBytes = Number(bytes);
    });
    page.on('pageerror', e => errors.push(e.message.slice(0, 150)));
    // This two-route fixture issues one request at a time and never redirects.
    await page.route('**/*', async route => {
      const req = route.request();
      const url = new URL(req.url());
      if (url.origin !== origin || !['/', '/api'].includes(url.pathname)) return route.abort();
      send({request: url.pathname});
      const reply = await input.next();
      if (reply.done) return route.abort();
      return route.continue({headers: {...req.headers(), ...JSON.parse(reply.value)}});
    });
    const actions = {
      visit: async path => {
        if (path !== '/') throw Error('Only the fixture root is supported');
        await page.goto(origin);
      },
      fill: (label, value) => page.getByLabel(label, {exact: true}).fill(value),
      click: name => page.getByRole('button', {name, exact: true}).click(),
      text: selector => page.locator(selector).innerText(),
      path: () => new URL(page.url()).pathname,
      diagnose: async () => ({step, problem, network, errors, receivedBytes, path: new URL(page.url()).pathname,
        snapshot: (await page.locator('body').ariaSnapshot().catch(() => '')).slice(0, 1200)}),
    };
    for await (const line of input) {
      const [op, ...args] = JSON.parse(line);
      if (op === 'close') break;
      if (op !== 'diagnose') step = op;
      try {
        if (!Object.hasOwn(actions, op)) throw Error('Unknown browser action');
        send({value: await actions[op](...args)});
      } catch (error) {
        problem = error.message.split('\n').find(s => s.includes('intercepts pointer events'))?.trim();
        send({error: error.message.split('\n')[0]});
      }
    }
  } finally {
    await context.close();
    socket.end('{}\n');
  }
}

export async function adapter(engine, origin, path) {
  const instance = await launch(engine);
  const server = createServer(socket => {
    socket.on('error', () => socket.destroy());
    session(socket, instance.browser, origin).catch(e => socket.end(JSON.stringify({error: e.message}) + '\n'));
  });
  try {
    server.listen(path);
    await once(server, 'listening');
    return {path, async close() {
      server.close();
      await instance.close();
    }};
  } catch (error) {
    await instance.close();
    throw error;
  }
}
