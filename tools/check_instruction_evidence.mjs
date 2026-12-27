// Every form that rust/gx3sim/src/instruction_evidence.json calls compared is in the converted projects of its records.
// The check scripts named there compare the values. Before a form is added, break it in the engine on purpose and see
// that the check fails on a value that was read from GX Works3 or a PLC: a form whose result nobody reads is no evidence.
// Usage: node tools/check_instruction_evidence.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_instruction_evidence.mjs <gx3sim>');
const root = fileURLToPath(new URL('..', import.meta.url));
const { records, rows } = JSON.parse(readFileSync(join(root, 'rust/gx3sim/src/instruction_evidence.json'), 'utf8'));
const folder = mkdtempSync(join(tmpdir(), 'gx3-evidence-'));

/** The ladder name of a contact or coil, which a project saves as `a`, `b` or `c`. */
const ladderName = ({ ld_operation: written, logic_type: logic, condition }) => {
  const names = { a: { l: 'LD', a: 'AND', o: 'OR' }, b: { l: 'LDI', a: 'ANI', o: 'ORI' }, c: { '': 'OUT' } };
  return names[written] && condition === 'a' ? names[written][logic] : written;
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
        : `instruction ST ${node.callee} ${node.callee}`);
    }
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

try {
  const contents = {};
  await Promise.all(Object.entries(records).map(async ([id, record]) => {
    assert.ok(existsSync(join(root, record.check)), record.check);
    contents[id] = await Promise.all(record.projects.map(async (project) => {
      const output = join(folder, `${id}-${basename(project)}.json`);
      const tree = record.tree_from ? ['--tree-from', join(root, record.tree_from)] : [];
      await promisify(execFile)(resolve(executable), [join(root, project), ...tree, '--export-ir', output]);
      return [project, forms(JSON.parse(readFileSync(output, 'utf8')))];
    }));
  }));
  const used = new Set();
  for (const { library, language, name, types, records: ids } of rows) {
    const form = `${library} ${language} ${name} ${types}`;
    assert.ok(ids.length > 0, form);
    for (const id of ids) {
      const holders = contents[id].filter(([, found]) => found.has(form));
      assert.ok(holders.length > 0, `${id} has no ${form}`);
      holders.forEach(([project]) => used.add(project));
    }
  }
  const listed = Object.values(records).flatMap((record) => record.projects);
  assert.deepEqual(listed.filter((project) => !used.has(project)), [], 'projects without a compared form');
  console.log(`Instruction evidence passed: ${rows.length} forms in ${listed.length} projects.`);
} finally {
  rmSync(folder, { recursive: true, force: true });
}
