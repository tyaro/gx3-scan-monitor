// REPEAT, WHILE, FOR with a device after BY, CASE, and the division of negative integers in ST (R08EN).
// The expected values were read from the CPU simulator of GX Works3 1.130, which stopped in the fifth scan at the
// division by zero in the last line: D87 and D88 stayed 0.
// Usage: node tools/check_st_control.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_control.mjs <gx3sim>');

// D0 to D219. D90 ends REPEAT at 5 and WHILE at 11.
const expected = [
  5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 15, 15, 0, 0, 0, 0, 0, 0, 0, 0,
  7, 21, 6, 21, 0, 0, 0, 0, 0, 0, 8, 9, 9, 9, 0, 0, 0, 0, 0, 0,
  0, 11, 8, 11, 0, 0, 0, 0, 0, 0, -2, -1, 5, -1, 0, 0, 0, 0, 0, 0,
  0, 3, 0, 3, 0, 0, 0, 0, 0, 0, -7, 2, 7, -2, -32768, -1, 0, 0, 0, 0,
  -3, -1, -3, 1, 3, -1, -32768, 0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0,
  99, 1, 99, 2, 2, 2, 3, 99, 3, 99, 3, 4, 4, 4, 99, 4, 99, 4, 4, 99,
  99, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
  0, 1, 3, 6, 10, 15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
  0, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
  0, 1, 2, 3, 7, 8, 9, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
  9, 7, 5, 3, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

await withMonitor(executable, 'samples/st-control.gx3', ['--operation-error', 'stop'], async ({ command, read }) => {
  for (let scan = 0; scan < 4; scan++) await command('step');
  // D0 counts the scans, and the fifth one is the one that stops.
  const values = [expected[0] - 1, ...expected.slice(1)].map((value) => value & 0xffff);
  for (let at = 0; at < values.length; at += 100) await checkDevices(read, 'word', 'D', at, values.slice(at, at + 100));
  await assert.rejects(command('step'), /division_by_zero/);
});
console.log('ST control passed: every checked value matches the CPU simulator of GX Works3.');
