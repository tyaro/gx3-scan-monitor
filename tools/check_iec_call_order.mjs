// The order in which the ST of a PLCopen XML that runs without a GX3 reads its operands, when a function in the
// same expression writes them. The values are those of samples/st-function-forms and samples/iec-call-order/operands.json,
// read from the CPU simulator of GX Works3 1.130 on R08EN. samples/iec-call-order/cases.mjs picks the cases that an XML
// trial takes; the outputs that GX Works3 had in their order are named there.
// Usage: node tools/check_iec_call_order.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { cases, operands } from '../samples/iec-call-order/cases.mjs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_call_order.mjs <gx3sim>');
assert.deepEqual([cases.length, operands.length], [58, 65]);
const all = [...cases, ...operands];

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-call-order-'));
try {
  const xml = join(directory, 'order.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-call-order/build.mjs', import.meta.url)), xml]);
  await withMonitor(executable, xml, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      const wrong = [];
      for (const { source, first, values } of all) {
        const actual = (await read(values.map((_, i) => `D${first + i}`), 'signed_word')).map(Number);
        if (actual.join() !== values.join()) wrong.push(`${source}: ${actual}, expected ${values}`);
      }
      assert.deepEqual(wrong, [], `scan ${scan}: ${wrong.length} of ${all.length} cases differ`);
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log(`IEC ST call order passed: ${all.length} cases match the CPU simulator of GX Works3.`);
