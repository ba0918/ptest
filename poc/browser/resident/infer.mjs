import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

export function infer(payload) {
  const cwd = mkdtempSync(join(tmpdir(), 'ptest-infer-'));
  try {
    const start = performance.now();
    const call = spawnSync('claude', ['-p','--safe-mode','--strict-mcp-config','--tools','',
      '--no-session-persistence','--output-format','json','--model',process.env.POC_MODEL ?? 'sonnet',
      '--system-prompt', 'Repair a local demo app. Output exactly one JSON object, no markdown.'],
      {cwd, input: JSON.stringify(payload), encoding:'utf8', timeout:90000});
    if (call.status !== 0) throw Error(`Inference failed: ${call.error?.code ?? call.status}, ${call.stderr.slice(0, 160)}`);
    const result = JSON.parse(call.stdout);
    if (result.is_error || !result.usage) throw Error('No successful model usage report');
    const usage = result.usage;
    let suggestion;
    try { suggestion = JSON.parse(result.result.replace(/^```(?:json)?\s*|\s*```$/g, '')); }
    catch { suggestion = {}; }
    return {suggestion, model: Object.keys(result.modelUsage ?? {}), ms: Math.round(performance.now()-start),
      input: usage.input_tokens, output: usage.output_tokens, cached: usage.cache_read_input_tokens ?? 0,
      cacheWrite: usage.cache_creation_input_tokens ?? 0};
  } finally {
    rmSync(cwd, {recursive:true, force:true});
  }
}
