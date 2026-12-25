// FOR, CASE and variable indexes in the ST of a PLCopen XML run without a GX3, and in
// samples/iec-st-control.gx3, the same XML imported and converted by GX Works3 (R08EN).
// samples/iec-st-control/build.mjs writes the XML. Most of its programs are those of GX3 samples whose
// values were read from the CPU simulator of GX Works3 (check_st_for_range.mjs, check_st_case_label.mjs,
// check_st_index.mjs), and the same values are expected here.
// Not from GX Works3, but worked out by hand before the first run: MoreList, which takes the second
// VAR_IN_OUT of FB_PAIR because two variable elements of one array are refused, D160 and D161, where the
// body changes an array element used as BY, and COPY_INDEX.
// Usage: node tools/check_iec_st_control.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_st_control.mjs <gx3sim>');

const list = (changed) => Array.from({ length: 20 }, (_, i) => changed[i] ?? 200 + i);
const words = [
  // FOR_RANGE: the numbers each loop went through, one digit each, and the control variable after it.
  [100, [345, 6, 3456, 7, 0, 3, -988, 3, 234, 5, 1234, 5, 123, 4, 3456, 7, 456, 7, 2345, 6, 345, 6, 5432, 1, 234, 5, 2345, 6]],
  [140, [1357, 9, 357, 9, 7531, -1, 64, 2, 0, 1, 147, 10, 12345, 6, 357, 9, 15, 10, 963, 0]],
  [160, [1247, 11]],
  // CASE_LABEL
  [170, [9, 9, 3, 1, 9, 9, 2, 9, 2]],
  [180, [1, 1, 9, 2, 2, 9, 3, 3, 3]],
  // NEST_INDEX
  [200, [13, 14, 12, 13, 77, 12, 24, 55, 12]],
  [210, [1, 11, 11, 0]],
  // FB_INDEX: a calculated index names one element both ways, a plain one is read again after the call.
  [500, list({ 2: 1202, 6: 2205, 8: 1208, 16: 1216 })],
  [520, list({ 9: 2209, 14: 2214 })],
  [580, [3062, 63]],
  [400, [0, 0, 0, 0, 0, 109, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 110, 0, 0, 80, 7]],
  // COPY_INDEX
  [700, [20, 2, 30, 30, 10, 3]],
];

async function check(project) {
  await withMonitor(executable, project, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      for (const [first, values] of words) await checkDevices(read, 'signed_word', 'D', first, values);
    }
  });
}

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-st-control-'));
try {
  const xml = join(directory, 'control.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-st-control/build.mjs', import.meta.url)), xml]);
  await check(xml);
  await check(fileURLToPath(new URL('../samples/iec-st-control.gx3', import.meta.url)));
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC ST control passed: the XML and the GX3 match the expected values for 2 scans.');
