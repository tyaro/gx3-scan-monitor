// A GX Works3 project (R08EN) with two forms of ST that need more than the comparison or the call itself:
//   FOR_LIMIT    the limit of a FOR is an array element, a structure member or a device, with constant, variable
//                and calculated indexes, and the body changes the element or its index while the loop runs
//   BIT_NUMBER   a bit of an INT label becomes a number (BOOL_TO_INT and so on) inside a calculation
// The expected values were read from the CPU simulator of GX Works3 running this project.
// samples/st-for-limit/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_for_limit.mjs <gx3sim> [samples/st-for-limit.gx3]
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable, sample = 'samples/st-for-limit.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_for_limit.mjs <gx3sim> [sample.gx3]');

await withMonitor(executable, sample, [], async ({ command, read }) => {
  await command('step');
  await command('step');
  await checkDevices(read, 'word', 'D', 100, [
    1234, 5, 123, 4, 1, 2, 23, 4, 12, 3, 1234, 5, 1234, 5, 543, 2,
    135, 7, 0, 4, 12345, 6, 123, 4, 123, 4, 12, 3, 123, 4,
  ]);
  await checkDevices(read, 'word', 'D', 150, [5, 0, 9, 8, 3, 1, 2, 1, 6, 2]);
});
console.log('ST FOR limit passed: every checked value matches the CPU simulator of GX Works3.');
