// PIDSTOP, PIDRUN and PIDPRMW with their S_ forms called in ST of R08EN, and arguments of ST instructions that are calculated.
// Four loops of PIDCONT and of S_PIDCONT run for 14 samples of 1 s. Between the samples, loops are stopped, run again and
// given other parameters, with the number of the loop written as a constant, a sum and a function call. BMOV and FMOV get
// their value and count from a function call too. The program copies the input/output areas after every sample.
// The expected values were read from the CPU simulator of GX Works3 1.130 running this project.
// `null` stands for words that are not compared: the time of a loop since its last sample, which depends on the scan time.
// Neither are the first 10 words of an area, which are used by the CPU itself.
// Usage: node tools/check_st_pid_loops.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_pid_loops.mjs <gx3sim>');

const expected = JSON.parse(readFileSync('samples/st-pid-loops/expected.json', 'utf8'))
  .D.flatMap(({ start, words }) => words.map((value, i) => [`D${start + i}`, value]))
  .filter(([, value]) => value !== null);
await withMonitor(executable, 'samples/st-pid-loops.gx3', ['--scan-ms', '20'], async ({ command, read }) => {
  // D990 counts to 145, about 14 s.
  let scans = 0;
  do await command('step');
  while (++scans < 900 && (await read(['D990'], 'word'))[0] < 145);
  assert.deepEqual(await read(['D990', 'SD0'], 'word'), [145, 0], 'The program must end without an error in SD0.');
  const wrong = [];
  for (let from = 0; from < expected.length; from += 120) {
    const part = expected.slice(from, from + 120);
    const actual = await read(part.map(([device]) => device), 'signed_word');
    part.forEach(([device, value], i) => {
      if (actual[i] !== value) wrong.push(`${device}: ${actual[i]}, expected ${value}`);
    });
  }
  assert.deepEqual(wrong, [], `${wrong.length} values differ`);
});
console.log(`ST PID loop instructions passed: ${expected.length} values match the CPU simulator of GX Works3.`);
