import { fixture } from './fixture.mjs';
import { launch } from './server.mjs';

// Compare what the browser exposes before Playwright tries to click.
const server = await fixture();
try {
  for (const engine of ['pw','pw-lightpanda','pw-lightpanda-resources','pw-obscura']) {
    const instance = await launch(engine);
    try {
      const page = await instance.browser.newPage();
      page.setDefaultTimeout(2000);
      for (const name of ['pseudoOverlay', 'externalBlock', 'externalHidden', 'frame', 'dialog']) {
        for (const variant of ['good', 'bad']) {
          const requests = [];
          const dialogs = [];
          const request = req => requests.push(new URL(req.url()).pathname);
          const accept = dialog => {
            dialogs.push(dialog.type());
            dialog.accept().catch(e => dialogs.push(e.message.split('\n')[0]));
          };
          page.on('request', request);
          page.on('dialog', accept);
          try {
            await page.goto(`${server.url}/${name}?variant=${variant}`);
            const details = await page.evaluate(() => {
              const button = document.querySelector('button');
              if (!button) return {frames: window.frames.length};
              const r = button.getBoundingClientRect();
              const top = document.elementFromPoint(r.x + r.width/2, r.y + r.height/2);
              return {
                hit: top?.tagName, pseudo: getComputedStyle(document.body,'::after').position,
                display: getComputedStyle(button).display, pointer: getComputedStyle(button).pointerEvents,
              };
            });
            if (name === 'dialog') {
              await page.locator('button').click();
              details.text = await page.locator('#out').innerText();
              details.dialogs = dialogs;
            }
            console.log(JSON.stringify({engine, name, variant, requests, details}));
          } finally {
            page.off('request', request);
            page.off('dialog', accept);
          }
        }
      }
    } finally {
      await instance.close();
    }
  }
} finally {
  server.close();
}
