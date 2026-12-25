// Global labels and constants of a PLCopen XML run without a GX3.
// samples/iec-globals/build.mjs writes the XML. FOR_START, FOR_STEP and CASE_LABEL are programs of a GX3
// sample whose values were read from the CPU simulator of GX Works3 (check_st_case_label.mjs), and the same
// values are expected here. The values of BASE_INDEX are those of check_iec_st_control.mjs, and the ones
// of SHARE_A and SHARE_B were worked out by hand before the first run.
// Usage: node tools/check_iec_globals.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_globals.mjs <gx3sim>');

const list = (changed) => Array.from({ length: 20 }, (_, i) => changed[i] ?? 200 + i);
const words = (scan) => [
  [100, [345, 6, 3456, 7, 0, 3, -988, 3, 234, 5, 1234, 5, 123, 4, 3456, 7, 456, 7, 2345, 6, 345, 6, 5432, 1, 234, 5, 2345, 6]],
  [140, [1357, 9, 357, 9, 7531, -1, 64, 2, 0, 1, 147, 10, 12345, 6, 357, 9, 15, 10, 963, 0]],
  [170, [9, 9, 3, 1, 9, 9, 2, 9, 2]],
  [180, [1, 1, 9, 2, 2, 9, 3, 3, 3]],
  // BASE_INDEX
  [500, list({ 2: 1202, 6: 2205, 8: 1208, 16: 1216 })],
  [520, list({ 9: 2209, 14: 2214 })],
  [580, [3062, 63]],
  [400, [0, 0, 0, 0, 0, 109, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 110, 0, 0, 80, 7]],
  // SHARE_A: each FB instance counts up to its own constant, and Wide and Ratio go on from the last scan.
  [600, [Math.min(scan, 3), scan === 1 ? 1 : 2, scan === 2 ? 1 : 2, 24]],
  // SHARE_B: both instances add to one Total.
  [610, [Math.min(scan, 3), 2 * scan, 9, 4, 34, 0]],
];

async function check(project) {
  await withMonitor(executable, project, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 4; scan += 1) {
      await command('step');
      for (const [first, values] of words(scan)) await checkDevices(read, 'signed_word', 'D', first, values);
    }
  });
}

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-globals-'));
try {
  const xml = join(directory, 'globals.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-globals/build.mjs', import.meta.url)), xml]);
  await check(xml);
  await check(fileURLToPath(new URL('../samples/iec-globals.gx3', import.meta.url)));
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC globals passed: the XML and the GX3 match the expected values for 4 scans.');
