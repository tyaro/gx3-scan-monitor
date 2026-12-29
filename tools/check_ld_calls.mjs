// Calls and module access in ladders of R08P. ld-calls-units calls subroutines of a standby program with ECALL (five
// arguments, words and a bit) and ECALLP, and moves words to and from the buffer memory of an analog input module with TO,
// FROM, their P and 32-bit forms, and a direct U2\G. ld-call-counts has CALL with one, three and four arguments, and CALLP.
// The expected values were read from the CPU simulator of GX Works3 1.130 running these projects. It returns the words that
// were written to the buffer memory. What a real module writes there by itself is not compared. D92 counts every scan and
// is left out.
// Usage: node tools/check_ld_calls.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_calls.mjs <gx3sim>');

const samples = JSON.parse(readFileSync('samples/ld-calls/expected.json', 'utf8'));
let compared = 0;
for (const [sample, { scans, D, bits }] of Object.entries(samples)) {
  const args = ['--tree-from', `samples/${sample}/companion.gx3`];
  await withMonitor(executable, `samples/${sample}.gx3`, args, async ({ command, read }) => {
    for (let scan = 0; scan < scans; scan++) await command('step');
    const wrong = [];
    const compare = async (points, kind) => {
      for (let at = 0; at < points.length; at += 64) {
        const part = points.slice(at, at + 64);
        const values = await read(part.map(([name]) => name), kind);
        part.forEach(([name, value], i) => {
          if (values[i] !== value) wrong.push(`${name}: ${values[i]}, expected ${value}`);
        });
      }
      compared += points.length;
    };
    await compare(D.flatMap(({ start, words }) => words.map((word, i) => [`D${start + i}`, word])), 'word');
    await compare(Object.entries(bits), 'auto');
    assert.deepEqual(wrong.slice(0, 20), [], `${sample}: ${wrong.length} values differ`);
  });
}
console.log(`Ladder calls and module access passed: all ${compared} values match the CPU simulator of GX Works3.`);
