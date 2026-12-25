// Global labels with device addresses run without a GX3, and the GX3 converted from the same XML gives the same values.
// samples/iec-addresses/build.mjs writes the XML; samples/iec-addresses.gx3 is it imported into GX Works3
// (R08EN) and converted as a whole. CASE_LABEL, IO_* and ORDER are programs of GX3 samples
// whose values were read from the CPU simulator of GX Works3 (check_st_case_label.mjs, check_st_index.mjs),
// and the same values are expected here. The values of TYPES and SHOW were worked out by hand before the
// first run.
// Usage: node tools/check_iec_addresses.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_addresses.mjs <gx3sim>');

const row = (area, first, values) => Object.fromEntries(values.map((value, i) => [`${area}${first + i}`, value]));
const words = (scan) => ({
  ...row('D', 170, [9, 9, 3, 1, 9, 9, 2, 9, 2]),
  ...row('D', 180, [1, 1, 9, 2, 2, 9, 3, 3, 3]),
  ...row('D', 100, Array.from({ length: 20 }, (_, i) => 100 + i)),
  ...row('D', 500, Array.from({ length: 20 }, (_, i) => ({ 2: 1202, 6: 2205 })[i] ?? 200 + i)),
  ...row('D', 400, [0, 0, 0, 0, 0, 109, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 110, 0, 0, 80, 7]),
  // TYPES
  ...row('D', 600, [5, 6, 7, 0, 0, scan]),
  // 70000 and 280000, low word first
  ...row('D', 620, [4464, 1, 17856, 4]),
  // 1.5 and 3.0
  ...row('D', 630, [0, 0x3fc0, 0, 0x4040]),
  ...row('D', 640, [5, 6, 7, 0, 0, 2]),
  W1D: 0, W1E: 10, W1F: 11, W20: 12, W21: 13, W22: 0,
  ...row('D', 650, [4464, 12, 7 + scan, 1]),
});
const bits = {
  ...row('M', 500, Array.from({ length: 10 }, (_, i) => i === 3)),
  ...row('M', 600, [true, false, true, false]),
  B1E: false, B1F: false, B20: true, B21: false,
};

async function check(project) {
  await withMonitor(executable, project, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 4; scan += 1) {
      await command('step');
      for (const [kind, expected] of [['signed_word', words(scan)], ['auto', bits]]) {
        const names = Object.keys(expected);
        for (let at = 0; at < names.length; at += 32) {
          const part = names.slice(at, at + 32);
          const shown = await read(part, kind);
          part.forEach((name, i) => assert.equal(shown[i], expected[name], `${name}, scan ${scan}`));
        }
      }
    }
  });
}

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-addresses-'));
try {
  const xml = join(directory, 'addresses.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-addresses/build.mjs', import.meta.url)), xml]);
  await check(xml);
  await check(fileURLToPath(new URL('../samples/iec-addresses.gx3', import.meta.url)));
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC addresses passed: the XML and the converted GX3 give the expected values for 4 scans.');
