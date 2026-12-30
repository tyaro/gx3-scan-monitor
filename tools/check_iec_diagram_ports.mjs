// Whole arrays and structures wired to the inputs and outputs of an FB in the LD and FBD of a PLCopen XML
// (samples/iec-diagram-ports). The macro type FB called from LD (D110 to D115) and from FBD (D120 to D125) shows what the CPU
// simulator of GX Works3 showed for the same FB and the same call. The other values were worked out by hand.
// Usage: node tools/check_iec_diagram_ports.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_diagram_ports.mjs <gx3sim>');

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-diagram-ports-'));
try {
  const xml = join(directory, 'ports.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-diagram-ports/build.mjs', import.meta.url)), xml]);
  await withMonitor(executable, xml, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      const values = (at, expected) => checkDevices(read, 'signed_word', 'D', at, expected);
      await values(110, [22, 0, 0, 40, 0, 62]);
      await values(120, [22, 0, 0, 42, 0, 64]);
      await values(130, [22, 0, 0, 42, 0, 64]);
      // The first FB gives 22, 0, 0 and 34 to the second.
      await values(140, [0, 0, 0, 1, 0, 57]);
      await values(150, [1, 2, 0, 0]);
      await values(160, [44, 0, 0, 11]);
      await values(170, [44, 0, 0, 11]);
      await values(180, [6, 6]);
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('Whole arrays and structures wired to the ports of an FB passed.');
