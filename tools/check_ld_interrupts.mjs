// DI and EI in a ladder of R08EN, RST of a word, and P instructions whose contact stays ON (samples/ld-interrupts.gx3,
// which is samples/iec-periodic.gx3 with one more ladder). FAST counts D100 every 50 ms while interrupts are enabled.
// The ladder enables them after 0.5 s, disables them at 1 s and enables them again at 1.5 s.
// The expected values were read from the CPU simulator of GX Works3 1.130 running this project. The counts D361 to D364
// depend on the time of a scan, so the ladder turns them into flags, and only the flags are compared.
// Usage: node tools/check_ld_interrupts.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_interrupts.mjs <gx3sim>');

await withMonitor(executable, 'samples/ld-interrupts.gx3', ['--tree-from', 'samples/ld-interrupts/companion.gx3'], async ({ command, read }) => {
  // Three seconds or more: the last flag, D374, is ON 2 s after the first scan.
  for (let scan = 0; scan < 60; scan++) await command('step');
  // RST clears D310, D312 and W10 (copied to D314). D311 is the word next to them. The contact of D313 is never ON.
  await checkDevices(read, 'word', 'D', 310, [0, 5678, 0, 77, 0]);
  // EMOVP, E+P and E-P run once: 3.0, 1.5 and -1.5.
  await checkDevices(read, 'word', 'D', 322, [0, 0x4040, 0, 0x3fc0, 0, 0xbfc0]);
  // DATEWRP runs once, so DATERD reads a second after the 6 that was written. D350 is that flag.
  await checkDevices(read, 'word', 'D', 340, [2027, 1, 2, 4, 5]);
  await checkDevices(read, 'word', 'D', 346, [6]);
  await checkDevices(read, 'word', 'D', 350, [1]);
  // FAST: never before EI, counted after EI, not after DI, and again after EI. D374 is ON at the end.
  await checkDevices(read, 'word', 'D', 370, [0, 1, 1, 1, 1]);
});
console.log('Ladder DI, EI, RST and P instructions passed: every checked value matches the CPU simulator of GX Works3.');
