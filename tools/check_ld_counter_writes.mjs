// A ladder program that writes the values of counters set to 5 (MOV and FMOV), before and after they are done: the value
// and the contact in each of the first 50 scans. The values in the .json file were read from the CPU simulator of
// GX Works3 1.130 (R08EN) running this project.
// T30, T32 and T33 are done after 0.3 s. At 1 s the program writes 0, 2 and 9 to them, and at 2 s it keeps the values and
// the contacts in D950 to D955.
// samples/ld-timer-counter-values.gx3 writes negative numbers, 32767 and the values of long counters, lowers a setting, and
// writes the values of timers before they are done (T50, 1 s). It ends with T51 (3 s). It also has E+, E-, E* and DINT2FLT
// with results halfway between two REAL values.
// Usage: node tools/check_ld_counter_writes.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_counter_writes.mjs <gx3sim>');

const rows = JSON.parse(readFileSync(new URL('../samples/ld-counter-writes.json', import.meta.url), 'utf8'));
await withMonitor(executable, 'samples/ld-counter-writes.gx3', ['--scan-ms', '10'], async ({ command, read }) => {
  for (let scan = 0; scan < 60; scan += 1) await command('step');
  const wrong = [];
  for (const [index, { device, what, ...expected }] of rows.entries()) {
    // The program keeps scan n of counter i in D(1000 + 64 i + n) and D(3000 + 64 i + n).
    for (const [part, first] of [['current', 1001], ['contact', 3001]]) {
      const names = expected[part].map((_, n) => `D${first + 64 * index + n}`);
      const actual = (await read(names, 'signed_word')).map(Number);
      if (actual.join() !== expected[part].join()) wrong.push(`${device} ${what} ${part}: ${actual}, expected ${expected[part]}`);
    }
  }
  for (let scan = 60; scan < 215; scan += 1) await command('step');
  const timers = (await read([0, 1, 2, 3, 4, 5].map((n) => `D${950 + n}`), 'signed_word')).map(Number);
  if (timers.join() !== '0,1,2,1,9,1') wrong.push(`timers: ${timers}, expected 0,1,2,1,9,1`);
  assert.deepEqual(wrong, []);
});
const values = JSON.parse(readFileSync(new URL('../samples/ld-timer-counter-values.json', import.meta.url), 'utf8'));
await withMonitor(executable, 'samples/ld-timer-counter-values.gx3', ['--scan-ms', '10'], async ({ command, read }) => {
  for (let scan = 0; scan < 320; scan += 1) await command('step');
  const wrong = [];
  for (const { what, first, values: expected } of values) {
    const actual = (await read(expected.map((_, n) => `D${first + n}`), 'signed_word')).map(Number);
    if (actual.join() !== expected.join()) wrong.push(`D${first} ${what}: ${actual}, expected ${expected}`);
  }
  assert.deepEqual(wrong, []);
});
console.log(`Ladder counter writes passed: ${rows.length} counters and 3 timers, and ${values.length} more rows, match the CPU simulator of GX Works3.`);
