// Unsigned 32-bit arithmetic, bit operations and comparisons of ST (DWORD labels, array elements, structure
// members, constants and D130:UD devices) in samples/st-dword.gx3, a GX Works3 project (R08EN).
// The expected values were read from the CPU simulator of GX Works3 running this project.
// samples/st-dword/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_dword.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_dword.mjs <gx3sim>');

// The words as GX Works3 shows them, signed. BigA is 16#F0000005 and BigB is 3.
const words = [
  8, -4096, 2, -4096, 1, 20480, 2, 0, 9, 0, // + - / MOD *, from D130
  5, 0, 7, -4096, 6, -4096, -6, 4095, // AND OR XOR NOT, from D140
  -2, 4095, 15, -12288, 10, -8192, -2, 10239, // BigB - BigA, BigA * BigB, BigA + BigA, a longer expression
  4, 20480, 3, -4096, 7, 16384, // an array element, a structure member, a sum of D156:UD and D158:UD
  0, 0, 0, 0, 0, 0, 0, 0,
];
const compared = [1, 1, 0, 1, 1, 1, 0, 1];

await withMonitor(executable, 'samples/st-dword.gx3', [], async ({ command, read }) => {
  await command('step');
  await command('step');
  await checkDevices(read, 'signed_word', 'D', 130, words);
  await checkDevices(read, 'signed_word', 'D', 170, compared);
});
console.log('ST DWORD operations passed: every checked value matches the CPU simulator of GX Works3.');
