// Functions of the project in ST expressions: functions that read and write devices, and functions with outputs.
// Each case starts with D100 at 10. FN_BUMP adds to D100 and FN_OUT has two outputs, so the values tell when the
// operands around a call are read, and when the outputs are stored.
// The expected values were read from the CPU simulator of GX Works3 1.130 running this project on R08EN.
// Usage: node tools/check_st_function_forms.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_function_forms.mjs <gx3sim>');

const { cases, devices } = JSON.parse(readFileSync('samples/st-function-forms/expected.json', 'utf8'));
await withMonitor(executable, 'samples/st-function-forms.gx3', ['--scan-ms', '10'], async ({ command, read }) => {
  await command('step');
  await command('step');
  const values = async (names) => (await read(names, 'word')).map((value) => (Number(value) << 16) >> 16);
  const wrong = [];
  for (const { statements, device, values: expected } of cases) {
    const start = Number(device.slice(1));
    const actual = await values(expected.map((_, i) => `D${start + i}`));
    if (actual.join() !== expected.join()) wrong.push(`${device} ${statements}: ${actual}, expected ${expected}`);
  }
  assert.deepEqual(wrong, [], `${wrong.length} of ${cases.length} cases differ`);
  assert.deepEqual(await values(devices.map(([name]) => name)), devices.map(([, value]) => value), 'the devices FN_DEV writes');
  assert.deepEqual(await values(['D991']), [0], 'no error');
});
console.log(`ST function forms passed: ${cases.length} cases match the CPU simulator of GX Works3.`);
