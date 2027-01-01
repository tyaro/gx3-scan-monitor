// States that the released version 0.3.0 saved after five scans of samples go on in this version as a trial that started
// in it. Their IR has gained different parts since: none of its own (contact-coil, timer-restart), the file register
// setting (ld-compare), the devices of functions (iec-globals), where joined terms are read (far-index) and the type of
// an FB in ladder (iec-tank-pump).
// Usage: node tools/check_states_v0_3_0.mjs <gx3sim>
import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_states_v0_3_0.mjs <gx3sim>');
const samples = ['contact-coil', 'timer-restart', 'ld-compare', 'iec-globals', 'far-index', 'iec-tank-pump'];
const saved = 5;
const scans = 40;

for (const name of samples) {
  const tree = `samples/${name}/companion.gx3`;
  const args = ['--scan-ms', '20', '--end-digests', ...(existsSync(tree) ? ['--tree-from', tree] : [])];
  // The digest of the whole memory at each END after the saved one.
  const ends = async (extra, before) => {
    const found = [];
    await withMonitor(executable, `samples/${name}.gx3`, [...args, ...extra], async ({ command }) => {
      for (let scan = before; scan < scans; scan++) {
        const { frame } = await command('step');
        assert.equal(frame.end, scan, `${name}: the scan after the saved one`);
        if (scan >= saved) found.push(frame.digest);
      }
    });
    assert.ok(found.length === scans - saved && found.every(Boolean), `${name}: a digest at each END`);
    return found;
  };
  const resumed = await ends(['--resume', `samples/states-v0.3.0/${name}.gx3state`], saved);
  assert.deepEqual(resumed, await ends([], 0), name);
}
console.log(`States of version 0.3.0 passed: ${samples.length} samples go on for ${scans - saved} scans as a trial from the start.`);
