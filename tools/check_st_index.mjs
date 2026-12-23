// GX Works3 projects (R08EN) about array indexes, whose programs are ST unless noted:
//   samples/st-fb-index.gx3    calculated indexes in FB bodies (STORE[No + 1].COUNT) and in the arguments of
//                              FB calls, and comparisons that follow one another with AND
//   samples/st-long-index.gx3  LZ registers (ZR16LZ0), DINT indexes and arrays of more than 32767 elements
//   samples/far-index.gx3      constant indexes over 32767 in the arguments of an FB and BMOV, an array of 70000
//                              elements, LZ offsets up to the end of 384K words of ZR, LZ0 and ZR16LZ0 in LD and FBD,
//                              and AND, OR and XOR with a repeated term or several terms that start with a call
//   samples/st-nested-index.gx3  elements and members used as indexes (Table[Order[Pos]], also twice and in FB calls)
//   samples/st-multi-dim.gx3   arrays of two and three dimensions, with calculated indexes, in FB calls and BMOV
// The expected values were read from the CPU simulator of GX Works3 running these projects.
// samples/<name>/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_index.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_index.mjs <gx3sim>');

// First device number and the words from there.
const relays = {
  // A BOOL VAR_IN_OUT, then the elements the STRING outputs went to: 'AB12' and 'XYZ789'.
  'samples/st-fb-index.gx3': [[500, [3]], [520, [2, 8]], [530, [0, 5]]],
  // M40LZ1 (M45) and M46LZ1 (M51) in FBD.
  'samples/far-index.gx3': [[50, [0, 1]]],
  // Marks[1, 2] and Marks[1, 3].
  'samples/st-multi-dim.gx3': [[600, [6, 7]]],
};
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
    // VAR_IN_OUT: a calculated index names one element both ways, a plain one is read again after the call.
    [500, [200, 201, 1202, 203, 204, 205, 2205, 207, 1208, 2209, 210, 211, 212, 213, 2214, 215, 1216, 217, 218, 219]],
    [580, [3062, 63]],
  ],
  'samples/st-long-index.gx3': [
    [0, [11, 12, 13, 14, 14, 15, 57920, 1, 40202, 0, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30]],
    [20, [0, 0, 0, 0, 0, 14, 0, 0, 0, 0, 12, 0, 31, 21, 22, 22]],
  ],
  'samples/far-index.gx3': [
    [0, [24, 105, 7, 8, 7, 8, 23, 23, 0, 0, 50, 51, 52, 53, 50, 51, 52, 50, 51, 53]],
    [20, [41, 42, 41, 43, 54919, 18, 54919, 0, 0, 0]],
    // LZ_LD, then LZ_FBD.
    [30, [61, 61, 62, 63, 0, 65, 54919, 18, 0, 0]],
    [40, [71, 71, 72, 0, 58056, 4, 9, 0, 58056, 4]],
    // One bit for each combination of FlagA, FlagB and FlagC.
    [50, [204, 204, 204, 136, 238, 204, 204, 136, 51, 60]],
    [60, [128, 128, 128, 128, 128, 254, 150, 60, 204, 128, 136, 17, 150, 170, 0, 0, 8, 0]],
  ],
  'samples/st-nested-index.gx3': [
    // The last word is STORE[3].COUNT (23) with bit F set.
    [100, [13, 14, 12, 13, 77, 12, 24, 55, 12, 13, 1, 11, 11, 0, 32791]],
    // NEST_CALL: BMOV, then what the VAR_IN_OUT and the output left in Table.
    [120, [11, 12, 112, 14, 101, 1]],
    [600, [12, 14, 112, 13, 77]],
  ],
  'samples/st-multi-dim.gx3': [
    [120, [23, 12, 21, 99, 6, 123, 6, 1, 34465, 1]],
    // BMOV from Grid[1, 3] goes on to Grid[2, 0].
    [130, [13, 20]],
    // Grid[0..2, 0..3], the last index moving fastest. FMOV filled the last two.
    [600, [16, 1, 102, 13, 10, 99, 12, 13, 20, 21, 7, 7]],
    [620, [1, 0, 3, 4, 0, 6]],
    // Cube[1, 2, 0] and Cube[1, 2, 3], then LongGrid[1, 2], a DINT of 100000.
    [660, [120]],
    [663, [123]],
    [680, [34464, 1]],
  ],
};

for (const [sample, words] of Object.entries(samples)) {
  await withMonitor(executable, sample, [], async ({ command, read }) => {
    await command('step');
    await command('step');
    for (const [first, values] of words) await checkDevices(read, 'word', 'D', first, values);
    for (const [first, on] of relays[sample] ?? []) {
      await checkDevices(read, 'auto', 'M', first, Array.from({ length: 10 }, (_, i) => on.includes(i)));
    }
    if (sample.includes('multi-dim')) {
      const names = ['Grid[1,3]', 'grid[2, 0]', 'Shifted[2,7]', 'Cube[1,2,3]', 'Marks[1,2]', 'LongGrid[1,2]'];
      assert.deepEqual(await read(names, 'auto'), [13, 20, 6, 123, true, 100000], names.join(' '));
    }
    if (sample.includes('long')) {
      // The last LZ0 := 40100 (MOVE_LZ) and LZ1 := LZ1 + 2 (LZ_DINT, which D8 shows too).
      assert.deepEqual(await read(['LZ0', 'LZ1'], 'auto'), [40100, 40202], 'LZ0, LZ1');
      assert.deepEqual(await read(['LZ1'], 'signed_dword'), [40202], 'LZ1 as a signed 32-bit value');
    }
  });
}
console.log('ST array indexes passed: every checked value matches the CPU simulator of GX Works3.');
