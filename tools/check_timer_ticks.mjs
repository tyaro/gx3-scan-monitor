// OUT T and OUTH T, scan by scan (R08EN). T0 (low speed) and T1 (high speed) are on all the time and so show the pulses
// that run through the whole CPU. From those, the check works out what T2 to T9 have to hold in every scan:
// - a scan with the coil on, the first one too, adds its pulses, and one that jumps over the coil (CJ) loses them,
// - the value stops at the setting, and a setting raised after that changes neither the value nor the contact.
// The rows of expected.json were read from the CPU simulator of GX Works3 1.130, with a FOR loop added to the program
// that made its scans 0.6 to 4 ms long. The scan times there are not those of this trial, so the same rules are checked
// on both.
// Usage: node tools/check_timer_ticks.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_timer_ticks.mjs <gx3sim>');

const { first_scan: first, rows: captured } = JSON.parse(readFileSync('samples/timer-ticks/expected.json', 'utf8'));
const always = () => 30000;
const raised = (low, high) => (n) => (n % 40 >= 20 ? high : low);
// The program: which timer, whether it is high speed, when its coil is on, its setting, and when CJ jumps over it.
const timers = [
  { t: 2, high: false, on: (n) => n % 7 >= 3, setting: always },
  { t: 3, high: true, on: (n) => n % 7 >= 3, setting: always },
  { t: 4, high: false, on: (n) => n % 11 >= 2, setting: () => 3 },
  { t: 5, high: true, on: (n) => n % 11 >= 2, setting: () => 8 },
  { t: 6, high: false, on: (n) => n % 40 >= 2, setting: raised(3, 9) },
  { t: 7, high: true, on: (n) => n % 40 >= 2, setting: raised(10, 60) },
  { t: 8, high: false, on: () => true, setting: always, jumped: (n) => n % 9 >= 4 && n % 9 <= 6 },
  { t: 9, high: true, on: () => true, setting: always, jumped: (n) => n % 9 >= 4 && n % 9 <= 6 },
];

// Each row holds T0 to T9 and a word with their contacts.
function check(rows, from) {
  const wrong = [];
  const seen = { first: 0, jumped: 0, raised: 0 };
  for (const { t, high, on, setting, jumped } of timers) {
    let value = rows[0][t];
    let contact = Boolean(rows[0][10] >> t & 1);
    for (let i = 1; i < rows.length; i++) {
      const n = first + i;
      const pulses = rows[i][Number(high)] - rows[i - 1][Number(high)];
      if (jumped?.(n)) {
        if (pulses) seen.jumped += 1;
      } else if (!on(n)) {
        [value, contact] = [0, false];
      } else {
        if (pulses && !on(n - 1)) seen.first += 1;
        if (pulses && contact && value < setting(n)) seen.raised += 1;
        if (!contact) value = Math.min(value + pulses, setting(n));
        contact ||= value >= setting(n);
      }
      if (rows[i][t] !== value || Boolean(rows[i][10] >> t & 1) !== contact) {
        wrong.push(`T${t} in scan ${n}: ${rows[i][t]}, expected ${value} with the contact ${contact ? 'on' : 'off'}`);
        break;
      }
    }
  }
  assert.deepEqual(wrong, [], `${from}: ${wrong.length} timers differ`);
  assert.ok(Object.values(seen).every((count) => count > 0), `${from}: every rule is met with pulses, ${JSON.stringify(seen)}`);
}

check(captured, 'GX Works3');
for (const ms of [7, 23]) {
  await withMonitor(executable, 'samples/timer-ticks.gx3', ['--scan-ms', String(ms)], async ({ command, read }) => {
    const last = first + captured.length - 1;
    for (let scan = 0; scan < last; scan++) await command('step');
    assert.equal(Number((await read(['D980'], 'word'))[0]), last, 'the scans counted by the program');
    const rows = [];
    for (let n = first; n <= last; n++) {
      const at = 3000 + 28 * n;
      const names = [...Array(10).keys(), 19].map((offset) => `D${at + offset}`);
      rows.push((await read(names, 'word')).map(Number));
    }
    check(rows, `scans of ${ms} ms`);
  });
}
console.log(`Timer pulses passed: ${timers.length} timers in ${captured.length} scans follow the same rules as in GX Works3.`);
