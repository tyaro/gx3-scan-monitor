// Whole arrays given to the inputs and outputs of an FB in a PLCopen XML (samples/iec-array-ports).
// The table FB of the macro type (D110 to D115) shows what the CPU simulator of GX Works3 showed for the same FB and the
// same call. The other values were worked out by hand.
// Usage: node tools/check_iec_array_ports.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_array_ports.mjs <gx3sim>');

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-array-ports-'));
try {
  const xml = join(directory, 'ports.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-array-ports/build.mjs', import.meta.url)), xml]);
  await withMonitor(executable, xml, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      await checkDevices(read, 'signed_word', 'D', 100, [11, 22, 33, 44]);
      for (const at of [110, 120]) await checkDevices(read, 'signed_word', 'D', at, [22, 0, 0, 38, 0, 60]);
      for (const at of [130, 140]) await checkDevices(read, 'signed_word', 'D', at, [22, 0, 0, 39, 0, 61]);
      for (const at of [150, 160]) await checkDevices(read, 'signed_word', 'D', at, [4, 0, 1, 2]);
      await checkDevices(read, 'signed_word', 'D', 170, [211, 22, 33, 44]);
      await checkDevices(read, 'signed_word', 'D', 180, [111, 11, 211, 211]);
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('Whole arrays given to the inputs and outputs of an FB passed.');
