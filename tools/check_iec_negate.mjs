// `-` before a name, a call or parentheses in the ST of a PLCopen XML that runs without a GX3.
// D100 and D101 (`-nMin` and `-(nMin)` of -32768) were read from the CPU simulator of GX Works3 1.130
// running the same statements on R08EN. The other values were worked out by hand before the first run.
// Usage: node tools/check_iec_negate.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_negate.mjs <gx3sim>');

// D117 counts the loop from -2 to 2 and is cleared at the end; D121 keeps the digits.
const words = [-32768, -32768, -7, -5, 9, -5, -15, -3, -1, -8, -6, -4, 7, -31, 7, 1, 5, 0, -7, 254, 1, 12345];
const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-negate-'));
try {
  const xml = join(directory, 'negate.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-negate/build.mjs', import.meta.url)), xml]);
  await withMonitor(executable, xml, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      await checkDevices(read, 'signed_word', 'D', 100, words);
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC ST negation passed.');
