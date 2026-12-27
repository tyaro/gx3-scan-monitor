// Bits of a word and structures given to FBs of both types, structures and arrays that lie across each other, and
// whole arrays in a project without an FB. What a caller reads from an FB instance, and a call without port names.
// samples/<name>/build.mjs (or that of `source`) writes the XML that the GX3 of the same name was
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
  'macro-structs': [{
    // The body of the macro type assigns the whole structures and sees each write at their devices.
    ...from(100, [12, 77]), ...from(200, [11, 12, 77, 14, 15, 1, 2, 3, 4, 5]),
    // Given on to another FB: a macro type in a macro type still works on the same devices.
    ...from(120, [102, 112, 112, 112, 112, ...Array(15).fill(102)]), D240: 112, D242: 102, D244: 102, D246: 102,
    // The elements 0 and 2 of an array of structures.
    ...from(150, [3, 50, 70, 50, 3, 30, 40]), ...from(160, [3, 50, 70, 50, 3, 30, 40]),
    // Member by member, but an array in the structure at once.
    ...from(300, [1, 1, 1, 3, 4, 4]), ...from(310, [1, 0, 1, 0, 2, 0, 3, 0, 3]), ...from(330, [1, 0, 1, 0, 2, 0, 3, 0]),
  }, {}, Object.fromEntries([310, 330].flatMap((at) => [1, 1, 0, 1, 1].map((on, i) => [`M${at + i}`, on === 1])))],
  'struct-ports': [{
    // An input and an output are the structures themselves in the macro type, and copies in the subroutine type.
    ...from(100, [11, 12, 200, 1, 2, 0]), ...from(200, [11, 2, 12, 200, 1, 2, 2, 0]),
    // The same structure for both, then the four ways to give them on to another FB.
    ...from(210, [2, 2, 2, 1]), ...from(220, [2, 4, 2, 2, 2, 11, 2, 11]),
    // Elements of an array of structures. What the body leaves alone stays in the macro type only.
    ...from(120, [50, 7, 50, 21, 40, 60]), ...from(130, [0, 7, 0, 21, 40, 0]),
  }, {}, {}, {
    // Without an input or an output, the member of the instance stands for it. Only the GX3 runs these (OMITS):
    // the trial of the XML refuses an input that is left out.
    programs: ['PORTS', 'ALIAS', 'NESTS', 'LANES'],
    words: { ...from(140, [6, 6, 6, 0, 0, 6, 6, 6]), ...from(230, [5, 6, 1, 0, 5, 6, 6, 6]) },
  }],
  // The outputs that a call does not name, read from the instance after it.
  'instance-reads': [{
    ...from(100, [3, 13, 23, 33, 43, 53, 63]), ...from(110, [4, 14, 24, 34, 44, 54, 64]),
    // The macro type does not write an output with an argument to the instance.
    ...from(120, [15, 0, 0, 65]), ...from(125, [15, 15, 35, 65]),
    // It does with a retained output, and copies it to the argument after the body.
    ...from(130, [0, 6, 7]), ...from(135, [0, 6, 7]), ...from(230, [6, 7, 6, 7]),
  }, {}, {}, { programs: ['READS', 'GIVEN', 'KEEPS'] }],
  // Whole structures of an instance.
  'instance-reads-whole': [{ ...from(140, [27, 37, 47, 37]), ...from(145, [27, 37, 47, 37]) }, {}, {}, { source: 'instance-reads', programs: ['WHOLE'] }],
  // `Inst(6, D150, Kept)`: every port in the declared order.
  'instance-reads-order': [{ ...from(150, [0, 0]), ...from(230, [6, 7, 6, 7]) }, {}, {}, { source: 'instance-reads', programs: ['ORDER'] }],
  'array-copy': [{
    ...from(200, [11, 0, 0, 12, 12, 1, 1, 1, 2]), ...from(210, [4464, 1, -2, -1, 0, 0, 0, 16320]), ...from(220, [5, 6, 1, 7]),
    // Only in the first scan: WordFrom[3] is D200 + 1 before D200 is written.
  }, { D203: 1, D204: 1 }, Object.fromEntries(Array.from({ length: 20 }, (_, i) => [`M${100 + i}`, [0, 3, 17].includes(i)]))],
};

const directory = mkdtempSync(join(tmpdir(), 'gx3-bit-args-'));
try {
  for (const [name, [both, first = {}, bits = {}, converted]] of Object.entries(samples)) {
    const xml = join(directory, `${name}.xml`);
    execFileSync(process.execPath, [fileURLToPath(new URL(`../samples/${converted?.source ?? name}/build.mjs`, import.meta.url)), xml, ...(converted?.programs ?? [])]);
    for (const project of [xml, fileURLToPath(new URL(`../samples/${name}.gx3`, import.meta.url))]) {
      const words = project === xml ? both : { ...both, ...converted?.words };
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
console.log('Bit arguments, whole copies and instance reads passed: the XML and the converted GX3 give the values of GX Works3 for 3 scans.');
