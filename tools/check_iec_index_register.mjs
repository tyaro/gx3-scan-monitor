// Devices that an index register moves (D200Z0, W100Z0, M200Z1) in the ST of a PLCopen XML that runs without a GX3.
// samples/iec-index-register/build.mjs writes the XML, and GX Works3 1.130 converted it to samples/iec-index-register.gx3.
// The expected values were worked out by hand. Those of D and M are also those of the CPU simulator of GX Works3; B and W were not read there.
// Usage: node tools/check_iec_index_register.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_index_register.mjs <gx3sim>');
const file = (path) => fileURLToPath(new URL(path, import.meta.url));
const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-index-register-'));
try {
  const xml = join(directory, 'index.xml');
  execFileSync(process.execPath, [file('../samples/iec-index-register/build.mjs'), xml]);
  for (const project of [xml, file('../samples/iec-index-register.gx3')]) await withMonitor(executable, project, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      await checkDevices(read, 'signed_word', 'D', 100, [11, 12, 5, 12, 20, 33, 15, 12, 1, 240, -16, 1, 7]);
      await checkDevices(read, 'signed_word', 'D', 203, [11, 5]);
      await checkDevices(read, 'signed_word', 'D', 210, [1, 2, 5, 10]);
      await checkDevices(read, 'signed_word', 'D', 225, [-16]);
      assert.deepEqual(await read(['M100', 'M101', 'M102', 'M200', 'M205', 'B10', 'B15'], 'auto'), [true, false, true, false, true, false, false]);
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC index registers passed: words and bits of an XML and of its GX3 move with Z (D and M compared with GX Works3).');
