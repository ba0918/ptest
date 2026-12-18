import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { resolve } from 'node:path';
import { chromium } from 'playwright-core';

export const chrome = process.env.CHROME || chromium.executablePath();

export async function launch(engine = 'pw', env = process.env) {
  if (engine === 'pw') {
    const browser = await chromium.launch({executablePath: chrome, env});
    return {browser, close: () => browser.close()};
  }
  const resources = engine === 'pw-lightpanda-resources' ? ['stylesheet', 'iframe'] : [];
  const binary = resources.length ? 'lightpanda' : engine.slice(3);
  if (!['pw-lightpanda', 'pw-obscura', 'pw-lightpanda-resources'].includes(engine)) throw Error(engine);
  const child = spawn(resolve(binary), ['serve', '--port', '0',
    ...resources.flatMap(name => ['--load-resources', name]),
    ...(engine === 'pw-obscura' ? ['-v'] : [])], {
    env: {...env, LIGHTPANDA_DISABLE_TELEMETRY: 'true', OBSCURA_ALLOW_PRIVATE_NETWORK: '1'},
    stdio: ['ignore','pipe','pipe'],
  });
  try {
    const address = await new Promise((ok, fail) => {
      const timer = setTimeout(() => fail(Error('No CDP address')), 5000);
      child.once('error', fail);
      child.once('exit', () => { clearTimeout(timer); fail(Error('CDP server exited')); });
      for (const pipe of [child.stdout, child.stderr]) {
        pipe.on('data', chunk => {
          const match = chunk.toString().match(/127\.0\.0\.1:\d+/);
          if (match) { clearTimeout(timer); ok(match[0]); }
        });
      }
    });
    const browser = await chromium.connectOverCDP(`http://${address}`, {timeout: 5000});
    return {browser, close: () => browser.close().finally(() => child.kill())};
  } catch (error) {
    child.kill();
    throw error;
  }
}

export async function serve(instrument = false, router = 'src/router.php', env = process.env, cwd = process.cwd(), phpArgs = []) {
  const args = instrument ? ['-d', `extension=${resolve(cwd, 'ptest.so')}`,
    '-d', `ptest.share=${resolve(cwd, '.ptest/share/web')}`] : [];
  const php = spawn('php', [...phpArgs, ...args, '-S', '127.0.0.1:0', router],
    {env, cwd, stdio: ['ignore', 'ignore', 'pipe']});
  try {
    const [line] = await once(php.stderr, 'data');
    php.stderr.resume();
    const url = line.toString().match(/http:\/\/127\.0\.0\.1:\d+/)?.[0];
    if (!url) throw Error(line.toString());
    return {url, close: () => php.kill()};
  } catch (error) {
    php.kill();
    throw error;
  }
}
