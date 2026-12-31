// EXIT in a FOR of ST, in a PLCopen XML that runs without a GX3 (samples/st-exit/build.mjs).
// EXIT_IF: the CPU simulator of GX Works3 (R08EN) shows the same two values for the same text.
// EXIT_NEST: worked out by hand, not compared. An EXIT leaves the innermost loop only, also from a CASE.
// Usage: node tools/check_st_exit.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_exit.mjs <gx3sim>');
const words = [
  // The passes, and the control variable after the loop.
  [2050, [4, 3]],
  // 4 outer passes with 3 inner ones each, the last of which stops at the CASE.
  [2060, [12, 8, 4, 3, 2, 2]],
];
const directory = mkdtempSync(join(tmpdir(), 'gx3-st-exit-'));
try {
  const xml = join(directory, 'exit.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/st-exit/build.mjs', import.meta.url)), xml]);
  await withMonitor(executable, xml, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      for (const [first, values] of words) await checkDevices(read, 'signed_word', 'D', first, values);
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('ST EXIT passed: a FOR is left as in GX Works3, and nested loops as expected.');
