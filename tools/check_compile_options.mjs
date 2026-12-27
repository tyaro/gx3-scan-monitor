// Projects that GX Works3 converted with other options than the default "optimize the number of steps, level 1":
//   *-level2.gx3  optimization level 2, which saves the conditions of ST as contacts in an order of its own
//   *-none.gx3    without optimizing, which saves no body number for the steps
// They are copies of the samples without the suffix, converted again. st-operation-order must give the values that the
// CPU simulator of GX Works3 showed for it; both of its copies were run there too and showed the same ones. The other
// copies must give the values of their sample, which its own check compares (check_st_index.mjs, check_iec_tank_pump.mjs).
// Usage: node tools/check_compile_options.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_compile_options.mjs <gx3sim>');
const local = (path) => fileURLToPath(new URL(path, import.meta.url));
const devices = (area, first, count) => Array.from({ length: count }, (_, i) => `${area}${first + i}`);

for (const option of ['level2', 'none']) {
  execFileSync(process.execPath, [local('./check_st_operation_order.mjs'), executable, local(`../samples/st-operation-order-${option}.gx3`)], { stdio: 'inherit' });
}

/** At most 128 names go into one request. */
async function readAll(read, names, kind) {
  const shown = [];
  for (let at = 0; at < names.length; at += 128) shown.push(...await read(names.slice(at, at + 128), kind));
  return shown;
}

/** The words and bits after each scan. */
async function values(sample, { args = [], scans, words, bits }) {
  const shown = [];
  await withMonitor(executable, local(`../samples/${sample}.gx3`), args, async ({ command, read }) => {
    for (let scan = 0; scan < scans; scan += 1) {
      await command('step');
      shown.push({ words: await readAll(read, words, 'word'), bits: await readAll(read, bits, 'auto') });
    }
  });
  return shown;
}

const tank = [['D6000', [40, 100, 300, 400, 30, 200, -30]], ['M6000', [0, 1, 0, 0, 0, 1, 1]], ['M6001', [0, 0, 0, 0, 0, 1, 1]]];
for (const [sample, option, run] of [
  ['st-fb-index', 'level2', { scans: 2, words: devices('D', 200, 250), bits: devices('M', 500, 40) }],
  ['iec-tank-pump', 'none', {
    args: ['--tree-from', local('../samples/iec-tank-pump/companion.gx3'), '--initial', 'zero', '--scan-ms', '10',
      ...tank.flatMap(([device, inputs]) => inputs.flatMap((value, scan) => ['--set-at', `${(scan / 100).toFixed(2)}:${device}=${value}`]))],
    scans: 7, words: devices('D', 6100, 25), bits: devices('M', 6010, 15),
  }],
]) {
  const expected = await values(sample, run);
  assert.ok(expected.at(-1).words.filter((value) => value !== 0).length > 5, `${sample}: hardly any value to compare`);
  assert.deepEqual(await values(`${sample}-${option}`, run), expected, `${sample}-${option}`);
}
console.log('Compile options passed: level 2 and no optimization give the values of the samples.');
