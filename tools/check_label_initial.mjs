// The value a variable starts from in each initial mode. samples/st-data-access.gx3 copies StartValue, an INT
// variable declared with the initial value 77, to D11. GX Works3's CPU simulator shows 77. The `+labels` modes
// start from the declared values, and the others start every variable that is not a constant from 0.
// Usage: node tools/check_label_initial.mjs <gx3sim>
import assert from 'node:assert/strict';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_label_initial.mjs <gx3sim>');
const starts = { zero: 0, dm: 0, 'dm+labels': 77, latch: 0, 'latch+labels': 77 };
await Promise.all(Object.entries(starts).map(([initial, value]) =>
  withMonitor(executable, 'samples/st-data-access.gx3', ['--initial', initial], async ({ command, read }) => {
    await command('step');
    // D0 copies a constant variable, which keeps its declared value in every mode.
    assert.deepEqual(await read(['D0', 'D11'], 'word'), [200, value], initial);
  })));
console.log('Label initial values passed: +labels starts from the declared value that GX Works3 shows.');
