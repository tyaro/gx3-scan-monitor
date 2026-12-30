// The outputs of an FB instance read by the LD and FBD of a PLCopen XML (samples/iec-diagram-reads).
// A ladder with the macro type FB (D110 to D115) shows what the CPU simulator of GX Works3 showed for the same FB: the
// output wired to a device does not reach the instance, the others do. The rest was worked out by hand.
// Usage: node tools/check_iec_diagram_reads.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_diagram_reads.mjs <gx3sim>');

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-diagram-reads-'));
try {
  const xml = join(directory, 'reads.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-diagram-reads/build.mjs', import.meta.url)), xml]);
  await withMonitor(executable, xml, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 3; scan += 1) {
      await command('step');
      const values = (at, expected) => checkDevices(read, 'signed_word', 'D', at, expected);
      const outputs = [scan + 1, scan + 20, scan + 40, scan + 30];
      await values(100, [scan]);
      // Before the call of this scan, then the wired output of the macro type FB, then the instances of both types.
      await values(110, [0, scan + 1, 0, ...outputs.slice(1), ...outputs]);
      // EN was ON in the first scan only.
      await values(120, [2, 0, 11, scan + 1]);
      await values(130, outputs);
      // The array was read before the other FB wrote 99 to it.
      await values(140, [scan, scan + 1]);
      await values(170, [99, 0, 99]);
      await values(175, [scan + 30, 0, scan + 40]);
      await values(180, [scan + 10, scan + 20]);
      await checkDevices(read, 'auto', 'M', 0, [scan % 2 === 1, scan % 2 === 0]);
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('Reads of the outputs of an FB instance in LD and FBD passed.');
