// CALL with two and with five arguments, and @D210, a pointer without an index register, in ladders of R08EN.
// The expected values were read from the CPU simulator of GX Works3 1.130 running these projects.
// Usage: node tools/check_ld_call_arguments.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_call_arguments.mjs <gx3sim>');

// Two arguments: CALL P1 D230 D240 and CALL P1 D231 D241, where P1 copies FD0 to FD1.
// Five: CALL P1 D230 D231 D240 D241 D242, where P1 copies FD0 and FD1 to FD2 and FD3 and adds them into FD4.
for (const [sample, results] of [['ld-call-two', [77, 88, 0]], ['ld-call-five', [77, 88, 165]]]) {
  await withMonitor(executable, `samples/${sample}.gx3`, [], async ({ command, read }) => {
    for (let scan = 0; scan < 24; scan++) await command('step');
    // ADRSET points D210 at D200 and D212 at D201. The number that the CPU keeps in D210 is not reproduced.
    await checkDevices(read, 'word', 'D', 220, [1234, 5678]);
    await checkDevices(read, 'word', 'D', 230, [77, 88]);
    await checkDevices(read, 'word', 'D', 240, results);
    // DATEWR, and what DATERD reads back in the same scan.
    await checkDevices(read, 'word', 'D', 110, [2026, 12, 28, 3, 45, 10, 1]);
    await checkDevices(read, 'word', 'D', 130, [2027, 1, 2, 4, 5, 6, 6]);
  });
}
console.log('Ladder CALL arguments and @ passed: every checked value matches the CPU simulator of GX Works3.');
