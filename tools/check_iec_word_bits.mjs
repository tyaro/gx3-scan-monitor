// Bits of words (Label.3, List[Pos].F, D104.3) in the ST of a PLCopen XML that runs without a GX3:
//   samples/st-for-limit, samples/st-nested-index and samples/st-data-access  the import XMLs of GX3 samples.
//                               The expected values were read from the CPU simulator of GX Works3
//                               (check_st_for_limit.mjs, check_st_index.mjs, check_st_data_access.mjs)
//   samples/iec-word-bits       devices, an FB, and calculations of numbers alone. The expected values were
//                               worked out by hand before the first run, and the CPU simulator of GX Works3 showed
//                               the same
//   an LD and an FBD program    written below: a contact, a coil, a source and a sink name a bit. Not compared
//                               with GX Works3
//   samples/iec-word-bits.gx3   that XML imported into GX Works3 and converted
// Usage: node tools/check_iec_word_bits.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_word_bits.mjs <gx3sim>');
const local = (path) => fileURLToPath(new URL(path, import.meta.url));
const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-word-bits-'));
const build = (sample, ...programs) => {
  const xml = join(directory, `${sample}.xml`);
  execFileSync(process.execPath, [local(`../samples/${sample}/build.mjs`), xml, ...programs]);
  return xml;
};
const check = (project, values) => withMonitor(executable, project, [], async ({ command, read }) => {
  for (let scan = 1; scan <= 2; scan += 1) {
    await command('step');
    for (const [type, area, first, expected] of values) await checkDevices(read, type, area, first, expected);
  }
});

// D110.3 turns on and off, a coil and a data sink follow it, and the other bits of their words stay.
function diagrams() {
  const xml = join(directory, 'diagrams.xml');
  const st = (text) => `<BodyContent xsi:type="ST"><ST>${text}</ST></BodyContent>`;
  const wire = (from) => `<ConnectionPointIn><Connection refConnectionPointOutId="${from}"/></ConnectionPointIn>`;
  const out = (id) => `<ConnectionPointOut connectionPointOutId="${id}"/>`;
  const builder = join(directory, 'diagrams.mjs');
  writeFileSync(builder, `import { writeProject } from ${JSON.stringify(new URL('../samples/st-import-xml.mjs', import.meta.url).href)};
writeProject({ name: 'Diagrams', resource: 'MAIN', struct: [], programs: { ST_SET: 'D110.3 := NOT D110.3; D111.0 := TRUE; D112.9 := TRUE;', LD_BIT: 'LADDER', FBD_BIT: 'BLOCKS' } });
`);
  execFileSync(process.execPath, [builder, xml]);
  const bodies = {
    LADDER: `<BodyContent xsi:type="LD"><Rung evaluationOrder="1"><LdObject xsi:type="LeftPowerRail">${out(1)}</LdObject>`
      + `<LdObject xsi:type="Contact" operand="D110.3">${wire(1)}${out(2)}</LdObject>`
      + `<LdObject xsi:type="Coil" operand="D111.F">${wire(2)}${out(3)}</LdObject></Rung></BodyContent>`,
    BLOCKS: `<BodyContent xsi:type="FBD"><Network evaluationOrder="1"><FbdObject xsi:type="DataSource" identifier="D110.3">${out(1)}</FbdObject>`
      + `<FbdObject xsi:type="DataSink" identifier="D112.0">${wire(1)}</FbdObject></Network></BodyContent>`,
  };
  let source = readFileSync(xml, 'utf8');
  for (const [name, body] of Object.entries(bodies)) {
    assert.equal(source.split(st(name)).length, 2, name);
    source = source.replace(st(name), body);
  }
  writeFileSync(xml, source);
  return xml;
}

try {
  execFileSync(process.execPath, [local('./check_st_for_limit.mjs'), executable, build('st-for-limit')], { stdio: 'inherit' });
  // NEST_CALL has a BMOV. The last word is a COUNT of 23 with bit F set.
  await check(build('st-nested-index', 'NEST_SET', 'NEST_INDEX'), [
    ['word', 'D', 100, [13, 14, 12, 13, 77, 12, 24, 55, 12, 13, 1, 11, 11, 0, 32791]],
  ]);
  // A trial from XML refuses the initial value of a variable, and ST_ELEMBIT does not use StartValue.
  const access = build('st-data-access', 'ST_ELEMBIT');
  const start = '<InitialValue><SimpleValue value="77"/></InitialValue>';
  const source = readFileSync(access, 'utf8');
  assert.equal(source.split(start).length, 2);
  writeFileSync(access, source.replace(start, ''));
  await check(access, [
    ['word', 'D', 60, [0x8001, 258, 1]],
    ['auto', 'M', 60, [true, true, true]],
    ['word', 'W', 100, [0, 0, 0, 0, 0, 0, 0, 16]],
  ]);
  const values = [
    ['signed_word', 'D', 100, [-32767, -32768]],
    ['word', 'D', 102, [0xfbff, 0xf9ff, 12, 17, 1, 1]],
    ['signed_word', 'D', 108, [-32766]],
    ['word', 'D', 112, [128]],
    ['auto', 'M', 100, [true, true, true, false]],
    ['word', 'D', 120, [15, 0x0f00, 60001, 4, ...[100006, -49996, 60000].flatMap((value) => [value & 0xffff, (value >>> 16) & 0xffff]), 0x7ffe]],
  ];
  await check(build('iec-word-bits'), values);
  await check(local('../samples/iec-word-bits.gx3'), values);
  await withMonitor(executable, diagrams(), [], async ({ command, read }) => {
    for (const expected of [[8, 0x8001, 0x0201], [0, 0x0001, 0x0200], [8, 0x8001, 0x0201]]) {
      await command('step');
      await checkDevices(read, 'word', 'D', 110, expected);
    }
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC word bits passed: 3 import XMLs, iec-word-bits and its GX3 match the CPU simulator of GX Works3; LD and FBD keep the other bits.');
