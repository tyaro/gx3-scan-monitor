// A GX Works3 project (R08EN) with FBs of the macro type, which GX Works3 expands at each call: an argument that
// is one variable is not copied, and the body reads and writes it directly. An element with a variable index is
// copied. The body changes the variables of its own arguments, leaves an output unwritten and reads its output.
// The expected values were read from the CPU simulator of GX Works3 running this project.
// The second project reads the members of the FB instances after the calls: the member of an argument that
// is not copied stays as it was. Its arguments are also words modified by Z, which the body changes, bits of
// words and an element whose index is a constant label.
// The third project gives whole arrays and structures to FBs of both types, with bodies in ST and in LD, from ST.
// Each FB is called twice in a scan. The body also uses the devices of the arguments, to tell a copy from the
// variable itself, and leaves some elements unwritten. A ladder reads the outputs of an instance.
// samples/macro-fb/build.mjs, samples/macro-fb-members/build.mjs and samples/macro-fb-arrays/build.mjs write
// the import XML of the programs.
// Usage: node tools/check_macro_fb.mjs <gx3sim> [macro-fb.gx3] [macro-fb-members.gx3] [macro-fb-arrays.gx3]
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable, sample = 'samples/macro-fb.gx3', members = 'samples/macro-fb-members.gx3', arrays = 'samples/macro-fb-arrays.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_macro_fb.mjs <gx3sim> [macro-fb.gx3] [macro-fb-members.gx3] [macro-fb-arrays.gx3]');

for (const [project, expected] of [
  [sample, [12, 12, 13, 77, 50, 13, 8, 23, 43, 13, 5, 5, 8]],
  [members, [5, 0, 0, 5, 0, 0, 0, 8, 8, 0, 9, 9, 21, 20, 33, 33, 110, 7, 0, 2, 8, 8, 5]],
]) {
  await withMonitor(executable, project, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      await checkDevices(read, 'word', 'D', 100, expected);
    }
  });
}

const direct = [99, 5, 98, 6, 99, 2, 3, 11, 5, 13, 98, 22, 31, 6, 0, 0, 0, 0, 0, 0,
  99, 5, 98, 6, 99, 52, 53, 61, 5, 63, 98, 72, 81, 6, 0, 0, 0, 0, 0, 0];
const copied = [1, 12, 21, 32, 99, 2, 3, 0, 5, 0, 98, 22, 0, 6, 0, 5, 0, 0, 6, 0,
  51, 62, 71, 82, 99, 52, 53, 0, 5, 0, 98, 72, 0, 6, 0, 5, 0, 0, 6, 0];
await withMonitor(executable, arrays, [], async ({ command, read }) => {
  for (let scan = 1; scan <= 3; scan += 1) {
    await command('step');
    // The macro type with a body in ST and in LD, then the subroutine type.
    for (const first of [300, 340]) await checkDevices(read, 'word', 'D', first, direct);
    for (const first of [380, 420]) await checkDevices(read, 'word', 'D', first, copied);
    for (const first of [200, 220]) await checkDevices(read, 'word', 'D', first, [99, 52, 53, 61, 5, 63, 98, 72, 81, 6]);
    for (const first of [240, 260]) await checkDevices(read, 'word', 'D', first, [99, 52, 53, 0, 5, 0, 98, 72, 0, 6]);
    await checkDevices(read, 'word', 'D', 280, [51, 52, 53, 61, 52, 63]);
    await checkDevices(read, 'word', 'D', 460, [11, 2, 13, 0, 0, 0]);
    await checkDevices(read, 'word', 'D', 470, [61, 52, 63, 0, 0, 0]);
    await checkDevices(read, 'word', 'D', 500, [0, 0, scan + 20, scan + 40, scan % 2, scan]);
    await checkDevices(read, 'word', 'D', 510, [scan + 1]);
  }
});
console.log('Macro type FB passed: every checked value matches the CPU simulator of GX Works3.');
