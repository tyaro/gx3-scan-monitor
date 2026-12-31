// Devices of timers and counters in ST: OUT_T and OUT_C with TC0 and CC0, and TS0, TN0, CS0 and CN0 in expressions. What a
// new setting does after a timer or a counter is done, the same coil twice in a scan, and a coil that is not run.
// samples/st-value-forms.gx3 also has negations and arrays given to FBs. The values in the .json files were read from the
// CPU simulator of GX Works3 1.130 (R08EN) running these two projects.
// Usage: node tools/check_st_timer_devices.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_timer_devices.mjs <gx3sim>');

async function compare(name, scans, args) {
  const rows = JSON.parse(readFileSync(new URL(`../samples/${name}.json`, import.meta.url), 'utf8'));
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

// The timers of the first project end after about 18 seconds, and those of the second after 8.
const counts = await Promise.all([
  compare('st-value-forms', 2200, ['--initial', 'dm+labels']),
  compare('st-timer-devices', 1200, []),
]);
console.log(`ST timer devices passed: ${counts.join(' + ')} rows match the CPU simulator of GX Works3.`);
