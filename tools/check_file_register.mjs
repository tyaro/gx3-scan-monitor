// The file register of the CPU parameters (R08EN, FILEREG, 64K words): ZRRDB and ZRWRB take its capacity from the project.
// The project also compares BON, DBON, TCMP, CMLB, ED- with three operands, DUTY, ZPUSH and ZPOP, by itself and on a rise.
// The values are those of D0 to D999 in the CPU simulator of GX Works3 1.130. D600 to D690 and D700 to D790 hold the bits of
// every scan from 1 to 90. The comparison ends before RSET K1, which the trial does not run yet.
// Usage: node tools/check_file_register.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_file_register.mjs <gx3sim>');

// Left out are D201 and D225, the scan counts that ZPUSH saved, D390, D400 and D401, which count scans and time, and
// D307 to D311 and D402, which the parts after RSET write.
const { D } = JSON.parse(readFileSync('samples/ld-file-register/expected.json', 'utf8'));

await withMonitor(executable, 'samples/ld-file-register.gx3', ['--scan-ms', '10'], async ({ command, read }) => {
  // The parts with ZR start 1.0, 1.5 and 2.0 s after the first scan, and RSET starts at 2.5 s.
  for (let scan = 0; scan < 230; scan++) await command('step');
  assert.deepEqual((await read(['D401'], 'word')).map(Number), [3], 'the part with ZRWRB has run');
  const wanted = D.flatMap(({ start, words }) => words.map((word, i) => [`D${start + i}`, word]));
  const wrong = [];
  for (let first = 0; first < wanted.length; first += 128) {
    const part = wanted.slice(first, first + 128);
    const shown = await read(part.map(([name]) => name), 'word');
    part.forEach(([name, word], i) => {
      if (Number(shown[i]) !== word) wrong.push(`${name}: ${shown[i]}, GX Works3 ${word}`);
    });
  }
  assert.deepEqual(wrong, []);
  console.log(`${wanted.length} words agree with GX Works3, ${wanted.filter(([, word]) => word).length} of them not zero`);
});
