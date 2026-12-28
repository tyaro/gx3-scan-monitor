// OUT_T and OUT_C with the coil OFF and ON, .N, .S and .C of their labels, REAL and LREAL constants with many digits, and
// a macro FB that takes a STRING and an array, called from ST, a ladder and FBD (R08EN).
// The expected values were read from the CPU simulator of GX Works3 1.130 running this project.
// Usage: node tools/check_call_forms.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_call_forms.mjs <gx3sim>');

// In each row TIMER, RETENTIVETIMER, COUNTER, LTIMER, LRETENTIVETIMER and LCOUNTER: six times .N, .S and .C, at the end of a
// phase of 1.5 seconds. The coils are OFF in the phases 0, 2 and 4.
const phases = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [5, 5, 2, 5, 5, 2, 1, 1, 0, 1, 1, 0, 1, 1, 1, 1, 1, 1],
    [0, 5, 2, 0, 5, 2, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
    [5, 5, 4, 5, 5, 4, 1, 1, 0, 1, 1, 0, 1, 1, 1, 1, 1, 1],
    [0, 5, 4, 0, 5, 4, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
    [5, 5, 5, 5, 5, 5, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 0],
];
// The coils of the counters follow the one-second clock SM412, whose state at the end of a phase is a matter of chance.
const clocked = [14, 17];

const args = ['--scan-ms', '10', '--tree-from', 'samples/call-forms/companion.gx3'];
await withMonitor(executable, 'samples/call-forms.gx3', args, async ({ command, read }) => {
  for (let scan = 0; scan < 1200; scan++) await command('step');
  for (const [phase, expected] of phases.entries()) {
    const names = expected.map((_, i) => `D${1000 + phase * 20 + i}`);
    const values = (await read(names, 'word')).map(Number);
    for (const i of clocked) if ([1, 3, 5].includes(phase)) values[i] = expected[i];
    assert.deepEqual(values, expected, `ST, phase ${phase}`);
  }
  // .N of the ladder timers, and the constants of EMOV and EDMOV.
  await checkDevices(read, 'word', 'D', 1200, [5, 0, 5, 0, 5, 0, 5, 0, 5, 0, 5, 0]);
  await checkDevices(read, 'word', 'D', 1400,
    [1619, 16286, 55019, 15868, 24912, 19260, 63240, 20535, 2, 19328, 65533, 32639, 8265, 47311, 0, 16256, 0, 0, 0, 0, 23005, 17036, 49354, 16371, 39322, 39321, 39321, 16313, 57410, 57769, 65248, 16902, 10025, 59589, 18479, 43873]);
  // The STRING given to the FB, and what ST and the ladder got back. All three lie in devices.
  for (const start of [1500, 1510, 1520]) await checkDevices(read, 'word', 'D', start, [25153, 25667, 69, 0]);
  // The arrays from ST and the ladder, and the sums. The FB does not write the elements 1 and 2.
  await checkDevices(read, 'word', 'D', 1540, [22, 0, 0, 38]);
  await checkDevices(read, 'word', 'D', 1550, [22, 0, 0, 42]);
  await checkDevices(read, 'word', 'D', 1560, [60, 64]);
  // The constants of FBD, and .N and .S there.
  await checkDevices(read, 'word', 'D', 1580, [1619, 16286, 0, 16256, 2, 19328, 5, 1]);

  // In phase 6, which does not end, the coils of the counters are ON and OFF with the clock.
  const seen = new Set();
  for (let scan = 0; scan < 110; scan++) {
    await command('step');
    const [counter, long] = (await read(['D1134', 'D1137'], 'word')).map(Number);
    assert.equal(counter, long);
    seen.add(counter);
  }
  assert.deepEqual([...seen].sort(), [0, 1]);
});
console.log('Call forms passed: every checked value matches the CPU simulator of GX Works3.');
