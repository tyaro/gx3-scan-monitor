// Structures of BOOL only inside a structure with word addresses and bit designation, and expressions as inputs of
// function blocks (ST of R08EN).
// Program P8A writes one member at a time, with constant and with variable indexes, and copies the words of the structures
// to D4000 and later. Program P8C calls R_TRIG_E and CTU_E with EN on and off, reads their inputs from outside while EN is
// off, and calls CTU and R_TRIG with expressions as inputs. P8D converts BCD values to strings in its 301st scan.
// The expected values were read from the CPU simulator of GX Works3 1.130 running this project. The device memory that it
// left in the project was taken out of the sample, so the trial does not start with these values.
// The program goes on to convert short strings to DINT, which the trial does not support, so this stops before that. The
// timers of P8B are not compared here (tools/check_timer_ticks.mjs compares their rules).
// Usage: node tools/check_st_bool_members.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_bool_members.mjs <gx3sim>');

const { D, M } = JSON.parse(readFileSync('samples/st-bool-members/expected.json', 'utf8'));
const expected = [
  ...D.flatMap(({ start, words }) => words.map((value, i) => [`D${start + i}`, value])),
  ...M.flatMap(({ start, bits }) => [...bits].map((value, i) => [`M${start + i}`, Number(value)])),
];
await withMonitor(executable, 'samples/st-bool-members.gx3', ['--scan-ms', '10'], async ({ command, read }) => {
  for (let scan = 0; scan < 301; scan++) await command('step');
  const wrong = [];
  for (const [kind, format] of [['D', 'signed_word'], ['M', 'auto']]) {
    const wanted = expected.filter(([device]) => device.startsWith(kind));
    for (let from = 0; from < wanted.length; from += 120) {
      const part = wanted.slice(from, from + 120);
      const actual = (await read(part.map(([device]) => device), format)).map(Number);
      part.forEach(([device, value], i) => {
        if (actual[i] !== value) wrong.push(`${device}: ${actual[i]}, expected ${value}`);
      });
    }
  }
  assert.deepEqual(wrong, [], `${wrong.length} values differ`);
});
console.log(`ST structures of BOOL and FB input expressions passed: ${expected.length} values match the CPU simulator of GX Works3.`);
