// Arrays and structures in ST functions (own locals, inputs, copies, nested calls) of
// samples/st-function-struct.gx3, a GX Works3 project (R08EN).
// The expected values were read from the CPU simulator of GX Works3 running this project.
// samples/st-function-struct/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_function_struct.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_function_struct.mjs <gx3sim>');

const words = [
  214, 226, // the function's own structure array
  4469, 1, // members of each type, 70005
  307, // a structure that is not an array
  22, 23, // a structure array and a structure as inputs
  522, 2, // a copy of the input is changed, the caller's label is not
  1222, // inputs handed on to other functions
  315, 0, // elements and calculations as indexes
  -30772, 1, // arrays of INT, DINT and BOOL, 100300
];

await withMonitor(executable, 'samples/st-function-struct.gx3', [], async ({ command, read }) => {
  // Every call starts with fresh locals, so a second scan gives the same values.
  await command('step');
  await checkDevices(read, 'signed_word', 'D', 0, words);
  await command('step');
  await checkDevices(read, 'signed_word', 'D', 0, words);
});
console.log('ST function structures passed: every checked value matches the CPU simulator of GX Works3.');
