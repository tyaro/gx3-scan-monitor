// Every form that rust/gx3sim/src/instruction_evidence.json calls compared is in the converted projects of its records.
// The check scripts named there compare the values. Before a form is added, break it in the engine on purpose and see
// that the check fails on a value that was read from GX Works3 or a PLC: a form whose result nobody reads is no evidence.
// The records of a form name such a device. When a check or a project changes, its digest here no longer matches. Break
// the forms of that record again, correct the devices, drop the forms that no compared value notices, and only then
// write the new digest. tools/gx3_monitor.mjs, which the checks share, has no digest.
// Usage: node tools/check_instruction_evidence.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_instruction_evidence.mjs <gx3sim>');
const root = fileURLToPath(new URL('..', import.meta.url));
const { records, rows } = JSON.parse(readFileSync(join(root, 'rust/gx3sim/src/instruction_evidence.json'), 'utf8'));
const folder = mkdtempSync(join(tmpdir(), 'gx3-evidence-'));

/** The files of a record that are not the ones its forms were broken with. Line ends do not count, except in a GX3. */
const stale = (record, read = (file) => readFileSync(join(root, file))) =>
  [record.check, ...record.projects, record.expected, record.tree_from].filter((file) => {
    if (file === undefined) return false;
    const data = read(file);
    const bytes = file.endsWith('.gx3') ? data : data.toString('utf8').replaceAll('\r\n', '\n');
    return createHash('sha256').update(bytes).digest('hex') !== record.sha256[file];
  });

/** The ladder name of an instruction. A project saves contacts and coils as `a`, `b` and `c`, and adds a width to some names. */
const ladderName = ({ ld_operation: written, logic_type: logic, condition, operands }) => {
  const place = { l: 'LD', a: 'AND', o: 'OR' }[logic];
  const edge = { a: '', p: 'P', f: 'F' }[condition];
  if (written === 'a') return `${place}${edge}`;
  if (written === 'b') return logic === 'a' && !edge ? 'ANI' : `${place}${edge}I`;
  if (written === 'c') return 'OUT';
  if (['ME', 'EG'].includes(written)) return `${written}${edge}`;
  if (/^[<=>]+$/.test(written)) {
    const width = { A16s: '', A16u: '', A32s: 'D', A32u: 'D', Ar32: 'E', Ar64: 'ED', Ass: '$', Adt: 'DT', Atm: 'TM' }[operands[0].type];
    return `${place}${width}${written}${operands[0].type.endsWith('u') ? '_U' : ''}`;
  }
  return written.split('__')[0];
};

/** The forms in the trial data of a project, as `library language name types`. */
function forms(node, found = new Set()) {
  if (Array.isArray(node)) node.forEach((item) => forms(item, found));
  else if (node && typeof node === 'object') {
    if (node.callee_origin === 'external') {
      const [result] = node.result_types ?? [];
      const inputs = node.arguments.map((argument) => argument.move_types[0]).join(',');
      found.add(result
        ? `standard ST ${node.callee} ${inputs}→${Array.isArray(result) ? result[0] : result}`
        : `instruction ST ${node.callee} ${inputs}`);
    }
    // A function block of the library. The operands are declared, so its name is the form.
    if (node.callee_origin === 'native_fb') found.add(`standard FB ${node.fb_type} `);
    if (node.ld_operation !== undefined && node.operands) {
      found.add(`instruction LD ${ladderName(node)} ${node.operands.map((operand) => operand.type).join(',')}`);
    }
    if (node.version === 'fbd-mil-provisional-1' && node.inputs && node.name) {
      found.add(`standard FBD ${node.name} ${node.inputs.map(([, type]) => type).join(',')}`);
    }
    Object.values(node).forEach((item) => forms(item, found));
  }
  return found;
}

/**
 * Whether expected values cover a device. Words are `{start, words}`, bits a string from 0, `{start, bits}` or by name.
 * Several runs of a project are in `runs`, and one that covers the device is enough.
 */
const covers = ({ D = [], M = [], bits = {}, runs = [] }, device) => {
  const [, kind, digits] = device.match(/^([A-Z]+)(\d+)$/);
  const inside = ({ start, words, bits: flags }) => start <= digits && digits < start + (words ?? flags).length;
  const blocks = { D, M: typeof M === 'string' ? [{ start: 0, bits: M }] : M }[kind] ?? [];
  return device in bits || blocks.some(inside) || runs.some((run) => covers(run, device));
};

/** The expected values of the projects of a record: one set, or one for each project by its name. */
const expectedOf = (record) => {
  const values = JSON.parse(readFileSync(join(root, record.expected), 'utf8'));
  return (project) => (values.D || values.runs ? values : values[basename(project, '.gx3')]);
};

try {
  const contents = {};
  await Promise.all(Object.entries(records).map(async ([id, record]) => {
    assert.deepEqual(stale(record), [], `${id}: changed since the comparison, so break its forms again (see the top of this file)`);
    // A check that reads one value less is noticed.
    const shorter = (file) => {
      const data = readFileSync(join(root, file));
      return file === record.check ? Buffer.from(data.toString('utf8').replace(/D\d+|\d{2,}/, '')) : data;
    };
    assert.deepEqual(stale(record, shorter), [record.check], id);
    contents[id] = await Promise.all(record.projects.map(async (project) => {
      const output = join(folder, `${id}-${basename(project)}.json`);
      const tree = record.tree_from ? ['--tree-from', join(root, record.tree_from)] : [];
      await promisify(execFile)(resolve(executable), [join(root, project), ...tree, '--export-ir', output]);
      return [project, forms(JSON.parse(readFileSync(output, 'utf8')))];
    }));
  }));
  const used = new Set();
  for (const { library, language, name, types, operands, records: devices } of rows) {
    const form = `${library} ${language} ${name} ${operands ?? types}`;
    assert.equal(operands !== undefined, types === name, `${form}: operands are for a form that is only a name`);
    assert.ok(Object.keys(devices).length > 0, form);
    for (const [id, device] of Object.entries(devices)) {
      assert.match(device, /^[A-Z]+\d+$/, `${id} ${form}`);
      const holders = contents[id].filter(([, found]) => found.has(form));
      assert.ok(holders.length > 0, `${id} has no ${form}`);
      holders.forEach(([project]) => used.add(project));
      if (records[id].expected) {
        const expected = expectedOf(records[id]);
        assert.ok(holders.some(([project]) => covers(expected(project), device)), `${id} ${form}: ${device} is not compared`);
      }
    }
  }
  const listed = Object.values(records).flatMap((record) => record.projects);
  assert.deepEqual(listed.filter((project) => !used.has(project)), [], 'projects without a compared form');
  console.log(`Instruction evidence passed: ${rows.length} forms in ${listed.length} projects.`);
} finally {
  rmSync(folder, { recursive: true, force: true });
}
