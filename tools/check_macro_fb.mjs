// A GX Works3 project (R08EN) with FBs of the macro type, which GX Works3 expands at each call: an argument that
// is one variable is not copied, and the body reads and writes it directly. An element with a variable index is
// copied. The body changes the variables of its own arguments, leaves an output unwritten and reads its output.
// The expected values were read from the CPU simulator of GX Works3 running this project.
// The second project reads the members of the FB instances after the calls: the member of an argument that
// is not copied stays as it was. Its arguments are also words modified by Z, which the body changes, bits of
// words and an element whose index is a constant label.
// samples/macro-fb/build.mjs and samples/macro-fb-members/build.mjs write the import XML of the programs.
// Usage: node tools/check_macro_fb.mjs <gx3sim> [samples/macro-fb.gx3] [samples/macro-fb-members.gx3]
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable, sample = 'samples/macro-fb.gx3', members = 'samples/macro-fb-members.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_macro_fb.mjs <gx3sim> [macro-fb.gx3] [macro-fb-members.gx3]');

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
console.log('Macro type FB passed: every checked value matches the CPU simulator of GX Works3.');
