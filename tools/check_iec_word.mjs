// WORD, <>, <=, >=, /, MOD, XOR, conversions such as WORD_TO_INT, 16# constants and DATERD in the ST
// of a PLCopen XML that runs without a GX3:
//   samples/st-operation-order/build.mjs  the import XML of a GX3 sample. The expected values were read
//                                         from the CPU simulator of GX Works3 (check_st_operation_order.mjs)
//   samples/iec-word/build.mjs            division, signs, DINT and the other conversions. The expected
//                                         values were worked out by hand before the first run, and
//                                         the CPU simulator of GX Works3 showed the same
//   samples/iec-word.gx3                  that XML imported into GX Works3 and converted
// Usage: node tools/check_iec_word.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_word.mjs <gx3sim>');
const local = (path) => fileURLToPath(new URL(path, import.meta.url));
const bits = (text) => [...text.replaceAll(' ', '')].map((bit) => bit === '1');
const long = (values) => values.flatMap((value) => [value & 0xffff, (value >>> 16) & 0xffff]);

async function check(project) {
  // Two seconds a scan, from the time the CPU has at power-on: Thursday 2026-11-26 12:00:00.
  await withMonitor(executable, project, ['--scan-ms', '2000'], async ({ command, read }) => {
    for (let scan = 1; scan <= 3; scan += 1) {
      await command('step');
      // Division cuts toward zero, and the remainder has the sign of the dividend.
      await checkDevices(read, 'signed_word', 'D', 100, [3, 1, -3, -1, -3, 1, 11, 7, 87]);
      await checkDevices(read, 'signed_word', 'D', 110, [-3, 1, 0, 24, -32768, -1]);
      await checkDevices(read, 'word', 'D', 120, [32767, 4, 8, 12, 24464, 24, 0x0fff, 0xff00, 0xff00, 8572, 0x8001, 10923, 0, 10]);
      await checkDevices(read, 'word', 'D', 140, [65533, 0x5678, 1]);
      await checkDevices(read, 'word', 'D', 150, [8, 2]);
      await checkDevices(read, 'word', 'D', 160, long([-1, -3, 814285, 5, 1000000, -99993]));
      await checkDevices(read, 'word', 'D', 174, long([65533, -3, 1, -2, -183]));
      await checkDevices(read, 'word', 'D', 190, long([0x40600000, 0x3e924925]));
      // = <> < <= > >= for a smaller, an equal and a larger value: INT, WORD, DINT.
      await checkDevices(read, 'auto', 'M', 100, bits('011100 100101 010011'.repeat(3)));
      await checkDevices(read, 'auto', 'M', 154, bits('1111'));
      await checkDevices(read, 'auto', 'M', 170, bits('111000'));
      const clock = (scan) => [2026, 11, 26, 12, 0, (scan - 1) * 2, 4];
      await checkDevices(read, 'word', 'D', 210, clock(scan));
      // Read in the second scan only.
      await checkDevices(read, 'word', 'D', 220, [...(scan === 1 ? Array(7).fill(0) : clock(2)), 99]);
    }
  });
}

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-word-'));
try {
  const order = join(directory, 'order.xml');
  execFileSync(process.execPath, [local('../samples/st-operation-order/build.mjs'), order]);
  execFileSync(process.execPath, [local('./check_st_operation_order.mjs'), executable, order], { stdio: 'inherit' });
  const xml = join(directory, 'word.xml');
  execFileSync(process.execPath, [local('../samples/iec-word/build.mjs'), xml]);
  await check(xml);
  await check(local('../samples/iec-word.gx3'));
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC WORD passed: both XML files and the GX3 match the expected values.');
