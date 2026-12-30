// RSET selects the block of the file register that R names. R0 of block n is ZR32768×n, in the same memory.
// The project (R08EN, a file of 64K words, so blocks 0 and 1) reads and writes R in both blocks, across scans, with an index
// register, and with BMOV, FMOV, DMOV and ZRRDB. The values are those of the CPU simulator of GX Works3 1.130. Left out
// are D46 to D49: the interrupt I31 writes them, and the trial does not start it by time.
// D500 selects a form that stops the CPU. The errors are those that the CPU diagnostics showed.
// Usage: node tools/check_file_register_block.mjs <gx3sim>
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_file_register_block.mjs <gx3sim>');
const sample = 'samples/ld-file-register-block.gx3';
const { D } = JSON.parse(readFileSync('samples/ld-file-register-block/expected.json', 'utf8'));

await withMonitor(executable, sample, ['--scan-ms', '10'], async ({ command, read }) => {
  // The last part starts 4.5 s after the first scan.
  for (let scan = 0; scan < 470; scan++) await command('step');
  const wanted = D.flatMap(({ start, words }) => words.map((word, i) => [`D${start + i}`, word]));
  const shown = await read(wanted.map(([name]) => name), 'word');
  const wrong = wanted.flatMap(([name, word], i) => (Number(shown[i]) === word ? [] : [`${name}: ${shown[i]}, GX Works3 ${word}`]));
  assert.deepEqual(wrong, []);
  console.log(`${wanted.length} words agree with GX Works3`);
});

const errors = [
  [1, 'RSET K2', /file_register_block_range: 2/], // 3405H
  [2, 'RSET K-1', /file_register_block_range: 65535/], // 3405H
  [3, 'MOV H7 ZR65535Z1, Z1=1', /2820H: ZR65536/],
  [4, 'MOV R32767Z1 D50, Z1=1', /2820H: R32768/],
  [5, 'BMOV R32760 D60 K20', /2820H: R/],
];
for (const [form, name, error] of errors) {
  await withMonitor(executable, sample, ['--scan-ms', '10', '--set-at', `0.02:D500=${form}`], async ({ command }) => {
    await command('step');
    await command('step');
    await assert.rejects(command('step'), error, name);
  });
}
console.log(`${errors.length} forms stop as in GX Works3`);
