// Devices of timers and counters in ST: OUT_T and OUT_C with TC0 and CC0, and TS0, TN0, CS0 and CN0 in expressions. What a
// new setting does after a timer or a counter is done, the same coil twice in a scan, and a coil that is not run.
// samples/st-value-forms.gx3 also has negations and arrays given to FBs, and samples/st-call-values.gx3 has ADD, MUL, ABS,
// RETURN, long timers, a counter whose value is written, and STRING_TO_INT. samples/st-call-types.gx3 has ADD_E, MUL_E and
// ABS_E while EN changes, and the rounding of REAL and LREAL.
// samples/st-counter-values.gx3 writes the values of counter labels, and has COUNTER_FB_M and REAL values halfway
// between two others. samples/st-operand-forms.gx3 calculates with the results of STRING_TO_INT, and with functions that
// change a value the same ADD or MUL reads. The values in the .json files were read from
// the CPU simulator of GX Works3 1.130 (R08EN) running these projects.
// Usage: node tools/check_st_timer_devices.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_timer_devices.mjs <gx3sim>');

async function compare(name, scans, args, only = () => true) {
  const rows = JSON.parse(readFileSync(new URL(`../samples/${name}.json`, import.meta.url), 'utf8')).filter(only);
  assert.ok(rows.length);
  await withMonitor(executable, `samples/${name}.gx3`, ['--scan-ms', '10', ...args], async ({ command, read }) => {
    for (let scan = 0; scan < scans; scan += 1) await command('step');
    const wrong = [];
    for (const { what, first, values } of rows) {
      const actual = (await read(values.map((_, i) => `D${first + i}`), 'signed_word')).map(Number);
      if (actual.join() !== values.join()) wrong.push(`D${first} ${what}: ${actual}, expected ${values}`);
    }
    assert.deepEqual(wrong, [], `${name}: ${wrong.length} of ${rows.length} rows differ`);
  });
  return rows.length;
}

// The timers of the first project end after about 18 seconds, and those of the second after 8. The strings of the third run
// one a scan by the number in D2900: the 24th stops the CPU simulator with 3401H, so the run ends before it.
const string = ({ what }) => what.startsWith('文字列');
const numbers = Array.from({ length: 23 }, (_, i) => ['--set-at', `${(i / 100).toFixed(2)}:D2900=${i + 1}`]).flat();
const counts = await Promise.all([
  compare('st-value-forms', 2200, ['--initial', 'dm+labels']),
  compare('st-timer-devices', 1200, []),
  compare('st-call-values', 1200, [], (row) => !string(row)),
  compare('st-call-types', 12, []),
  compare('st-counter-values', 60, []),
  compare('st-operand-forms', 1000, []),
  compare('st-call-values', 23, numbers, string),
]);
console.log(`ST timer devices passed: ${counts.join(' + ')} rows match the CPU simulator of GX Works3.`);
