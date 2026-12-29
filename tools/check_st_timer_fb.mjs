// The timer function blocks part-way to their setting, called in ST of R08EN: TP, TON, TOF, their forms with EN and
// ENO, and TIMER_10, TIMER_100, TIMER_LOW, TIMER_HIGH, TIMER_CONT and TIMER_CONTH_FB_M.
// The program changes the inputs every 0.1 s and records the outputs about 75 ms later, 41 times: an input that goes off
// or on again before the time is up, a setting that changes on the way, and EN that goes off on the way.
// The expected values were read from the CPU simulator of GX Works3 1.130 running this project. The outputs of TP, TON
// and TOF have to be the same, and their elapsed time may differ by the few ms by which the scans of the two lie apart.
// The TIMER blocks count the pulses of 10 or 100 ms that run through the whole CPU, while gx3sim counts from the scan in
// which the coil goes on. Their count may be one short, or two in the CONT blocks, which keep it when the coil goes off
// and on. Only then may Status differ too.
// Usage: node tools/check_st_timer_fb.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_timer_fb.mjs <gx3sim>');

const { blocks, D, M } = JSON.parse(readFileSync('samples/st-timer-fb/expected.json', 'utf8'));
const records = 41;
await withMonitor(executable, 'samples/st-timer-fb.gx3', ['--scan-ms', '2'], async ({ command, read }) => {
  const recorded = async () => Number((await read([`D${3000 + records}`], 'word'))[0]) === records;
  for (let scan = 1; scan <= 2500; scan++) {
    await command('step');
    if (scan % 50 === 0 && await recorded()) break;
  }
  assert.ok(await recorded(), 'the program records to its end');
  assert.deepEqual((await read(['D3050'], 'word')).map(Number), [0], 'SD0: the program ends without an error');
  const column = (area, start, kind) => read(Array.from({ length: records }, (_, i) => `${area}${start + i}`), kind);
  const wrong = [];
  for (const [index, { fb, valueIn }] of blocks.entries()) {
    const at = index * 45 + 1;
    const name = valueIn === undefined ? fb : `${fb} with ValueIn ${valueIn}`;
    const counts = fb.startsWith('TIMER_');
    const elapsed = D.find(({ start }) => start === 5000 + at).words;
    const values = (await column('D', 5000 + at, 'word')).map(Number);
    const short = fb.startsWith('TIMER_CONT') ? 2 : 1;
    const near = (value, i) => (counts ? value <= elapsed[i] && value >= elapsed[i] - short : Math.abs(elapsed[i] - value) <= 4);
    if (!values.every(near)) wrong.push(`${name} elapsed: ${values}, expected ${elapsed}`);
    for (const [what, start] of [['output', 3000], ['reached', 4000], ['eno', 5000]]) {
      const expected = M.find((block) => block.start === start + at)?.bits;
      if (what === 'eno' && !fb.endsWith('_E')) continue;
      const states = (await column('M', start + at, 'auto')).map((state) => String(Number(state)));
      if (states.some((state, i) => state !== expected[i] && !(counts && values[i] !== elapsed[i]))) {
        wrong.push(`${name} ${what}: ${states.join('')}, expected ${expected}`);
      }
    }
  }
  assert.deepEqual(wrong, [], `${wrong.length} columns differ`);
});
console.log(`ST timer FBs passed: ${blocks.length} blocks at ${records} times match the CPU simulator of GX Works3.`);
