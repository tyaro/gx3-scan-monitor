// Bits of a word given to FBs of both types, structures and arrays that lie across each other, and whole arrays
// in a project without an FB.
// samples/bit-args/build.mjs and samples/array-copy/build.mjs write the XML that the GX3 of the same name was
// imported and converted from. The XML and the GX3 both run here.
// The values were worked out before GX Works3 ran and are those of its CPU simulator (1.130, R08EN).
// Usage: node tools/check_bit_args.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_bit_args.mjs <gx3sim>');

const from = (first, values) => Object.fromEntries(values.map((value, i) => [`D${first + i}`, value]));
const samples = {
  'bit-args': [{
    // The macro type works on the arguments: the body sees its own bOut in the word, and its write to the word
    // clears bGo and is not undone.
    ...from(100, [6, 2, 2, 16, 0, 4, 1, 2, 16, -16383]),
    // The subroutine type copies them.
    ...from(110, [4, 2, 1, 18, 0, 4, 1, 1, 16, -16383]),
    // A structure with Run and Trip on bits of Whole: H100 clears Run in the macro type only.
    ...from(120, [3, 2, 256, 2, 1, 257]),
    ...from(30, [16, 0, 256]), ...from(40, [16, 0, 257]),
    // A structure is copied member by member, an array at once.
    ...from(60, [1, 1, 1]), ...from(64, [1, 1]), ...from(70, [1, 1, 2, 3, 4]), ...from(80, [2, 3, 4, 5, 5]),
  }],
  'array-copy': [{
    ...from(200, [11, 0, 0, 12, 12, 1, 1, 1, 2]), ...from(210, [4464, 1, -2, -1, 0, 0, 0, 16320]), ...from(220, [5, 6, 1, 7]),
    // Only in the first scan: WordFrom[3] is D200 + 1 before D200 is written.
  }, { D203: 1, D204: 1 }, Object.fromEntries(Array.from({ length: 20 }, (_, i) => [`M${100 + i}`, [0, 3, 17].includes(i)]))],
};

const directory = mkdtempSync(join(tmpdir(), 'gx3-bit-args-'));
try {
  for (const [name, [words, first = {}, bits = {}]] of Object.entries(samples)) {
    const xml = join(directory, `${name}.xml`);
    execFileSync(process.execPath, [fileURLToPath(new URL(`../samples/${name}/build.mjs`, import.meta.url)), xml]);
    for (const project of [xml, fileURLToPath(new URL(`../samples/${name}.gx3`, import.meta.url))]) {
      await withMonitor(executable, project, [], async ({ command, read }) => {
        for (let scan = 1; scan <= 3; scan += 1) {
          await command('step');
          for (const [expected, type] of [[scan === 1 ? { ...words, ...first } : words, 'signed_word'], [bits, 'auto']]) {
            const names = Object.keys(expected);
            if (!names.length) continue;
            const shown = await read(names, type);
            names.forEach((device, i) => assert.equal(shown[i], expected[device], `${project}: ${device}, scan ${scan}`));
          }
        }
      });
    }
  }
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('Bit arguments and whole copies passed: the XML and the converted GX3 give the values of GX Works3 for 3 scans.');
