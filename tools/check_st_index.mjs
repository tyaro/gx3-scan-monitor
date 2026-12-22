// GX Works3 projects (R08EN) whose programs are all ST, about array indexes:
//   samples/st-fb-index.gx3    calculated indexes in FB bodies (STORE[No + 1].COUNT) and in the arguments of
//                              FB calls, and comparisons that follow one another with AND
//   samples/st-long-index.gx3  LZ registers (ZR16LZ0), DINT indexes and arrays of more than 32767 elements
// The expected values were read from the CPU simulator of GX Works3 running these projects.
// samples/<name>/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_index.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_index.mjs <gx3sim>');

// First device number and the words from there.
const samples = {
  'samples/st-fb-index.gx3': [
    [200, [0, 0, 104, 0, 0, 106, 5, 108, 0, 207, 103, 100, 101, 102, 0, 0, 0, 0, 0, 0]],
    [300, [103]],
    [310, [52, 77, 63, 60]],
    [320, [104, 54]],
    [330, [107, 53]],
    [340, [5, 88]],
    [350, [207, 54]],
    [360, [1, 1, 2]],
    // ST_ORDER: calculated indexes and inputs use the values before the call, a plain index the one after it.
    [400, [0, 0, 0, 0, 0, 109, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 110, 0, 0, 80, 7]],
  ],
  'samples/st-long-index.gx3': [
    [0, [11, 12, 13, 14, 14, 15, 57920, 1, 40202, 0, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30]],
    [20, [0, 0, 0, 0, 0, 14, 0, 0, 0, 0, 12, 0, 31, 21, 22, 22]],
  ],
};

for (const [sample, words] of Object.entries(samples)) {
  await withMonitor(executable, sample, [], async ({ command, read }) => {
    await command('step');
    await command('step');
    for (const [first, values] of words) await checkDevices(read, 'word', 'D', first, values);
    if (sample.includes('long')) {
      // The last LZ0 := 40100 (MOVE_LZ) and LZ1 := LZ1 + 2 (LZ_DINT, which D8 shows too).
      assert.deepEqual(await read(['LZ0', 'LZ1'], 'auto'), [40100, 40202], 'LZ0, LZ1');
      assert.deepEqual(await read(['LZ1'], 'signed_dword'), [40202], 'LZ1 as a signed 32-bit value');
    }
  });
}
console.log('ST array indexes passed: every checked value matches the CPU simulator of GX Works3.');
