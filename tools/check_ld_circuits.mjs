// Ladders with one instruction in each circuit, behind its own contact. samples/ld-circuits has one file of inputs and
// expected values for each project of the same name, so a new project needs no change here.
// A run sets the words and bits the circuits read before the first scan. The contacts are off in that scan and on in the
// second one, except those in `off`: comparisons whose result takes the place of the contact, which start from OFF, and
// circuits that did not run in GX Works3 either.
// The expected values were read from the CPU simulator of GX Works3 1.130 after one scan with the same contacts on and the
// same inputs. Every word and bit in the range of the circuits is compared, so writing outside the result is noticed too.
// Left out are the ranges of circuits whose result is no fixed value there: random numbers, the clock, timers and rotary
// table control read at another moment, and the address that ADRSET gives.
// Some circuits leave their initial values there. They are compared without showing that they ran.
// Usage: node tools/check_ld_circuits.mjs <gx3sim>
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_circuits.mjs <gx3sim>');

const wordsOf = (blocks) => blocks.flatMap(({ start, words }) => words.map((word, i) => [`D${start + i}`, word]));
const bitsOf = (blocks) => blocks.flatMap(({ start, bits }) => [...bits].map((bit, i) => [`M${start + i}`, bit === '1']));

const folder = mkdtempSync(join(tmpdir(), 'gx3-circuits-'));
let compared = 0;

async function check(sample, { contacts: [first, end], off = [], input, D, M }) {
  const values = join(folder, `${sample}.txt`);
  const set = [...wordsOf(input.D), ...bitsOf(input.M).filter(([, on]) => on).map(([name]) => [name, 1])];
  writeFileSync(values, set.map(([name, value]) => `${name}=${value}\n`).join(''));
  const contacts = Array.from({ length: end - first }, (_, i) => ({ name: `M${first + i}`, value: !off.includes(first + i) }));
  const companion = `samples/${sample}/companion.gx3`;
  const args = ['--set-file', values, ...(existsSync(companion) ? ['--tree-from', companion] : []),
    ...contacts.flatMap(({ name }) => ['--manual-input', name])];
  await withMonitor(executable, `samples/${sample}.gx3`, args, async ({ command, read }) => {
    await command('step');
    for (let at = 0; at < contacts.length; at += 50) await command('reserve', contacts.slice(at, at + 50));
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

try {
  const files = readdirSync('samples/ld-circuits').filter((file) => file.endsWith('.json'));
  assert.ok(files.length > 0, 'no expected values');
  for (const file of files) {
    const { runs } = JSON.parse(readFileSync(join('samples/ld-circuits', file), 'utf8'));
    assert.ok(runs.length > 0, file);
    for (const run of runs) await check(file.replace(/\.json$/, ''), run);
  }
  console.log(`Ladder circuits passed: all ${compared} values of ${files.length} projects match the CPU simulator of GX Works3.`);
} finally {
  rmSync(folder, { recursive: true, force: true });
}
