// A GX Works3 project (R08EN) whose CASE takes its values from constant labels:
//   CASE_LABEL  a constant label alone, with a number, in ranges on either side, and a range next to a single
//               value, which GX Works3 compares in another order; the second selector is an expression
// Every number from 0 to 8 (D170-) and from -1 to 7 (D180-) leaves the number of the branch it takes.
// The project also holds the loops of st-for-range.gx3.
// The expected values were read from the CPU simulator of GX Works3 running this project.
// samples/st-case-label/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_case_label.mjs <gx3sim> [samples/st-case-label.gx3]
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable, sample = 'samples/st-case-label.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_case_label.mjs <gx3sim> [sample.gx3]');

await withMonitor(executable, sample, [], async ({ command, read }) => {
  await command('step');
  await command('step');
  await checkDevices(read, 'word', 'D', 170, [9, 9, 3, 1, 9, 9, 2, 9, 2]);
  await checkDevices(read, 'word', 'D', 180, [1, 1, 9, 2, 2, 9, 3, 3, 3]);
});
console.log('ST CASE label passed: every checked value matches the CPU simulator of GX Works3.');
