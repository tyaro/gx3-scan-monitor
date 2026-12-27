// A ladder project of GX Works3 (R04) with MAX, MIN and SQRT, which run in every scan, and BKCMP>=P_U, which runs once.
// The expected values were read from the CPU simulator of GX Works3 1.130 running this project.
// Usage: node tools/check_ld_search.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_search.mjs <gx3sim>');
const bits = (text) => [...text].map((bit) => bit === '1');

await withMonitor(executable, 'samples/ld-search.gx3', [], async ({ command, read }) => {
  for (let scan = 0; scan < 3; scan++) await command('step');
  // The source D10 to D13 is 8000H, 7, FFFFH, 7 in the first scan. Its end puts 9 in D10.
  await checkDevices(read, 'word', 'D', 10, [9, 7, 0xffff, 7]);
  // The results of the first scan: the value, its first position and its count. MAX and MIN are signed, SQRT is not.
  await checkDevices(read, 'word', 'D', 60, [7, 2, 2, 0, 0x8000, 1, 1, 0, 181, 0]);
  // Those with 9 in D10.
  await checkDevices(read, 'word', 'D', 40, [9, 1, 1, 0, 0xffff, 3, 1, 0, 3, 0]);
  // Unsigned against 7FFFH, 7, 0, 8 and against itself. It has not run again with 9 in D10.
  await checkDevices(read, 'auto', 'M', 100, bits('11101111'));
  // SM704 after each of them, kept from the first scan.
  await checkDevices(read, 'auto', 'M', 110, bits('01'));
});
console.log('LD search passed: every checked value matches the CPU simulator of GX Works3.');
