// A GX Works3 project (R08EN) whose FOR loops take their range from labels:
//   FOR_START   the start value is a constant label, a variable, an array element, a structure member, a device
//               or the control variable itself
//   FOR_STEP    BY takes a constant label, a variable or an array element, in both directions
// Every loop leaves the numbers it went through, one digit each, and the control variable after the loop.
// The expected values were read from the CPU simulator of GX Works3 running this project.
// samples/st-for-range/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_for_range.mjs <gx3sim> [samples/st-for-range.gx3]
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable, sample = 'samples/st-for-range.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_for_range.mjs <gx3sim> [sample.gx3]');

await withMonitor(executable, sample, [], async ({ command, read }) => {
  await command('step');
  await command('step');
  await checkDevices(read, 'word', 'D', 100, [
    345, 6, 3456, 7, 0, 3, 65536 - 988, 3, 234, 5, 1234, 5, 123, 4, 3456, 7,
    456, 7, 2345, 6, 345, 6, 5432, 1, 234, 5, 2345, 6,
  ]);
  await checkDevices(read, 'word', 'D', 140, [
    1357, 9, 357, 9, 7531, 65535, 64, 2, 0, 1, 147, 10, 12345, 6, 357, 9, 15, 10, 963, 0,
  ]);
  await checkDevices(read, 'word', 'D', 190, [3]);
});
console.log('ST FOR range passed: every checked value matches the CPU simulator of GX Works3.');
