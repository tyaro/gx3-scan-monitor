// RETURN in ST, against the values the CPU simulator of GX Works3 (R08EN) shows for samples/st-return.gx3.
// Usage: node tools/check_st_return.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_return.mjs <gx3sim>');
await withMonitor(executable, 'samples/st-return.gx3', [], async ({ command, read }) => {
  for (let scan = 1; scan <= 2; scan += 1) {
    await command('step');
    // Under IF SM400, then in a FOR (the passes, and the word after the loop). The programs after them still run.
    await checkDevices(read, 'signed_word', 'D', 3600, [1, 1, 3, 1]);
    // Two outputs of a macro type FB, then of a subroutine type one. The caller goes on.
    await checkDevices(read, 'signed_word', 'D', 3604, [1, 1, 1, 1]);
    // A function that returns early and one that does not, then the statement after them.
    await checkDevices(read, 'signed_word', 'D', 3608, [1, 2, 1]);
  }
});
console.log('ST RETURN passed: only the POU with the RETURN ends, as in GX Works3.');
