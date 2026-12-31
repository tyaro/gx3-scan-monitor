// EXIT in the loops of ST, against the values the CPU simulator of GX Works3 (R08EN) shows for the same text.
// - In a PLCopen XML that runs without a GX3 (samples/st-exit/build.mjs): FOR only.
// - samples/st-exit.gx3: nested FOR, a CASE, WHILE, REPEAT, ELSE, and statements after the EXIT.
// - samples/st-exit-after-block.gx3: EXIT and UNTIL right after a block such as END_IF, and a single bit after UNTIL.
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
const run = (project, expected) => withMonitor(executable, project, [], async ({ command, read }) => {
  for (let scan = 1; scan <= 2; scan += 1) {
    await command('step');
    for (const [first, values] of expected) await checkDevices(read, 'signed_word', 'D', first, values);
  }
});
try {
  const xml = join(directory, 'exit.xml');
  execFileSync(process.execPath, [fileURLToPath(new URL('../samples/st-exit/build.mjs', import.meta.url)), xml]);
  await run(xml, words);
} finally {
  rmSync(directory, { recursive: true, force: true });
}
await run('samples/st-exit.gx3', [
  [2100, [12, 8, 4, 3, 2, 2]],
  // WHILE, then REPEAT.
  [2110, [4, 30, 6, 50]],
  // The statement after the EXIT does not run; EXIT in the ELSE of a FOR that counts down; EXIT without an IF.
  [2120, [2, 121, 3, 3, 1, 8]],
  // WHILE in FOR, then FOR in REPEAT.
  [2130, [5, 4, 406, 3, 3, 15]],
]);
await run('samples/st-exit-after-block.gx3', [
  [2140, [5, 1, 2, 6, 4, 40]],
  [2150, [5, 3, 3, 9, 3]],
]);
console.log('ST EXIT passed: every loop is left as in GX Works3.');
