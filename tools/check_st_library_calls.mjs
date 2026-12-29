// Standard functions and function blocks called in ST of R08EN: numeric, TIME, conversion and string functions,
// most of them also as `_E` with EN TRUE, that write into arrays with devices (BOOL, INT, WORD, DINT, DWORD, REAL, LREAL
// and STRING), and SR, RS, R_TRIG, F_TRIG, CTU, CTD, CTUD, COUNTER_FB_M, TP, TON, TOF, TIMER_10_FB_M and TIMER_100_FB_M.
// The blocks are recorded for 24 scans, those with a time only after it has passed.
// The input that CTU, CTD, CTUD and COUNTER_FB_M count goes on and off in turn, so one that stays on is not compared.
// The expected words were read from the CPU simulator of GX Works3 1.130 running a project with the same statements and
// one more, of WSTRING, which gx3sim does not read.
// Of a STRING, the words up to its NUL are compared.
// Usage: node tools/check_st_library_calls.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_library_calls.mjs <gx3sim>');

const { scans, D, M } = JSON.parse(readFileSync('samples/st-library-calls/expected.json', 'utf8'));
const expected = [[D, 'D', 'word'], [M, 'M', 'auto']].map(([runs, area, kind]) =>
  [kind, runs.flatMap(({ start, words }) => words.map((word, i) => [`${area}${start + i}`, word]))]);
await withMonitor(executable, 'samples/st-library-calls.gx3', ['--scan-ms', '10'], async ({ command, read }) => {
  for (let scan = 0; scan < scans; scan++) await command('step');
  const wrong = [];
  for (const [kind, places] of expected) {
    for (let at = 0; at < places.length; at += 64) {
      const part = places.slice(at, at + 64);
      const values = await read(part.map(([name]) => name), kind);
      assert.equal(values.length, part.length, `${part[0][0]} and after`);
      for (const [i, value] of values.entries()) {
        assert.ok(typeof value === 'boolean' || Number.isInteger(value), `${part[i][0]} is ${value}`);
        if ((Number(value) & 0xffff) !== part[i][1]) wrong.push(`${part[i][0]}: ${value}, expected ${part[i][1]}`);
      }
    }
  }
  assert.deepEqual(wrong.slice(0, 20), [], `${wrong.length} values differ`);
});
const [words, bits] = expected.map(([, places]) => places.length);
console.log(`ST library calls passed: ${words} words and ${bits} bits match the CPU simulator of GX Works3.`);
