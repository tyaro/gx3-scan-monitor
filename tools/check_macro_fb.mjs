// A GX Works3 project (R08EN) with FBs of the macro type, which GX Works3 expands at each call: an argument that
// is one variable is not copied, and the body reads and writes it directly. An element with a variable index is
// copied. The body changes the variables of its own arguments, leaves an output unwritten and reads its output.
// The expected values were read from the CPU simulator of GX Works3 running this project.
// samples/macro-fb/build.mjs writes the import XML the program comes from.
// Usage: node tools/check_macro_fb.mjs <gx3sim> [samples/macro-fb.gx3]
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable, sample = 'samples/macro-fb.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_macro_fb.mjs <gx3sim> [sample.gx3]');

await withMonitor(executable, sample, [], async ({ command, read }) => {
  for (let scan = 1; scan <= 2; scan += 1) {
    await command('step');
    await checkDevices(read, 'word', 'D', 100, [12, 12, 13, 77, 50, 13, 8, 23, 43, 13, 5, 5, 8]);
  }
});
console.log('Macro type FB passed: every checked value matches the CPU simulator of GX Works3.');
