// PID, PIDINIT, PIDCONT, S_PIDINIT and S_PIDCONT called in ST of R08EN.
// Seven standalone PID instructions run for 20 samples of 1 s, and one with a period of 0.5 s: proportional alone, with the
// integral or the derivative term, with both, with a filter and with a derivative gain. Six loops for each kind of PIDCONT
// go manual and back several times. PIDCONT gets another input/output area, and S_PIDINIT runs again.
// The program copies the work areas and the input/output areas after every sample. The expected values were read from the
// CPU simulator of GX Works3 1.130 running this project.
// `null` stands for words that are not compared: the clock of the CPU in the work area (+8 and +9), and the time of a loop
// since its last sample (+10), which depends on the scan time. The instruction with the period of 0.5 s is compared only
// for its first six records: later its samples fall on the scans that change the process value.
// Usage: node tools/check_st_pid.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_pid.mjs <gx3sim>');

const expected = JSON.parse(readFileSync('samples/st-pid/expected.json', 'utf8'))
  .D.flatMap(({ start, words }) => words.map((value, i) => [`D${start + i}`, value]))
  .filter(([, value]) => value !== null);
await withMonitor(executable, 'samples/st-pid.gx3', ['--scan-ms', '20'], async ({ command, read }) => {
  // D990 counts to 205, about 20 s.
  let scans = 0;
  do await command('step');
  while (++scans < 1200 && (await read(['D990'], 'word'))[0] < 205);
  assert.deepEqual(await read(['D990', 'SD0'], 'word'), [205, 0], 'The program must end without an error in SD0.');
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
console.log(`ST PID instructions passed: ${expected.length} values match the CPU simulator of GX Works3.`);
