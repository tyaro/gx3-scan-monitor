// Structures (nested, in arrays, with array members) of a PLCopen XML run without a GX3, and of
// samples/iec-structs.gx3, the same XML imported and converted by GX Works3 (R08EN).
// samples/iec-structs/build.mjs writes the XML. The expected values were worked out from the
// source by hand before the first run.
// Usage: node tools/check_iec_structs.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_structs.mjs <gx3sim>');

async function check(project) {
  await withMonitor(executable, project, ['--set', 'D100=5'], async ({ command, read }) => {
    for (let scan = 1; scan <= 5; scan += 1) {
      await command('step');
      await checkDevices(read, 'signed_word', 'D', 10, [
        scan, // Lanes[0] keeps its own ID
        2 * scan - 5, // a nested structure copied from an array member
        scan + 7, // the function block changed Lanes[2] alone
        4 * scan - 5,
        scan, // the array of structures inside the function block is kept
        scan, 2 * scan - 5, 5, // Spare was copied before the call
      ]);
      await checkDevices(read, 'auto', 'M', 10, [scan >= 4, false]);
    }
  });
}

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-structs-'));
try {
  const xml = join(directory, 'structs.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-structs/build.mjs', import.meta.url)), xml]);
  await check(xml);
  await check(fileURLToPath(new URL('../samples/iec-structs.gx3', import.meta.url)));
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC structures passed: the XML and the GX3 match the expected values for 5 scans.');
