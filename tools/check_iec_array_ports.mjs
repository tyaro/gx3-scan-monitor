// Whole arrays given to the inputs and outputs of an FB in a PLCopen XML (samples/iec-array-ports).
// The table FB of the macro type (D110 to D115) shows what the CPU simulator of GX Works3 showed for the same FB and the
// same call. So do the values of ITSELF (D200 to D458): whether the body has the argument itself, or a copy.
// The other values were worked out by hand.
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
      // The body in ST, then the one in LD. The macro type has the argument itself, and the instance stays as it was.
      for (const at of [200, 220]) await checkDevices(read, 'signed_word', 'D', at, [99, 52, 53, 61, 5, 63, 98, 72, 81, 6]);
      for (const at of [240, 260]) await checkDevices(read, 'signed_word', 'D', at, [99, 52, 53, 0, 5, 0, 98, 72, 0, 6]);
      for (const at of [300, 340]) {
        await checkDevices(read, 'signed_word', 'D', at, [99, 5, 98, 6, 99, 2, 3, 11, 5, 13, 98, 22, 31, 6, 0, 0, 0, 0, 0]);
        await checkDevices(read, 'signed_word', 'D', at + 20, [99, 5, 98, 6, 99, 52, 53, 61, 5, 63, 98, 72, 81, 6, 0, 0, 0, 0, 0]);
      }
      // The subroutine type copies both ways, the elements that the body does not write as well.
      for (const at of [380, 420]) {
        await checkDevices(read, 'signed_word', 'D', at, [1, 12, 21, 32, 99, 2, 3, 0, 5, 0, 98, 22, 0, 6, 0, 5, 0, 0, 6]);
        await checkDevices(read, 'signed_word', 'D', at + 20, [51, 62, 71, 82, 99, 52, 53, 0, 5, 0, 98, 72, 0, 6, 0, 5, 0, 0, 6]);
      }
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('Whole arrays given to the inputs and outputs of an FB passed.');
