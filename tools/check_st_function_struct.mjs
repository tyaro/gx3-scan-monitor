// Arrays and structures in ST functions (own locals, inputs, copies, nested calls) of
// samples/st-function-struct.gx3, a GX Works3 project (R08EN).
// The expected values were read from the CPU simulator of GX Works3 running this project.
// samples/st-function-struct/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_function_struct.mjs <gx3sim>
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_function_struct.mjs <gx3sim>');

const FN_CHANGED = '2068595911713916381'; // Items := Given; Items[No].ID := Items[No].ID + 500;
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

  // The call monitor names the written elements and does not call a filled label unset.
  const { fc_trace: trace } = await command('step', [], { trace_fc: FN_CHANGED });
  await checkDevices(read, 'signed_word', 'D', 0, words);
  const [call] = trace.calls;
  const shown = (readings, row) => {
    const { value, reason } = readings.find((reading) => reading.row === row);
    return value ?? reason;
  };
  const hidden = 'array_or_structure_not_shown';
  assert.deepEqual([1, 2].map((row) => shown(call.inputs, row)), [hidden, 1]);
  assert.deepEqual([-1, 1, 2, 3].map((row) => shown(call.exit, row)), [522, hidden, 1, hidden]);
  const written = call.events
    .filter(({ target }) => /\/3\[1\]\._lid\/\d+\/1$/.test(target))
    .map(({ before, after }) => [before.value, after.value]);
  assert.deepEqual(written, [[null, 2], [2, 502]]);
});
console.log('ST function structures passed: every checked value matches the CPU simulator of GX Works3.');
