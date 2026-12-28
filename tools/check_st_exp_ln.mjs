// EXP and LN of REAL in ST (R08EN). The base is e, not the 2.71828 of the programming manual.
// The expected words were read from the CPU simulator of GX Works3 1.130 running this project.
// Usage: node tools/check_st_exp_ln.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_exp_ln.mjs <gx3sim>');

await withMonitor(executable, 'samples/st-exp-ln.gx3', [], async ({ command, read }) => {
  await command('step');
  // EXP of 0.5, 1.0, -1.0, 2.5, 10.0, -0.1 and 80.0.
  await checkDevices(read, 'word', 'D', 20,
    [2380, 16339, 63572, 16429, 23218, 16060, 60287, 16706, 5358, 18092, 41837, 16231, 48078, 31018]);
  // LN of 0.5, 1.0, 2.0, 2.5, 10.0, 0.1 and 80.0.
  await checkDevices(read, 'word', 'D', 60,
    [29208, 48945, 0, 0, 29208, 16177, 37384, 16234, 23950, 16403, 23950, 49171, 14736, 16524]);
});
console.log('ST EXP and LN passed: every checked value matches the CPU simulator of GX Works3.');
