// Captures the samples and the product at 1440x900 and compares them pixel by pixel.
// node shoot.mjs <evidence dir> <sample dir> <JSON: {state: product URL}>
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const require = createRequire(path.join(process.env.NODE_PATH, 'x.js'));
const { chromium } = require('playwright-core');
const [out, sample, urls] = [process.argv[2], process.argv[3], JSON.parse(process.argv[4])];
const size = { width: 1440, height: 900 };

// What the sample shows as selected, by the selector of the same thing in the product.
const select = {
  'file-mutants-on': '.note.mu:has-text("$total > 976→$total >= 976")',
  'file-mutants-off': '#L22',
  'file-line-selected': '#L48',
  'file-stale': '.note.br:has-text("ternary")',
};

const browser = await chromium.launch({ executablePath: process.env.CHROME || undefined });
const blank = await (await browser.newContext()).newPage();

async function diff(expected, actual) {
  const urls = [expected, actual].map(b => 'data:image/png;base64,' + b.toString('base64'));
  const result = await blank.evaluate(async urls => {
    const [a, b] = await Promise.all(urls.map(async url => {
      const image = new Image(); image.src = url; await image.decode();
      const canvas = document.createElement('canvas'); canvas.width = image.width; canvas.height = image.height;
      const context = canvas.getContext('2d'); context.drawImage(image, 0, 0);
      return { canvas, context, data: context.getImageData(0, 0, image.width, image.height) };
    }));
    if (a.data.width !== b.data.width || a.data.height !== b.data.height) return { sizes: true };
    let count = 0, largest = 0; const rows = new Map();
    for (let i = 0; i < a.data.data.length; i += 4) {
      const d = Math.max(...[0, 1, 2].map(k => Math.abs(a.data.data[i + k] - b.data.data[i + k])));
      const grey = 255 - (255 - (b.data.data[i] + b.data.data[i + 1] + b.data.data[i + 2]) / 3) * .25;
      if (d) {
        count++; largest = Math.max(largest, d);
        const x = i / 4 % a.data.width, band = Math.floor(i / 4 / a.data.width / 20) * 20;
        const r = rows.get(band) ?? [x, x, 0]; rows.set(band, [Math.min(r[0], x), Math.max(r[1], x), r[2] + 1]);
      }
      a.data.data.set(d ? [255, 0, 0, 255] : [grey, grey, grey, 255], i);
    }
    a.context.putImageData(a.data, 0, 0);
    return { count, largest, rows: [...rows], png: a.canvas.toDataURL('image/png').split(',')[1] };
  }, urls);
  return result;
}

const save = (name, bytes) => { fs.mkdirSync(path.dirname(name), { recursive: true }); fs.writeFileSync(name, bytes); };
const lines = [`Chromium ${browser.version()}, 1440x900. Counts are pixels with any difference; bands are 20 pixels high.`];
const describe = r => r.sizes ? 'different size' : !r.count ? 'identical' :
  `${r.count} pixels differ (largest channel difference ${r.largest})` + r.rows.map(([y, [a, b, n]]) => `\n    y ${y}-${y + 19}: x ${a}-${b}, ${n} pixels`).join('');

for (const theme of ['dark', 'light']) {
  const context = await browser.newContext({ viewport: size, colorScheme: theme });
  // the sample always opens dark unless it remembers; the product follows the system setting
  await context.addInitScript(t => { if (location.protocol === 'file:') try { localStorage.theme = t } catch {} }, theme);
  const page = await context.newPage();
  for (const [name, url] of Object.entries(urls)) {
    const file = path.join(theme === 'light' ? 'light' : '.', name + '.png');
    await page.goto(pathToFileURL(path.join(sample, name + '.html')).href);
    await page.evaluate(t => { document.documentElement.dataset.theme = t }, theme);
    await page.waitForTimeout(200);
    const again = await page.screenshot();
    let baseline = fs.readFileSync(path.join(sample, file));
    const rendered = await diff(baseline, again);
    lines.push(`\n${theme} ${name}`, `  sample rendered again vs approved image: ${describe(rendered)}`);
    if (rendered.sizes || rendered.count) { save(path.join(out, 'baseline', file), again); baseline = again; }
    if (!url) continue;
    await page.goto(url);
    if (name === 'file-mutants-off') await page.click('.toggle');
    if (select[name]) {
      await page.locator(select[name]).first().click();
      await page.waitForSelector('.detail h2');
      await page.mouse.move(700, 60);
      await page.evaluate(() => {
        document.activeElement?.blur();
        const s = document.querySelector('.code .sel');
        scrollTo(0, 0);
        if (s && s.getBoundingClientRect().bottom > innerHeight - 60) scrollTo(0, 1e6);
      });
    }
    await page.waitForTimeout(200);
    const product = await page.screenshot();
    save(path.join(out, file), product);
    const compared = await diff(baseline, product);
    lines.push(`  product vs baseline: ${describe(compared)}`);
    if (compared.png) save(path.join(out, 'diff', file), Buffer.from(compared.png, 'base64'));
    if (name === 'file-mutants-off') await page.click('.toggle');
  }
  await context.close();
}
await browser.close();
save(path.join(out, 'differences.txt'), lines.join('\n') + '\n');
console.log(lines.join('\n'));
