// The latches, edge detectors and counters at every scan, called in ST of R08EN: SR, RS, R_TRIG, F_TRIG, CTU, CTD and
// CTUD, their forms with EN and ENO, and COUNTER_FB_M.
// The program sets the inputs of its first 60 scans from a fixed table and records every output in each of them: an
// input that stays on for several scans, and an edge, a reset and a load that come while EN is off.
// The expected values were read from the CPU simulator of GX Works3 1.130 running this project.
// The compiled code copies the inputs, calls the block and copies the outputs under the contact of EN, so an edge is the
// difference between two scans with EN on. The timing charts of R_TRIG_E and F_TRIG_E in the programming manual show no
// pulse for an edge that came while EN was off.
// Usage: node tools/check_st_fb_enable.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_fb_enable.mjs <gx3sim>');

const { scans, columns, D, M } = JSON.parse(readFileSync('samples/st-fb-enable/expected.json', 'utf8'));
await withMonitor(executable, 'samples/st-fb-enable.gx3', ['--scan-ms', '10'], async ({ command, read }) => {
  for (let scan = 0; scan < scans + 2; scan++) await command('step');
  assert.deepEqual((await read(['D2990', 'D2991'], 'word')).map(Number), [scans, 0], 'the program runs to its end without an error');
  const wrong = [];
  for (const { fb, output, device } of columns) {
    const start = Number(device.slice(1));
    const values = device[0] === 'M' ? M.find((block) => block.start === start).bits : D.find((block) => block.start === start).words.join('');
    const devices = Array.from({ length: scans }, (_, i) => `${device[0]}${start + i}`);
    const actual = (await read(devices, device[0] === 'M' ? 'auto' : 'word')).map(Number).join('');
    if (actual !== values) wrong.push(`${fb} ${output} from ${device}: ${actual}, expected ${values}`);
  }
  assert.deepEqual(wrong, [], `${wrong.length} columns differ`);
});
console.log(`ST function blocks with EN passed: ${columns.length} outputs over ${scans} scans match the CPU simulator of GX Works3.`);
