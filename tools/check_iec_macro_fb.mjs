// The arguments of FBs of the macro type and of the subroutine type in IEC XML. GX Works3 expands a macro type FB
// at each call: the body works on an argument that is one variable, not on a copy.
//   samples/iec-macro-fb  the body changes the variables of its own arguments, as either type of FB
//   samples/macro-fb      elements with a variable index, unwritten outputs and VAR_IN_OUT, as the macro type
// The expected values were read from the CPU simulator of GX Works3, which ran each XML after import.
// Usage: node tools/check_iec_macro_fb.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_macro_fb.mjs <gx3sim>');
const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-macro-fb-'));

async function check(sample, type, values) {
  const xml = join(directory, `${sample}-${type}.xml`);
  const build = fileURLToPath(new URL(`../samples/${sample}/build.mjs`, import.meta.url));
  execFileSync(process.execPath, sample === 'iec-macro-fb' ? [build, xml, type] : [build, xml]);
  await withMonitor(executable, xml, [], async ({ command, read }) => {
    for (let scan = 1; scan <= 2; scan += 1) {
      await command('step');
      await checkDevices(read, 'word', 'D', 100, values);
    }
  });
}

try {
  await check('iec-macro-fb', 'macro', [110, 5, 5, 5, 5, 10, 5, 1, 1, 5, 1, 130, 2, 1]);
  await check('iec-macro-fb', 'subroutine', [130, 1, 1, 1, 1, 6, 1, 1, 1, 1, 1, 130, 1, 1]);
  await check('macro-fb', 'macro', [12, 12, 13, 77, 50, 13, 8, 23, 43, 13, 5, 5, 8]);
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC FB arguments passed: both types of FB match the CPU simulator of GX Works3.');
