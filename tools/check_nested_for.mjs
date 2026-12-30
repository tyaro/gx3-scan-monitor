// FOR inside FOR (R08EN): counts that change or are not positive, BREAK out of one and of two loops, and 16 levels.
// The values were read from the CPU simulator of GX Works3 1.130. The program runs its loops in the first scan only.
// With a 17th level, that simulator stops at the FOR with error 3361H; this trial stops with for_depth.
// Usage: node tools/check_nested_for.mjs <gx3sim>
import assert from 'node:assert/strict';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_nested_for.mjs <gx3sim>');

const expected = {
  // 3 turns of 4
  D0: 12, D1: 3,
  // The outer loop sets the inner count to 1, 2 and 3.
  D10: 3, D11: 6,
  // Counts of 0 and -5 run the loop once, in each of 2 outer turns.
  D20: 2, D21: 2,
  // A count changed inside its own loop does not change the turns that are left.
  D30: 9, D31: 2, D32: 6,
  // BREAK in the second of 5 inner turns: 4 are left, and all 3 outer turns run.
  D40: 4, D41: 3, D42: 2, D43: 3,
  // One BREAK for the inner loop and another for the outer one, in its second of 4 turns
  D50: 2, D51: 8, D52: 5, D53: 3, D54: 1, D55: 1,
  // 16 levels
  D60: 16,
  // The marks written, and no CPU error
  D91: 24, D92: 0,
};
// Marks left on the way: 1 and 2 in the outer and inner loop of the first pair, 3 in the second, 4 before the BREAK.
const order = [...'122221222212222333333444'].map(Number);

await withMonitor(executable, 'samples/nested-for.gx3', [], async ({ command, read }) => {
  for (let scan = 0; scan < 3; scan++) await command('step');
  const names = Object.keys(expected);
  const values = (await read(names, 'word')).map(Number);
  assert.deepEqual(Object.fromEntries(names.map((name, i) => [name, values[i]])), expected);
  const marks = await read([...order, 0].map((_, i) => `D${1000 + i}`), 'word');
  assert.deepEqual(marks.map(Number), [...order, 0]);
  console.log(`${names.length} values and ${order.length} marks agree with GX Works3`);
});
