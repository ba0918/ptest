import { execFile } from 'node:child_process';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { promisify } from 'node:util';
import { serve } from '../server.mjs';
import { adapter } from './adapter.mjs';

const exec = promisify(execFile);
export async function project({measureBody = false} = {}) {
  const cwd = mkdtempSync(resolve(tmpdir(), 'ptest-browser-'));
  const path = `${cwd}/src/router.php`;
  const workers = new Map();
  let server;
  const close = async () => {
    server?.close();
    await Promise.all([...workers.values()].map(w => w.close()));
    rmSync(cwd, {recursive:true, force:true});
  };
  try {
    for (const file of ['ptest.toml','ptest.so','src','resident/tests','resident/Page.php']) {
      cpSync(file, `${cwd}/${file.replace('resident/', '')}`, {recursive: true});
    }
    const source = readFileSync(path, 'utf8');
    const original = measureBody ? source.replace("echo saveName(file_get_contents('php://input'));",
      `$input = file_get_contents('php://input');
    header('X-Poc-Received-Bytes: '.strlen($input));
    echo saveName($input);`) : source;
    writeFileSync(path, original);
    server = await serve(true, 'src/router.php', process.env, cwd);
    return {
      close,
      reset: () => writeFileSync(path, original),
      source: () => readFileSync(path, 'utf8'),
      edit(from, to) {
        const parts = this.source().split(from);
        if (parts.length !== 2) throw Error('Edit needs a unique match');
        writeFileSync(path, parts.join(to));
      },
      async run(engine, args, {name = 'Alice', diagnostics = true, cold = false} = {}) {
        const start = performance.now();
        const worker = workers.get(engine) ?? await adapter(engine, server.url, `${cwd}/${engine}.sock`);
        workers.set(engine, worker);
        const env = {...process.env, POC_SOCKET: worker.path, POC_NAME: name, POC_DIAGNOSTICS: diagnostics ? '1' : '0'};
        const {stdout} = await exec('ptest', ['run','--format','jsonl', ...args],
          {cwd, env, timeout: 20000}).catch(e => {
          if (e.code !== 1) throw e;
          return e;
        });
        if (cold) {
          await worker.close();
          workers.delete(engine);
        }
        const ms = performance.now() - start;
        const events = stdout.trim().split('\n').map(line => JSON.parse(line));
        const summary = events.pop();
        if (summary.type !== 'summary' || !summary.total) throw Error(stdout);
        const failure = events.find(e => e.status === 'failed');
        return {ms, summary, failure, details: failure?.output ? JSON.parse(failure.output) : undefined};
      },
    };
  } catch (error) {
    await close();
    throw error;
  }
}
