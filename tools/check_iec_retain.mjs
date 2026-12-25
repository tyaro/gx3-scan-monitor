// Retained variables of an IEC XML keep their values over a CPU restart; the others and the devices start from 0.
// samples/iec-retain/build.mjs writes the XML. P_LOCAL and P_FB are the programs of samples/retain-local with
// INT for WORD: retain-local.gx3, whose values after STOP and RESET were read from the CPU simulator of
// GX Works3, has to give the same values at the same devices. samples/iec-retain.gx3 is the XML imported into
// GX Works3 and converted; its values before and after STOP and RESET were read from the CPU simulator too.
// Usage: node tools/check_iec_retain.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_retain.mjs <gx3sim>');
const file = (path) => fileURLToPath(new URL(path, import.meta.url));

const sum = (base, steps) => steps.map((step) => (step === null ? 0 : base + step));
const shared = {
  written: [[100, [11, 12, 13, 21, 22, 23]], [110, sum(100, [1, 2, 3, 4, 5, 6, 7, 8])], [130, [501, 504, 508]]],
  kept: [[100, [11, 12, 13, 0, 0, 0]], [110, sum(100, [1, 2, 3, null, null, null, null, 8])], [130, [501, 0, 508]]],
};
// 70000, 1.5, 70001 (low word first), 41 and the number of scans since the values were last lost.
const types = (scans) => [4464, 1, 0, 0x3fc0, 4465, 1, 41, scans];
const own = {
  written: (scan) => [[120, sum(300, [1, 2, 3, 4, 5, 6, 7, 8])], [200, types(scan)], [210, types(scan)], [160, [31]]],
  kept: (scan, before) => [[120, sum(300, [1, 2, 3, null, null, null, null, 8])], [200, types(before + scan)],
    [210, [0, 0, 0, 0, 0, 0, 0, scan]], [160, [0]]],
};

async function check(project, initial, iec) {
  await withMonitor(executable, project, ['--initial', initial], async ({ command, read }) => {
    const words = async (rows) => {
      for (const [first, values] of rows) await checkDevices(read, 'signed_word', 'D', first, values);
    };
    // The bits of the types, then M500, L500 and B500.
    const bits = async (keep, lose, devices) => {
      if (!iec) return;
      assert.deepEqual(await read(['M200', 'M210', 'M160', 'M161', 'M162'], 'auto'), [keep, lose, ...devices]);
    };
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      await words([...shared.written, ...(iec ? own.written(scan) : [])]);
      await bits(true, true, [true, true, true]);
    }
    if (initial === 'zero') {
      await assert.rejects(command('restart'));
      return;
    }
    // Retained values survive any number of restarts.
    for (const before of [2, 4]) {
      await command('restart');
      for (let scan = 1; scan <= 2; scan += 1) {
        await command('step');
        await words([...shared.kept, ...(iec ? own.kept(scan, before) : [])]);
        await bits(true, false, [false, true, false]);
      }
    }
    // A reset without retention starts from the beginning.
    await command('reset');
    await command('step');
    await words([...shared.written, ...(iec ? own.written(1) : [])]);
  });
}

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-retain-'));
try {
  const xml = join(directory, 'retain.xml');
  execFileSync(process.execPath, [file('../samples/iec-retain/build.mjs'), xml]);
  await check(xml, 'latch', true);
  await check(xml, 'zero', true);
  await check(file('../samples/iec-retain.gx3'), 'latch', true);
  await check(file('../rust/gx3sim-reader/tests/fixtures/retain-local.gx3'), 'latch', false);
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC retained variables passed: the XML keeps them over a CPU restart like the converted GX3 and retain-local.gx3.');
