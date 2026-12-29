// Shifts, comparisons with a result in three bits, and other instructions in ladders of R08EN. ld-shift has the shifts by
// bits, words and devices, SMOV, DSWAP, SQRT, CRC, CCD, SERMM, TZCP and HOURM. ld-compare has CMP and ZCP of every width.
// Each circuit runs one instruction behind its own contact, M101 and up. The words and bits it reads are set before the
// first scan, the contacts are off in that scan, and all are on in the second one.
// The expected values were read from the CPU simulator of GX Works3 1.130 after one scan with the same contacts on and the
// same inputs. Every word and bit in the range of the circuits is compared, so writing outside the result is noticed too.
// BON, DBON and TCMP leave their initial values there, so they are compared without showing that they ran.
// Usage: node tools/check_ld_shift_compare.mjs <gx3sim>
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_shift_compare.mjs <gx3sim>');

const wordsOf = (blocks) => blocks.flatMap(({ start, words }) => words.map((word, i) => [`D${start + i}`, word]));
const bitsOf = ({ start, bits }) => [...bits].map((bit, i) => [`M${start + i}`, bit === '1']);

const samples = JSON.parse(readFileSync('samples/ld-shift-compare/expected.json', 'utf8'));
const folder = mkdtempSync(join(tmpdir(), 'gx3-shift-'));
let compared = 0;
try {
  for (const [sample, { gates: [first, end], input, D, M }] of Object.entries(samples)) {
    const values = join(folder, `${sample}.txt`);
    const set = [...wordsOf(input.D), ...bitsOf(input.M).filter(([, on]) => on).map(([name]) => [name, 1])];
    writeFileSync(values, set.map(([name, value]) => `${name}=${value}\n`).join(''));
    const contacts = Array.from({ length: end - first }, (_, i) => `M${first + i}`);
    const args = ['--set-file', values, ...contacts.flatMap((name) => ['--manual-input', name])];
    await withMonitor(executable, `samples/${sample}.gx3`, args, async ({ command, read }) => {
      await command('step');
      for (let at = 0; at < contacts.length; at += 50) {
        await command('reserve', contacts.slice(at, at + 50).map((name) => ({ name, value: true })));
      }
      await command('step');
      const wrong = [];
      for (const [points, kind] of [[wordsOf(D), 'word'], [bitsOf(M), 'auto']]) {
        for (let at = 0; at < points.length; at += 64) {
          const part = points.slice(at, at + 64);
          const actual = await read(part.map(([name]) => name), kind);
          part.forEach(([name, value], i) => {
            if (actual[i] !== value) wrong.push(`${name}: ${actual[i]}, expected ${value}`);
          });
        }
        compared += points.length;
      }
      assert.deepEqual(wrong.slice(0, 20), [], `${sample}: ${wrong.length} values differ`);
    });
  }
} finally {
  rmSync(folder, { recursive: true, force: true });
}
console.log(`Ladder shifts and comparisons passed: all ${compared} values match the CPU simulator of GX Works3.`);
