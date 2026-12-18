import assert from 'node:assert/strict';
import {shop} from '../shop.mjs';
import {trial} from '../repair.mjs';
import * as suite from '../evidence/cases.mjs';

// A synthetic catalogue of high-volume rebates, checked even on small orders.
function extend(src) {
  const calls = [];
  for (let i = 0; i < 30; i++) {
    const name = `Allowance${String(i).padStart(2,'0')}`;
    const methods = [];
    for (let j = 0; j < 8; j++) {
      const floor = 20000 + 1000 * (8*i+j);
      methods.push(`    public static function tier${j}(int $amount): int
    {
        return $amount >= ${floor} ? ${10+i+j} : 0;
    }`);
      calls.push(`${name}::tier${j}($subtotal)`);
    }
    src[`${name}.php`] = `<?php
namespace Shop;
final class ${name}
{
${methods.join('\n')}
}
`;
  }
  src['Volume.php'] = `<?php
namespace Shop;
final class Volume
{
    public static function rebate(int $subtotal): int
    {
        return max(
            ${calls.join(',\n            ')}
        );
    }
}
`;
  src['Quote.php'] = src['Quote.php'].replace('Coupons::apply($code, $subtotal);',
    'Coupons::apply($code, $subtotal) + Volume::rebate($subtotal);');
}

const size = list => Buffer.byteLength(JSON.stringify(list));
const cap = 3200;
function select(functions, control, changed, mode) {
  if (mode === 'all') return functions;
  const diff = control ? functions.filter(f => f.lines.some(line => !control.get(f.name)?.includes(line))) : [];
  const calls = (f,d) => f.source.includes(d.name.split('\\').at(-1)+'(');
  const parents = functions.filter(f => diff.some(d => calls(f,d)));
  const score = f => {
    if (mode === 'changed') return Number(changed.has(f.name));
    if (diff.includes(f)) return 5;
    if (parents.includes(f)) return 4;
    if (parents.some(d => calls(f,d))) return 3;
    return Number(changed.has(f.name));
  };
  const result = [];
  for (const f of functions.toSorted((a,b) => score(b)-score(a))) {
    if (size([...result,f]) <= cap) result.push(f);
  }
  return result;
}

const app = await shop({bundle:true,extend});
const check = process.argv.includes('--check');
const modes = ['playwright','changed','contrast','all'];
try {
  for (const test of suite.cases) assert.equal((await app.run('playwright',test)).actual,test.expected);
  for (const round of [1,2]) {
    for (const [index,[file,,bad]] of suite.faults.entries()) {
      // Simulated diff: five unrelated edits, plus the regression only in round one.
      const changed = new Set(app.files.slice(0,5).map(f => `Shop\\${f.slice(0,-4)}::tier0`));
      if (round === 1) changed.add(`Shop\\${file.slice(0,-4)}::${index === 1 ? 'calculate' : 'discount'}`);
      const order = [...modes.slice(index),...modes.slice(0,index)];
      if (round === 2) order.reverse();
      let plain;
      for (const mode of order) {
        let stats, control;
        const wrapped = {...app, async run(kind,test) {
          if (kind === 'playwright') return app.run(kind,test);
          if (kind === 'contrast' && !control) {
            const pass = suite.cases.at(-1);
            const ref = await app.run('locations',pass);
            assert.equal(ref.actual,pass.expected);
            control = new Map(ref.functions.map(f => [f.name,f.lines]));
          }
          const {functions,...obs} = await app.run('constants',test);
          assert.ok(functions.length >= 250);
          const picked = select(functions,control,changed,kind);
          if (kind !== 'all') assert.ok(size(picked) <= cap);
          stats ??= {count:functions.length, bytes:size(picked), selected:picked.length,
            hit:picked.some(f => f.file === file && JSON.stringify(f).includes(bad))};
          return {...obs,functions:picked};
        }};
        if (check) {
          app.reset();
          app.replace(...suite.faults[index]);
          const {functions,...obs} = await wrapped.run(mode,suite.cases[index]);
          assert.equal(obs.actual,suite.brokenTotals[index]);
          plain ??= obs;
          assert.deepEqual(obs,plain);
          console.log(round,file,mode,stats);
        } else {
          const result = await trial(wrapped,index,mode,round,suite);
          console.log(JSON.stringify({...result,...stats}));
        }
      }
    }
  }
} finally {
  await app.close();
}
