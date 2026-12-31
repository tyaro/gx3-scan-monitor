// The order in which the ST of a GX3 reads its operands when a function in the same expression writes them, and ABS and a
// negation in such an expression. samples/st-call-order.json has the statements of samples/st-call-order.gx3 and the
// values that the CPU simulator of GX Works3 (R08EN) shows for them: nR, nS, D100 and gaN[1].
// Usage: node tools/check_st_call_order.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_call_order.mjs <gx3sim>');
const cases = JSON.parse(readFileSync(new URL('../samples/st-call-order.json', import.meta.url), 'utf8'));
assert.equal(cases.length, 75);
await withMonitor(executable, 'samples/st-call-order.gx3', [], async ({ command, read }) => {
  for (let scan = 1; scan <= 2; scan += 1) {
    await command('step');
    const wrong = [];
    for (const { source, first, values } of cases) {
      const actual = (await read(values.map((_, i) => `D${first + i}`), 'signed_word')).map(Number);
      if (actual.join() !== values.join()) wrong.push(`${source}: ${actual}, expected ${values}`);
    }
    assert.deepEqual(wrong, [], `scan ${scan}: ${wrong.length} of ${cases.length} cases differ`);
  }
});
console.log(`ST call order passed: ${cases.length} cases match the CPU simulator of GX Works3.`);
