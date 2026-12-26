// Retained global labels with addresses in an IEC XML: the latch ranges of --cpu-settings keep them over a CPU
// restart, together with every other device of the ranges. samples/iec-latch-address.gx3 is the same XML converted by GX Works3 1.130
// with the same ranges in its CPU parameters. The expected values were worked out by hand. What STOP, RESET and RUN keep and
// clear is also what the CPU simulator of GX Works3 keeps and clears.
// Usage: node tools/check_iec_latch_address.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_latch_address.mjs <gx3sim>');
const file = (path) => fileURLToPath(new URL(path, import.meta.url));
const settings = file('../samples/iec-latch-address/settings.json');

async function check(project, options, restart) {
  await withMonitor(executable, project, options, async ({ command, read }) => {
    // `own`: scans that the retained labels saw. `lost`: scans since the other devices were cleared.
    const values = async (own, lost, kept) => {
      await checkDevices(read, 'signed_word', 'D', 1000, [21, 22, 23, 24, 4464, 1, 0, 0x3fc0, 1, own, 41]);
      await checkDevices(read, 'word', 'W', 100, [0xf00f]);
      await checkDevices(read, 'signed_word', 'D', 1200, kept ? [0, 0, 0, 0] : [31, 32, 33, 34]);
      await checkDevices(read, 'signed_word', 'D', 1209, [lost, own]);
      await checkDevices(read, 'signed_word', 'D', 1050, [kept ? 0 : 42]);
      assert.deepEqual(await read(['B20', 'L100', 'B40'], 'auto'), [true, true, !kept]);
    };
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      await values(scan, scan, false);
    }
    if (!restart) {
      await assert.rejects(command('restart'));
      return;
    }
    for (const before of [2, 4]) {
      await command('restart');
      for (let scan = 1; scan <= 2; scan += 1) {
        await command('step');
        await values(before + scan, scan, true);
      }
    }
  });
}

const refused = (args, part) => {
  const run = spawnSync(executable, args, { encoding: 'utf8' });
  assert.notEqual(run.status, 0, args.join(' '));
  assert.ok(run.stderr.includes(part), `${part}: ${run.stderr}`);
};

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-latch-address-'));
try {
  const xml = join(directory, 'latch.xml');
  execFileSync(process.execPath, [file('../samples/iec-latch-address/build.mjs'), xml]);
  await check(xml, ['--initial', 'latch', '--cpu-settings', settings], true);
  await check(file('../samples/iec-latch-address.gx3'), ['--initial', 'latch'], true);
  await check(xml, [], false);
  await check(xml, ['--cpu-settings', settings], false);
  refused([xml, '--initial', 'latch'], 'KEEPLIST の D1000 が、ラッチ範囲に入っていません');
  const short = join(directory, 'short.json');
  writeFileSync(short, JSON.stringify({ latch_ranges: [{ device: 'D', start: 1000, points: 5, latch: 1 }] }));
  refused([xml, '--cpu-settings', short], 'KEEPLONG の D1005 が、ラッチ範囲に入っていません');
  writeFileSync(short, JSON.stringify({ latch_ranges: [{ device: 'ZR', start: 0, points: 5, latch: 2 }] }));
  refused([xml, '--cpu-settings', short], 'ZR のラッチ範囲は、IEC XMLの試走では使えません');
  refused([file('../samples/iec-retain.gx3'), '--cpu-settings', settings], 'GX3に保存されたラッチ範囲を使います');
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC retained labels with addresses passed: the latch ranges of the settings keep them over a CPU restart.');
