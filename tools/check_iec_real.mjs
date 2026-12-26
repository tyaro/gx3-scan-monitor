// REAL constants written in the ST of a PLCopen XML (samples/iec-real), such as 1.5, -2.25 and 1.5E-3.
// The expected values were worked out by hand: a constant is the nearest REAL, and every operation rounds to REAL.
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
const shown = [1.5, -2.25, 1500, 0.0015, 0.1, 16777216, 25, 2.5, 7.75, 2.5, 0.375, 3.5, 3.4028235e38, 1.17549435e-38, real(0.3) - real(0.1), 0];
// Lower word first.
const words = shown.flatMap((value) => [...new Uint16Array(Float32Array.of(value).buffer)]);
// In REAL, 0.1 + 0.2 is 0x3e99999a, the REAL nearest to 0.3.
const same = [true, true, false, true, false, false, real(real(0.1) + real(0.2)) === real(0.3), true];

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-real-'));
try {
  const xml = join(directory, 'real.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-real/build.mjs', import.meta.url)), xml]);
  await withMonitor(executable, xml, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      await checkDevices(read, 'word', 'D', 100, words);
      await checkDevices(read, 'auto', 'M', 100, same);
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC REAL constants passed.');
