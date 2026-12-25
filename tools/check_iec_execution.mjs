// Initial execution type programs of an IEC XML run in the first scan, alone and in their order; the scan
// programs start with the second one, and a standby program does not run.
// samples/iec-execution/build.mjs writes the XML and says what each device shows.
// Usage: node tools/check_iec_execution.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_execution.mjs <gx3sim>');

// The values after `scans` scan programs have run.
const words = (scans) => {
  const ran = Number(scans > 0);
  return [
    // INIT_A: runs, place in the order, runs of SCAN_A before it, scans with SM402 ON and with SM403 OFF
    [100, [1, 1, 0, 1, 1]],
    // INIT_B
    [110, [1, 2]],
    // SCAN_A, with the runs of INIT_A before it
    [200, [scans, 3 * ran, ran, ran, ran]],
    [211, [4 * ran]],
    [99, [scans]],
    [300, [0]],
  ];
};
const bits = (scans) => [
  [100, [true, false]], [110, [true, false]],
  [200, [scans > 0, false, false, scans > 1]], [210, [scans > 0, false]],
];

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-execution-'));
try {
  const xml = join(directory, 'execution.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-execution/build.mjs', import.meta.url)), xml]);
  await withMonitor(executable, xml, ['--initial', 'latch'], async ({ command, read, project }) => {
    assert.equal((await project()).diagnostics[0], '5 SPARE: standby');
    for (const again of [null, 'restart', 'reset']) {
      if (again) await command(again);
      for (let scans = 0; scans <= 3; scans += 1) {
        await command('step');
        for (const [first, values] of words(scans)) await checkDevices(read, 'signed_word', 'D', first, values);
        for (const [first, values] of bits(scans)) await checkDevices(read, 'auto', 'M', first, values);
      }
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC execution types passed: the initial programs run once, before the first scan of the others.');
