// Structures whose members have device addresses run without a GX3, and the GX3 converted from the same XML gives the same values.
// samples/iec-struct-addresses/build.mjs writes the XML. The values were worked out by hand before the first run
// and are those of the CPU simulator of GX Works3 1.130 (R08EN) with the same XML imported and converted as a whole.
// Usage: node tools/check_iec_struct_addresses.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_struct_addresses.mjs <gx3sim>');

const row = (area, first, values) => Object.fromEntries(values.map((value, i) => [`${area}${first + i}`, value]));
const words = (scan) => ({
  // 70000 (low word first), 1.5
  ...row('D', 100, [4464, 1, 0, 0, 0, 0x3fc0]),
  D110: 1235, D111: 0,
  ...row('D', 120, [10, 25, 30, 0]),
  // 70001, 70002, 70003
  ...row('D', 130, [4465, 1, 4466, 1, 4467, 1, 0]),
  // PY 13, PX 6
  ...row('D', 140, [13, 6]),
  W1E: 0, W1F: -32513, W20: 0,
  ...row('D', 200, [4464, 1, 0, 0, 0, 0x3fc0]),
  ...row('D', 210, [1235, -32513]),
  ...row('D', 220, [10, 20, 30, 0]),
  ...row('D', 230, [4465, 1, 4466, 1, 4467, 1, 0]),
  ...row('D', 240, [105, 7]),
  ...row('D', 250, [4464, 1, 0]),
  ...row('D', 260, [10, 20, 30, 0, 7, 0]),
  ...row('D', 300, [1, scan]),
  ...row('D', 310, [1234, 4464, 255, -2, 1, 40]),
  // Half: 1234, 5, 70002 + Total - Total - Total, 5 + 7
  ...row('D', 316, [1234, 5, 2, 12]),
});
const bits = {
  M100: true, ...row('M', 110, [false, false, true, true, false]),
  M200: true, ...row('M', 210, [false, false, true, true, false]), M220: true,
  B1E: false, B1F: false, B20: false,
};

async function check(project) {
  await withMonitor(executable, project, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 3; scan += 1) {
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

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-struct-addresses-'));
try {
  const xml = join(directory, 'addresses.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-struct-addresses/build.mjs', import.meta.url)), xml]);
  await check(xml);
  await check(fileURLToPath(new URL('../samples/iec-struct-addresses.gx3', import.meta.url)));
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC structure addresses passed: the XML and the converted GX3 give the values of GX Works3 for 3 scans.');
