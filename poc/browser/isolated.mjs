import { launch, serve } from './server.mjs';

// Reuse the browser, but require a clean context on the same origin for each test.
async function exercise(browser, url, i) {
  const context = await browser.newContext();
  try {
    const page = await context.newPage();
    page.setDefaultTimeout(2000);
    await page.goto(url);
    const previous = await page.evaluate(() => {
      const seen = [document.cookie, localStorage.getItem('test')];
      document.cookie = 'user=Alice';
      localStorage.setItem('test', 'yes');
      if (!document.cookie || !localStorage.getItem('test')) throw Error('storage unavailable');
      return seen;
    });
    if (previous[0] !== '' || previous[1] !== null) throw Error(`state leaked: ${previous}`);
    const name = `Alice${i}`;
    await page.getByLabel('Name').fill(name);
    await page.getByRole('button', {name: 'Save'}).click();
    const text = await page.locator('#done').innerText();
    if (text !== `saved:${name}` || page.url() !== url + '/saved') throw Error(text);
  } finally {
    await context.close();
  }
}

for (const engine of ['pw','pw-lightpanda','pw-obscura']) {
  const server = await serve();
  const times = [];
  let instance;
  try {
    instance = await launch(engine);
    for (let i = 0; i < 100; i++) {
      const start = performance.now();
      await exercise(instance.browser, server.url, i);
      times.push(performance.now() - start);
    }
    times.sort((a,b) => a-b);
    console.log(JSON.stringify({engine, ok: times.length, p50: times[49], p95: times[94]}));
  } catch (e) {
    console.log(JSON.stringify({engine, ok: times.length, error: e.message.slice(0, 200)}));
    process.exitCode = 1;
  } finally {
    server.close();
    await instance?.close();
  }
}
