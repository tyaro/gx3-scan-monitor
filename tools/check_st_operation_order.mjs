// A GX Works3 project (R08EN) whose conditions are compiled in another order than they are written:
//   ST_NOT      NOT of a bit joined to comparisons of array elements
//   ST_GROUP    a comparison joined to a group in parentheses, and arithmetic, which keeps its order
//   ST_CONVERT  WORD_TO_INT and INT_TO_WORD as operands of comparisons and arithmetic
//   ST_CALLS    AND, OR and XOR whose sides start with those conversions: both, only the left, only the right
//   ST_CHAIN    three or more terms joined by one of AND, OR and XOR, which are saved in another grouping;
//               every word has one bit for each of four rounds of a FOR loop
// The expected values were read from the CPU simulator of GX Works3 running this project.
// samples/st-operation-order/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_operation_order.mjs <gx3sim> [samples/st-operation-order.gx3]
import assert from 'node:assert/strict';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable, sample = 'samples/st-operation-order.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_operation_order.mjs <gx3sim> [sample.gx3]');
const bits = (text) => [...text].map((bit) => bit === '1');

await withMonitor(executable, sample, [], async ({ command, read }) => {
  // D1 depends on the WordA that ST_GROUP leaves in the first scan only through "not 9".
  await command('step');
  await command('step');
  await checkDevices(read, 'word', 'D', 0, [1, 1]);
  await checkDevices(read, 'word', 'D', 10, [1, 1, 0, 0, 1, 1, 1, 31, 27, 7]);
  await checkDevices(read, 'word', 'D', 20, [1, 1, 1, 1, 1, 1, 65534, 32766]);
  await checkDevices(read, 'auto', 'M', 0, bits('1000011'));
  await checkDevices(read, 'auto', 'M', 10, bits('101'));
  await checkDevices(read, 'word', 'D', 30, [1, 1, 1, 1, 1, 1, 0, 0, 1, 1, 1]);
  await checkDevices(read, 'word', 'D', 50, [1, 1, 1, 14, 1, 1, 5, 11, 4, 1, 1, 1, 5, 1, 1, 14, 11, 137, 16]);
  await checkDevices(read, 'auto', 'M', 20, bits('10'));
  await checkDevices(read, 'auto', 'M', 30, bits('11'));
});
console.log('ST operation order passed: every checked value matches the CPU simulator of GX Works3.');
