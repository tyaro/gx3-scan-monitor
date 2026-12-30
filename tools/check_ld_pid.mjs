// The PID control instructions of R08EN (samples/ld-pid.gx3): PIDINIT, PIDCONT, PIDSTOP, PIDRUN and PIDPRMW, their P forms,
// and the S. and SP. forms (incomplete derivative). Six loops for each kind, with a sampling period of 1 s (one of 0.5 s).
// The first half uses the plain forms. The second half gives other parameters and another input/output area to the P forms,
// whose contacts stay ON. Loop 5 stops and runs again, and loop 6 gets new parameters while it runs.
// The ladder copies the input/output area ten times, always between two samples. The expected values were read from the
// CPU simulator of GX Works3 1.130 running this project.
// Eight standalone PID instructions run beside them, and the ladder copies their outputs ten times.
// Usage: node tools/check_ld_pid.mjs <gx3sim>
import assert from 'node:assert/strict';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_pid.mjs <gx3sim>');

// The words of a loop: SV, PV, MV, filtered PV, manual MV, manual or automatic, alarm, and the stop mark of the system.
const WORDS = [0, 1, 2, 3, 4, 5, 6, 14];
const KINDS = { plain: { first: 2000, record: 120, loop: 18 }, incomplete: { first: 3200, record: 150, loop: 23 } };
// Ten records, six loops, eight words.
const EXPECTED = {
  plain: [
    [[1000, 900, 1360, 900, 0, 0, 0, 0], [500, 300, 873, 150, 0, 0, 0, 0], [800, 500, 700, 500, 0, 0, 3, 0], [400, 390, 333, 390, 333, 1, 0, 0], [600, 700, 950, 700, 0, 0, 0, 0], [900, 800, 416, 800, 0, 0, 0, 0]],
    [[1000, 960, 934, 960, 0, 0, 0, 0], [500, 420, 822, 285, 0, 0, 0, 0], [800, 520, 700, 520, 0, 0, 3, 0], [380, 380, 333, 380, 333, 1, 0, 0], [600, 720, 950, 700, 0, 0, 0, 0], [900, 820, 478, 820, 0, 0, 0, 0]],
    [[1000, 1035, 1065, 1035, 0, 0, 0, 0], [500, 460, 787, 372, 0, 0, 0, 0], [800, 600, 700, 600, 0, 0, 3, 0], [370, 370, 333, 370, 333, 0, 0, 0], [600, 740, 1100, 740, 0, 0, 0, 0], [900, 830, 553, 830, 0, 0, 0, 0]],
    [[1000, 1010, 971, 1010, 0, 0, 0, 0], [500, 610, 695, 491, 0, 0, 0, 0], [800, 900, 100, 900, 0, 0, 3, 0], [370, 365, 337, 365, 333, 0, 0, 0], [600, 760, 1220, 760, 0, 0, 0, 0], [900, 850, 568, 850, 0, 0, 0, 0]],
    [[1000, 931, 1000, 0, 0, 0, 0, 0], [500, 531, 500, 0, 0, 0, 0, 0], [700, 650, 600, 0, 0, 0, 0, 0], [400, 433, 900, 0, 0, 0, 0, 0], [600, 700, 700, 0, 0, 0, 0, -256], [900, 800, 300, 0, 0, 0, 0, 0]],
    [[1000, 931, 1000, 0, 0, 0, 0, 0], [500, 531, 500, 0, 0, 0, 0, 0], [700, 650, 600, 0, 0, 0, 0, 0], [400, 433, 900, 0, 0, 0, 0, 0], [600, 700, 700, 0, 0, 0, 0, 0], [900, 800, 300, 0, 0, 0, 0, 0]],
    [[1000, 931, 1000, 0, 0, 0, 0, 0], [500, 531, 500, 0, 0, 0, 0, 0], [700, 650, 600, 0, 0, 0, 0, 0], [400, 433, 900, 0, 0, 0, 0, 0], [600, 700, 700, 0, 0, 0, 0, 0], [900, 800, 300, 0, 0, 0, 0, 0]],
    [[1000, 960, 776, 672, 0, 0, 0, 0], [500, 500, 500, 500, 0, 0, 3, 0], [700, 677, 481, 677, 481, 1, 0, 0], [400, 421, 885, 421, 0, 0, 0, 0], [600, 720, 1000, 720, 0, 0, 0, 0], [900, 820, 660, 820, 0, 0, 0, 0]],
    [[1000, 1035, 929, 926, 0, 0, 0, 0], [500, 469, 533, 469, 0, 0, 3, 0], [690, 690, 481, 690, 481, 0, 0, 0], [400, 402, 907, 402, 0, 0, 0, 0], [600, 740, 1110, 740, 0, 0, 0, 0], [900, 830, 735, 830, 0, 0, 0, 0]],
    [[1000, 1013, 928, 986, 0, 0, 0, 0], [500, 2050, 100, 2050, 0, 0, 3, 0], [690, 640, 545, 640, 481, 0, 0, 0], [400, 391, 911, 391, 0, 0, 0, 0], [600, 760, 1230, 760, 0, 0, 0, 0], [900, 850, 750, 850, 0, 0, 0, 0]],
  ],
  incomplete: [
    [[1000, 900, 1334, 900, 0, 0, 0, 0], [500, 300, 873, 150, 0, 0, 0, 0], [800, 500, 700, 500, 0, 0, 3, 0], [400, 390, 333, 390, 333, 1, 0, 0], [600, 700, 950, 700, 0, 0, 0, 0], [900, 800, 416, 800, 0, 0, 0, 0]],
    [[1000, 960, 957, 960, 0, 0, 0, 0], [500, 420, 822, 285, 0, 0, 0, 0], [800, 520, 700, 520, 0, 0, 3, 0], [380, 380, 333, 380, 333, 1, 0, 0], [600, 720, 950, 700, 0, 0, 0, 0], [900, 820, 478, 820, 0, 0, 0, 0]],
    [[1000, 1035, 1066, 1035, 0, 0, 0, 0], [500, 460, 787, 372, 0, 0, 0, 0], [800, 600, 700, 600, 0, 0, 3, 0], [370, 370, 333, 370, 333, 0, 0, 0], [600, 740, 1100, 740, 0, 0, 0, 0], [900, 830, 553, 830, 0, 0, 0, 0]],
    [[1000, 1010, 974, 1010, 0, 0, 0, 0], [500, 610, 695, 491, 0, 0, 0, 0], [800, 900, 100, 900, 0, 0, 3, 0], [370, 365, 337, 365, 333, 0, 0, 0], [600, 760, 1220, 760, 0, 0, 0, 0], [900, 850, 568, 850, 0, 0, 0, 0]],
    [[1000, 931, 1000, 0, 0, 0, 0, 0], [500, 531, 500, 0, 0, 0, 0, 0], [700, 650, 600, 0, 0, 0, 0, 0], [400, 433, 900, 0, 0, 0, 0, 0], [600, 700, 700, 0, 0, 0, 0, -256], [900, 800, 300, 0, 0, 0, 0, 0]],
    [[1000, 931, 1000, 0, 0, 0, 0, 0], [500, 531, 500, 0, 0, 0, 0, 0], [700, 650, 600, 0, 0, 0, 0, 0], [400, 433, 900, 0, 0, 0, 0, 0], [600, 700, 700, 0, 0, 0, 0, 0], [900, 800, 300, 0, 0, 0, 0, 0]],
    [[1000, 931, 1000, 0, 0, 0, 0, 0], [500, 531, 500, 0, 0, 0, 0, 0], [700, 650, 600, 0, 0, 0, 0, 0], [400, 433, 900, 0, 0, 0, 0, 0], [600, 700, 700, 0, 0, 0, 0, 0], [900, 800, 300, 0, 0, 0, 0, 0]],
    [[1000, 960, 767, 672, 0, 0, 0, 0], [500, 500, 500, 500, 0, 0, 3, 0], [700, 677, 485, 677, 485, 1, 0, 0], [400, 421, 867, 421, 0, 0, 0, 0], [600, 720, 1000, 720, 0, 0, 0, 0], [900, 820, 660, 820, 0, 0, 0, 0]],
    [[1000, 1035, 935, 926, 0, 0, 0, 0], [500, 469, 533, 469, 0, 0, 3, 0], [690, 690, 485, 690, 485, 0, 0, 0], [400, 402, 904, 402, 0, 0, 0, 0], [600, 740, 1110, 740, 0, 0, 0, 0], [900, 830, 735, 830, 0, 0, 0, 0]],
    [[1000, 1013, 932, 986, 0, 0, 0, 0], [500, 2050, 100, 2050, 0, 0, 3, 0], [690, 640, 549, 640, 485, 0, 0, 0], [400, 391, 908, 391, 0, 0, 0, 0], [600, 760, 1230, 760, 0, 0, 0, 0], [900, 850, 750, 850, 0, 0, 0, 0]],
  ],
};

// The outputs of the standalone PID instructions, from D5500 every ten words.
const STANDALONE = [
  [900, 888, 916, 916, 900, 875, 1166, 1108],
  [900, 888, 916, 916, 900, 875, 1166, 1108],
  [900, 868, 916, 916, 900, 861, 1216, 1116],
  [900, 868, 916, 916, 900, 861, 1216, 1116],
  [960, 920, 1000, 993, 930, 965, 1146, 1080],
  [960, 920, 1000, 993, 930, 965, 1146, 1080],
  [1035, 1002, 1081, 1077, 982, 1101, 1016, 1006],
  [1035, 1002, 1081, 1077, 982, 1101, 1016, 1006],
  [1010, 979, 1016, 1027, 996, 1028, 1049, 1001],
  [1010, 979, 1016, 1027, 996, 1028, 1049, 1001],
];

await withMonitor(executable, 'samples/ld-pid.gx3', ['--scan-ms', '50'], async ({ command, read }) => {
  // D401 turns ON after 16 s.
  let scans = 0;
  do await command('step');
  while (++scans < 400 && (await read(['D401'], 'word'))[0] !== 1);
  assert.deepEqual(await read(['D401', 'D402'], 'word'), [1, 0], 'The ladder must end without an error in SD0.');
  for (const [kind, { first, record: size, loop: width }] of Object.entries(KINDS)) {
    for (const [record, loops] of EXPECTED[kind].entries()) {
      const wanted = loops.flatMap((values, loop) => values.map((value, i) => ({ record, loop, word: WORDS[i], value })));
      const devices = wanted.map(({ loop, word }) => `D${first + size * record + 10 + width * loop + word}`);
      const got = await read(devices, 'word');
      wanted.forEach((item, i) => {
        const where = `${kind} record ${record + 1}, loop ${item.loop + 1}, word +${item.word} (${devices[i]})`;
        assert.equal((got[i] << 16) >> 16, item.value, where);
      });
    }
  }
  for (const [record, wanted] of STANDALONE.entries()) {
    const got = await read(wanted.map((_, i) => `D${5500 + 10 * record + i}`), 'signed_word');
    assert.deepEqual(got, wanted, `standalone PID, record ${record + 1}`);
  }
});
console.log('Ladder PID control instructions passed: every checked value matches the CPU simulator of GX Works3.');
