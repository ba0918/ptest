import { createInterface } from 'node:readline';
import { launch, serve } from './server.mjs';

const {browser, close} = await launch(process.env.POC_ENGINE);
const input = createInterface({input: process.stdin});
const lines = input[Symbol.asyncIterator]();
const network = [];
let server;
try {
  server = await serve(true);
  const page = await browser.newPage({serviceWorkers: 'block'});
  page.setDefaultTimeout(2500);
  page.on('response', r => network.push([new URL(r.url()).pathname, r.status()]));
  // This fixture only issues sequential, same-origin requests with no redirects.
  await page.route('**/*', async route => {
    const req = route.request();
    const url = new URL(req.url());
    if (url.origin !== server.url || !['/', '/api'].includes(url.pathname)) return route.abort();
    console.log(JSON.stringify({request: url.pathname}));
    const headers = JSON.parse((await lines.next()).value);
    await route.continue({headers: {...req.headers(), ...headers}});
  });
  await page.goto(server.url);
  let actual = await page.locator('h1').innerText();
  if (process.argv[2] === 'save') {
    await page.getByLabel('Name').fill('Alice');
    await page.getByRole('button', {name: 'Save'}).click();
    actual = await page.locator('#done').innerText();
  }
  console.log(JSON.stringify({actual, path: new URL(page.url()).pathname, network,
    snapshot: await page.locator('body').ariaSnapshot()}));
} catch (error) {
  console.log(JSON.stringify({actual: null, network, error: error.message}));
} finally {
  input.close();
  server?.close();
  await close();
}
