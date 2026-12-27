// A PLCopen XML with ST, LD and FBD bodies (samples/iec-tank-pump) and the GX3 made from it for an R04CPU. The bodies
// were written by --write-plcopen-bodies and only converted in GX Works3. Both must give the values worked out by hand.
// The CPU simulator of GX Works3 showed the same ones for the same inputs, except for D6110 and D6122: they count
// scans, so a CPU that keeps scanning has no value to compare.
// Usage: node tools/check_iec_tank_pump.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_tank_pump.mjs <gx3sim>');

// One entry for each scan, from END 0.
const inputs = {
  D6000: [40, 100, 300, 400, 30, 200, -30],
  M6000: [0, 1, 0, 0, 0, 1, 1],
  M6001: [0, 0, 0, 0, 0, 1, 1],
};
const words = {
  6100: [10, 25, 75, 100, 7, 50, -7],
  6101: [1, 2, 2, 3, 1, 2, 1],
  6102: [10, 25, 75, 100, 100, 100, 100],
  6110: [1, 2, 3, 3, 4, 5, 6],
  6120: [20, 35, 85, 110, 17, 60, 3],
  6121: [0, 0, 0, 0, 93, 50, 107],
  6122: [1, 3, 5, 8, 9, 11, 12],
};
const bits = {
  6010: [1, 0, 0, 0, 1, 0, 1],
  6011: [0, 0, 0, 1, 0, 0, 0],
  6012: [0, 0, 0, 0, 1, 1, 1],
  6013: [1, 1, 0, 0, 1, 0, 1],
  6020: [0, 1, 1, 0, 0, 0, 0],
  6021: [1, 1, 1, 0, 1, 1, 1],
};
const set = ['--scan-ms', '10', '--initial', 'zero', ...Object.entries(inputs).flatMap(([device, values]) =>
  values.flatMap((value, scan) => ['--set-at', `${(scan / 100).toFixed(2)}:${device}=${value}`]))];

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-tank-pump-'));
try {
  const xml = join(directory, 'tank-pump.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-tank-pump/build.mjs', import.meta.url)), xml]);
  const sample = (name) => fileURLToPath(new URL(`../samples/iec-tank-pump${name}`, import.meta.url));
  // The GX3 has three program files of the same shape, so its project tree is needed to tell them apart.
  for (const [project, ...tree] of [[xml], [sample('.gx3'), '--tree-from', sample('/companion.gx3')]]) {
    await withMonitor(executable, project, [...tree, ...set], async ({ command, read }) => {
      for (let scan = 0; scan < inputs.D6000.length; scan += 1) {
        await command('step');
        for (const [at, values] of Object.entries(words)) await checkDevices(read, 'word', 'D', Number(at), [values[scan] & 0xffff]);
        for (const [at, values] of Object.entries(bits)) await checkDevices(read, 'auto', 'M', Number(at), [values[scan] === 1]);
      }
    });
  }
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC tank and pump passed.');
