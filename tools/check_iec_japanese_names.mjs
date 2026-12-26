// Japanese names of a structure, its members, labels, a constant, an FB and a program in a PLCopen XML that runs
// without a GX3 (samples/iec-japanese-names), and in the GX3 that GX Works3 made of it
// (samples/iec-japanese-names.gx3). The expected values were worked out by hand, and the CPU simulator of GX Works3
// showed the same.
// Usage: node tools/check_iec_japanese_names.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_japanese_names.mjs <gx3sim>');
const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-japanese-names-'));
try {
  const xml = join(directory, 'iec-japanese-names.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-japanese-names/build.mjs', import.meta.url)), xml]);
  for (const project of [xml, fileURLToPath(new URL('../samples/iec-japanese-names.gx3', import.meta.url))]) {
    await withMonitor(executable, project, [], async ({ command, read }) => {
      for (let scan = 1; scan <= 2; scan += 1) {
        await command('step');
        await checkDevices(read, 'word', 'D', 100, [42, 42, 10, 37, scan, 1, 1]);
        await checkDevices(read, 'auto', 'M', 100, [true, true]);
      }
    });
  }
  console.log('IEC Japanese names passed: the XML and its GX3 match the CPU simulator of GX Works3.');
} finally {
  rmSync(directory, { recursive: true, force: true });
}
