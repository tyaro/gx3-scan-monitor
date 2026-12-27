// --instruction-support on two small libraries made here. They have the tables of MlibDB.db and SlibDB.db, which come
// with GX Works3 and are not part of this repository.
// Usage: node tools/check_instruction_support.mjs <gx3sim>
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_instruction_support.mjs <gx3sim>');
const folder = mkdtempSync(join(tmpdir(), 'gx3-support-'));

/** Each entry: [library name, FB (1) or not (2), public, operands, MIL template, CPU ids]. */
function library(file, entries) {
  const path = join(folder, file);
  const db = new DatabaseSync(path);
  db.exec(`CREATE TABLE InstructionTable(Id INTEGER, InstructionName TEXT, PouKindId INTEGER, OperandCount INTEGER, IsPublic INTEGER);
    CREATE TABLE MilCodeTable(InstructionId INTEGER, HeaderMilCode TEXT, RepeatMilCode TEXT, FooterMilCode TEXT);
    CREATE TABLE CpuTable(Id INTEGER, InstructionId INTEGER, CpuId INTEGER);`);
  entries.forEach(([name, kind, shown, operands, template, cpus], index) => {
    db.prepare('INSERT INTO InstructionTable VALUES(?,?,?,?,?)').run(index + 1, name, kind, operands, shown);
    db.prepare('INSERT INTO MilCodeTable VALUES(?,?,?,?)').run(index + 1, '', '', template);
    for (const cpu of cpus) db.prepare('INSERT INTO CpuTable VALUES(NULL,?,?)').run(index + 1, cpu);
  });
  db.close();
  return path;
}

const run = (...args) => spawnSync(resolve(executable), ['--instruction-support', ...args], { encoding: 'utf8' });
const report = (...args) => {
  const { status, stdout, stderr } = run(...args);
  assert.equal(status, 0, stderr);
  return stdout;
};

try {
  const instructions = library('MlibDB.db', [
    ['DPLUS_U', 2, 1, 3, '#D+_U3##@1##@2##@3', [1, 2]],
    ['DPLUS_U_M2', 2, 0, 3, '#D+_U3##@1##@2##@3', [3]],
    ['UDCNT1', 2, 1, 3, '#UDCNT13##@1##@3##@2', [1]],
    ['ANDD_LE_U', 2, 1, 2, '#ANDD<=_U2##@1##@2', [1]],
    // Two variants of one name. ST knows only the one that CPU 2 has.
    ['ODD_ONE', 2, 1, 1, '#ODD1##@1', [1]],
    ['BIN', 2, 1, 1, '#ODD1##@1', [2]],
    ['MAX', 2, 1, 3, '#MAX3##@1##@3##@2', [1]],
    ['DMAX', 2, 1, 3, '#DMAX3##@1##@3##@2', [1]],
    ['GP_CONOPEN', 2, 1, 5, '#GP.CONOPEN5##@1##@2##@3##@4##@5', [1]],
    ['G_NOTHING', 2, 1, 1, '#G.NOTHING1##@1', [1]],
    ['SP_FSTATUS', 2, 1, 6, '#SP.FSTATUS7##@1', [1]],
    ['BRSET', 2, 1, 1, '#BRSET1##@1', [1]],
  ]);
  const standard = library('SlibDB.db', [
    ['MAX', 2, 1, 2, 'LD {TRUE}\nMAX %IN%', [1, 2]],
    ['INT_TO_REAL', 2, 1, 1, '', [1]],
    ['INT_TO_WSTRING', 2, 1, 1, '', [1]],
    ['INT_TO_DINT', 2, 1, 1, '', [1]],
    ['SEL', 2, 1, 3, '', [1]],
    ['TON', 1, 1, 4, '', [1]],
    ['TON_10', 1, 1, 4, '', [2]],
    ['TON_E_M2', 1, 0, 4, '', [1]],
  ]);
  const output = join(folder, 'support.json');
  assert.match(report(instructions, '--cpu', '2'), /^命令\tODD\t仮登録\tST: BIN$/m);
  const text = report(instructions, standard, '--cpu', '1', '--json', output);
  const { rows, cpu_id: cpu, note, records } = JSON.parse(readFileSync(output, 'utf8'));
  assert.equal(cpu, 1);
  assert.ok(note.includes('確かめていません') && text.includes(note));
  const found = Object.fromEntries(rows.map((row) => [`${row.kind} ${row.name}`, row]));
  const states = Object.fromEntries(Object.entries(found).map(([key, row]) => [key, row.state]));
  assert.deepEqual(states, {
    '命令 D+_U': '仮登録',
    '命令 UDCNT1': '仮登録',
    '命令 ANDD<=_U': '仮登録',
    '命令 ODD': '未登録',
    // The function MAX and the instruction DMAX are registered, the instruction MAX is not.
    '命令 MAX': '未登録',
    '命令 DMAX': '仮登録',
    // Its template carries another number than the operands it declares.
    '命令 SP.FSTATUS': '仮登録',
    '命令 BRSET': '仮登録',
    '専用命令 GP.CONOPEN': '仮登録',
    '専用命令 G.NOTHING': '未登録',
    '汎用FUN MAX': '仮登録',
    '汎用FUN INT_TO_REAL': '仮登録',
    '汎用FUN INT_TO_WSTRING': '未登録',
    '汎用FUN INT_TO_DINT': '照合あり',
    '汎用FUN SEL': '照合あり',
    '汎用FB TON': '仮登録',
  });
  assert.deepEqual(found['命令 D+_U'].library_names, ['DPLUS_U']);
  assert.deepEqual(found['命令 D+_U'].forms.LD, ['A32u,A32u', 'A32u,A32u,A32u']);
  assert.deepEqual(found['専用命令 GP.CONOPEN'].forms, { ST: ['GP_CONOPEN'] });
  assert.deepEqual(found['命令 BRSET'].forms, { SFC: [''] });
  assert.deepEqual(found['汎用FUN INT_TO_REAL'].forms, { FBD: ['A16'], ST: ['A16→Ar32'] });
  assert.match(text, /^専用命令\tG\.NOTHING\t未登録\t$/m);
  assert.match(text, /^1\t汎用FUN\t2\t2\t1\t5$/m);

  // Only the compared form is marked, and it names its records.
  assert.match(text, /^汎用FUN\tSEL\t照合あり\tFBD: Abl,A16,A16 .*; ST: Abl,A16,A16→A16\*$/m);
  const [compared, ...others] = found['汎用FUN SEL'].compared;
  assert.deepEqual([compared.language, compared.types, others.length], ['ST', 'Abl,A16,A16→A16', 0]);
  assert.equal(records[Object.keys(compared.records)[0]].method, 'gxworks3-simulator');
  assert.deepEqual(found['命令 DMAX'].compared, []);

  // Without a CPU, one line for each CPU and kind.
  const all = report(instructions, standard);
  assert.match(all, /^1\t命令\t0\t6\t2\t8$/m);
  assert.match(all, /^2\t命令\t0\t2\t0\t2$/m);
  assert.match(all, /^2\t汎用FB\t0\t0\t1\t1$/m);
  assert.match(all, /^3\t命令\t0\t1\t0\t1$/m);

  // An existing file stays as it was, a library above all.
  const before = readFileSync(instructions);
  for (const target of [instructions, output]) {
    const { status, stderr } = run(instructions, '--cpu', '1', '--json', target);
    assert.notEqual(status, 0);
    assert.match(stderr, /既にあります/);
  }
  assert.deepEqual(readFileSync(instructions), before);

  for (const [args, message] of [
    [[instructions, '--json', join(folder, 'all.json')], /--cpu も/],
    [[instructions, '--cpu', '9'], /CPU 番号 9 はライブラリにありません/],
    [[instructions, '--cpu', 'R08'], /--cpu には/],
    [[], /MlibDB\.db/],
    [[join(folder, 'none.db')], /none\.db/],
    [[library('broken.db', [['ODD', 2, 1, 1, 'ODD', [1]]])], /ODD の命令名を読めません/],
  ]) {
    const { status, stderr } = run(...args);
    assert.notEqual(status, 0);
    assert.match(stderr, message);
  }
  console.log('Instruction support passed.');
} finally {
  rmSync(folder, { recursive: true, force: true });
}
