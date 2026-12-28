// Process control instructions in ladders of R08P. ld-process has S.IN, S.PHPL, S.2PID, S.AT1, S.ENG, S.IENG, S.SQR, S.ADD,
// S.SUB, S.MUL, S.DIV, S.TPC, S.FG, S.LLAG and S.VLMT1. ld-process2 has the rate alarm of S.PHPL, S.2PID with periods of
// five, two and one calls and cascaded, S.AT1 up to its result, BKCMP>=P_U, and MAX and MIN over no points.
// Both programs record their outputs and work words in D for 24 and 48 scans. The expected words were read from the CPU
// simulator of GX Works3 1.130 running these projects, and every word is compared, REAL to the last bit.
// Usage: node tools/check_ld_process.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_process.mjs <gx3sim>');

const samples = JSON.parse(readFileSync('samples/ld-process/expected.json', 'utf8'));
let compared = 0;
for (const [sample, { scans, D }] of Object.entries(samples)) {
  await withMonitor(executable, `samples/${sample}.gx3`, [], async ({ command, read }) => {
    for (let scan = 0; scan < scans; scan++) await command('step');
    const wrong = [];
    for (const { start, words } of D) {
      for (let at = 0; at < words.length; at += 64) {
        const names = words.slice(at, at + 64).map((_, i) => `D${start + at + i}`);
        const values = await read(names, 'word');
        assert.equal(values.length, names.length, `${sample}: ${names[0]} and after`);
        for (const [i, value] of values.entries()) {
          assert.ok(Number.isInteger(value), `${sample}: ${names[i]} is ${value}`);
          if (value !== words[at + i]) wrong.push(`${names[i]}: ${value}, expected ${words[at + i]}`);
        }
      }
      compared += words.length;
    }
    assert.deepEqual(wrong.slice(0, 20), [], `${sample}: ${wrong.length} words differ`);
  });
}
console.log(`Ladder process control passed: all ${compared} words match the CPU simulator of GX Works3.`);
