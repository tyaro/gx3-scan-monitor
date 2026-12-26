// REAL constants written in the ST of a PLCopen XML (samples/iec-real), such as 1.5, -2.25 and 1.5E-3.
// The CPU simulator of GX Works3 showed the expected values. A constant is rounded to REAL and then to seven digits, so
// 16777217.0 is 16777220. samples/iec-real.gx3 is that XML imported into GX Works3 and converted.
// Usage: node tools/check_iec_real.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_real.mjs <gx3sim>');

const real = Math.fround;
const shown = [1.5, -2.25, 1500, 0.0015, 0.1, 16777220, 25, 2.5, 7.75, 2.5, 0.375, 3.5, 3.402823e38, 1.18e-38, real(0.3) - real(0.1), 0];
// Lower word first.
const words = shown.flatMap((value) => [...new Uint16Array(Float32Array.of(value).buffer)]);
// In REAL, 0.1 + 0.2 is 0x3e99999a, the REAL nearest to 0.3.
const same = [true, true, false, true, false, false, real(real(0.1) + real(0.2)) === real(0.3), true];

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-real-'));
try {
  const xml = join(directory, 'real.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-real/build.mjs', import.meta.url)), xml]);
  for (const project of [xml, fileURLToPath(new URL('../samples/iec-real.gx3', import.meta.url))]) {
    await withMonitor(executable, project, [], async ({ command, read }) => {
      for (let scan = 1; scan <= 2; scan += 1) {
        await command('step');
        await checkDevices(read, 'word', 'D', 100, words);
        await checkDevices(read, 'auto', 'M', 100, same);
      }
    });
  }
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC REAL constants passed.');
