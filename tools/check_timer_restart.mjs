// Timer and counter labels part-way to their setting, before and after STOP, RESET and RUN (R08EN). In the CPU simulator
// of GX Works3 1.130, those that are kept went on from the value they had stopped at, and the others from 0. The scan
// time there is not that of this trial, so the check compares the course and not the values.
// Usage: node tools/check_timer_restart.mjs <gx3sim>
import assert from 'node:assert/strict';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_timer_restart.mjs <gx3sim>');
// Each has a label that is kept and one that is not. They lie in this order from D300, D330 and D360, two words each.
const kinds = ['LTIMER', 'LRETENTIVETIMER', 'LCOUNTER', 'TIMER', 'RETENTIVETIMER', 'COUNTER'];

const args = ['--scan-ms', '10', '--initial', 'latch', '--tree-from', 'samples/timer-restart/companion.gx3'];
await withMonitor(executable, 'samples/timer-restart.gx3', args, async ({ command, read }) => {
  // .N in the first scan before and after OUT_T and OUT_C, and in the last scan.
  const values = async () => {
    const words = await read([300, 330, 360].flatMap((start) => Array.from({ length: 24 }, (_, i) => `D${start + i}`)), 'word');
    const of = (part, label) => {
      const long = kinds[label >> 1].startsWith('L');
      const at = part * 24 + label * 2;
      return (words[at] & 0xffff) + (long ? (words[at + 1] & 0xffff) * 65536 : 0);
    };
    return kinds.map((kind, i) => ({ kind,
      kept: [0, 1, 2].map((part) => of(part, i * 2)), lost: [0, 1, 2].map((part) => of(part, i * 2 + 1)) }));
  };
  const scans = async (count) => { for (let scan = 0; scan < count; scan++) await command('step'); };
  await scans(400);
  const before = await values();
  await command('restart');
  await scans(300);
  assert.equal(Number((await read(['D98'], 'word'))[0]), 2, 'the starts, counted in a label that is kept');
  for (const [i, { kind, kept, lost }] of (await values()).entries()) {
    const stopped = before[i].kept[2];
    assert.ok(stopped > 0 && before[i].lost[2] === stopped, `${kind} runs before the restart`);
    assert.equal(kept[0], stopped, `${kind} that is kept, in the first scan`);
    assert.ok(kept[1] >= stopped && kept[2] > kept[1], `${kind} that is kept goes on`);
    assert.equal(lost[0], 0, `${kind} that is not kept, in the first scan`);
    assert.ok(lost[2] > 0 && lost[2] < kept[2], `${kind} that is not kept starts again`);
  }
});
console.log('Timer restart passed: the labels go on, or start again, as in the CPU simulator of GX Works3.');
