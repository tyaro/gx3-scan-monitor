// BOOL labels and members on a bit of a word, and two members on one address, share the device with the program.
// samples/label-word-bits/build.mjs writes the XML that samples/label-word-bits.gx3 was imported and converted from.
// Both run here.
// The values were worked out by hand before the first run and are those of the CPU simulator of GX Works3 1.130 (R08EN).
// Usage: node tools/check_label_word_bits.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_label_word_bits.mjs <gx3sim>');

const expected = {
  // H8004, the shared word, the bit 3 of D14
  D10: -32764, D11: 8, D12: 0, D13: 0, D14: 8,
  // The copy: Whole gives H8004, then Run clears bit 2 and Trip sets bit 1
  D15: -32766, D16: 8, D17: 8,
  // H8101, then the bits read back through the labels
  D20: -32511, D21: 2, D22: 1, D23: 1056, D24: 1024, D25: 8, D26: 8,
  W1E: 0, W1F: 1024, W20: 0,
};
const names = Object.keys(expected);
const check = (project) => withMonitor(executable, project, [], async ({ command, read }) => {
  for (let scan = 1; scan <= 3; scan += 1) {
    await command('step');
    const shown = await read(names, 'signed_word');
    names.forEach((name, i) => assert.equal(shown[i], expected[name], `${name}, scan ${scan}`));
  }
});

const directory = mkdtempSync(join(tmpdir(), 'gx3-label-word-bits-'));
try {
  const xml = join(directory, 'word-bits.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/label-word-bits/build.mjs', import.meta.url)), xml]);
  await check(xml);
  await check(fileURLToPath(new URL('../samples/label-word-bits.gx3', import.meta.url)));
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('Labels on word bits passed: the XML and the converted GX3 give the values of GX Works3 for 3 scans.');
