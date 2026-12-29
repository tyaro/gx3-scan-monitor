// Basic and application instructions in a ladder of R08EN: contacts and their edges, comparison contacts of 16 and 32 bits
// and REAL, edge outputs, SET and RST, a counter and timers, MC, CJ, FOR, CALL, and conversions of text and data.
// The program records its outputs for 24 scans in D, and the values stay from then on. The expected values were read from
// the CPU simulator of GX Works3 1.130 running this project. D20, D21 and D23 count every scan, so their records are compared
// and the counters themselves are not. Only whether the timers end is compared, not when.
// Usage: node tools/check_ld_basics.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_ld_basics.mjs <gx3sim>');

const { D, M } = JSON.parse(readFileSync('samples/ld-basics/expected.json', 'utf8'));
const expected = [
  ...D.flatMap(({ start, words }) => words.map((word, i) => [`D${start + i}`, 'word', word])),
  ...[...M].map((bit, i) => [`M${i}`, 'auto', bit === '1']),
];
await withMonitor(executable, 'samples/ld-basics.gx3', [], async ({ command, read }) => {
  for (let scan = 0; scan < 40; scan++) await command('step');
  const wrong = [];
  for (const kind of ['word', 'auto']) {
    const points = expected.filter((point) => point[1] === kind);
    for (let at = 0; at < points.length; at += 64) {
      const part = points.slice(at, at + 64);
      const values = await read(part.map(([name]) => name), kind);
      part.forEach(([name, , value], i) => {
        if (values[i] !== value) wrong.push(`${name}: ${values[i]}, expected ${value}`);
      });
    }
  }
  assert.deepEqual(wrong.slice(0, 20), [], `${wrong.length} values differ`);
});
console.log(`Basic ladder instructions passed: all ${expected.length} values match the CPU simulator of GX Works3.`);
