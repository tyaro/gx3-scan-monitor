import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { copyFile, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { DatabaseSync } from 'node:sqlite';
// GNU tar cannot write or read ZIP; use libarchive's bsdtar outside Windows.
const tar = process.platform === 'win32' ? 'tar' : 'bsdtar';

const [host] = process.argv.slice(2);
assert(host, 'node tools/check_external_if.mjs <gx3sim.exe>');
const directory = await mkdtemp(join(tmpdir(), 'gx3-external-if-'));
const definition = join(directory, 'interface.json');
const simple = 'samples/contact-coil.gx3';
const mixed = 'samples/st-diagrams/permit/converted.gx3';
const companion = 'samples/st-diagrams/companion.gx3';

async function check(project, signals, exitCode = 0, tree, trial) {
  await writeFile(definition, JSON.stringify({ version: 1, signals, trial }));
  const args = ['--check-external-if', project, definition];
  if (tree) args.push(tree);
  const result = spawnSync(resolve(host), args, { encoding: 'utf8', timeout: 30000 });
  assert.ifError(result.error);
  assert.equal(result.status, exitCode, result.stderr);
  return JSON.parse(result.stdout);
}

const input = { id: 'fan.start', address: 'm000', type: 'bool', direction: 'to_plc' };
const answer = { id: 'fan.running', address: 'M1', type: 'bool', direction: 'from_plc' };
const status = (report, id) => report.findings.find(finding => finding.id === id).status;

async function addressingFixture(name = 'addressing', indexedOutput = false) {
  const precedingRow = '_guid/00000000-0000-0000-0000-000000000002';
  const staging = await mkdtemp(join(directory, 'addressing-'));
  const members = execFileSync(tar, ['-tf', resolve(simple)], { encoding: 'utf8' }).trim().split(/\r?\n/);
  execFileSync(tar, ['-xf', resolve(simple), '-C', staging]);
  const base = 'd{s=D:a=100:vt=nn}';
  const indexed = `M{b=${base}:m=d{s=Zs:a=2:vt=nn}}`;
  const wordBit = operand => `M{b=${operand}:m=c{s=Dots:v=10}}`;
  for (const [suffix, table] of [['LDDB', 'LadderBlocks'], ['MILDB', 'MIL']]) {
    const member = members.find(name => name.endsWith(`_${suffix}.db`));
    assert(member);
    const db = new DatabaseSync(join(staging, member));
    try {
      const [{ data }] = db.prepare(`SELECT data FROM ${table}`).all();
      const output = indexedOutput
        ? 'M{b=M{b=d{s=D:a=200:vt=nn}:m=d{s=Zs:a=2:vt=nn}}:m=c{s=Dots:v=3}}'
        : wordBit(base);
      const modified = data.replace('d{s=M:a=0:vt=nn}', wordBit(indexed))
        .replace('d{s=M:a=1:vt=nn}', output);
      assert.notEqual(modified, data);
      assert.equal(db.prepare(`UPDATE ${table} SET data = ? WHERE data = ?`).run(modified, data).changes, 1);
      if (indexedOutput) {
        const type = table === 'LadderBlocks' ? ', blocktype' : '';
        assert.equal(db.prepare(`INSERT INTO ${table} (id, pos, data${type})
          SELECT ?, pos - 1, ?${type} FROM ${table}`).run(precedingRow, data).changes, 1);
      }
    } finally {
      db.close();
    }
  }
  if (indexedOutput) {
    // The traced rung is second in both the displayed and executed ladders.
    const step = members.find(name => name.endsWith('_stepinfo.db'));
    assert.ok(step);
    const db = new DatabaseSync(join(staging, step));
    try {
      assert.equal(db.prepare('INSERT INTO T_Block (Pos, BlockID, BodyID) ' +
        'SELECT Pos - 1, ?, BodyID FROM T_Block').run(precedingRow).changes, 1);
    } finally {
      db.close();
    }
  }
  const zip = join(directory, `${name}.zip`);
  execFileSync(tar, ['-a', '-cf', zip, '-C', staging, ...members]);
  const project = join(directory, `${name}.gx3`);
  await copyFile(zip, project);
  return project;
}

async function fbdTraceFixture() {
  const staging = await mkdtemp(join(directory, 'fbd-trace-'));
  const members = execFileSync(tar, ['-tf', resolve(mixed)], { encoding: 'utf8' }).trim().split(/\r?\n/);
  execFileSync(tar, ['-xf', resolve(mixed), '-C', staging]);
  const drawingMember = members.find(name => /_FBDDB\.db$/i.test(name));
  assert.ok(drawingMember);
  const milMember = members.find(name =>
    name.toLowerCase() === drawingMember.toLowerCase().replace('_fbddb.db', '_mildb.db'));
  assert.ok(milMember);

  const worksheet = new DatabaseSync(join(staging, drawingMember));
  const secondId = '_guid/00000000-0000-0000-0000-000000000002';
  let originalId;
  try {
    const { id, data } = worksheet.prepare('SELECT id, data FROM worksheet').get();
    originalId = id;
    const xml = Buffer.from(data).toString('utf16le');
    const edited = xml.replace('<expression>D100</expression>', '<expression>D100Z2</expression>');
    assert.notEqual(edited, xml);
    assert.equal(worksheet.prepare('INSERT INTO worksheet (id, data) VALUES (?, ?)').run(
      secondId, Buffer.from(edited, 'utf16le')).changes, 1);
  } finally {
    worksheet.close();
  }

  const mil = new DatabaseSync(join(staging, milMember));
  try {
    const { data } = mil.prepare('SELECT data FROM MIL WHERE id = ?').get(originalId);
    // The first occurrence is M100; the next is D100 on the typed ADD call.
    const operand = 'd{s=#:a=100:vt=nn}';
    const first = data.indexOf(operand);
    const address = data.indexOf(operand, first + operand.length);
    assert.ok(first >= 0 && address > first);
    const indexed = 'M{b=' + operand + ':m=d{s=Zs:a=2:vt=nn}}';
    const edited = data.slice(0, address) + indexed + data.slice(address + operand.length);
    assert.equal(mil.prepare('INSERT INTO MIL (id, pos, data, ConvTarget) ' +
      'SELECT ?, pos + 1, ?, ConvTarget FROM MIL WHERE id = ?').run(secondId, edited, originalId).changes, 1);
  } finally {
    mil.close();
  }

  const stepId = id => '{' + id.slice('_guid/'.length).toUpperCase() + '}';
  let inserted = 0;
  for (const member of members.filter(name => /_stepinfo\.db$/i.test(name))) {
    const step = new DatabaseSync(join(staging, member));
    try {
      inserted += step.prepare('INSERT INTO T_Block (Pos, BlockID, StepSize, BodyID) ' +
        'SELECT Pos + 1, ?, StepSize, BodyID FROM T_Block WHERE BlockID = ?').run(
        stepId(secondId), stepId(originalId)).changes;
    } finally {
      step.close();
    }
  }
  assert.equal(inserted, 1);
  const zip = join(directory, 'fbd-trace.zip');
  execFileSync(tar, ['-a', '-cf', zip, '-C', staging, ...members]);
  const project = join(directory, 'fbd-trace.gx3');
  await copyFile(zip, project);
  return project;
}


async function stTraceFixture(name, sourceIndex = 2) {
  const staging = await mkdtemp(join(directory, 'st-trace-'));
  const members = execFileSync(tar, ['-tf', resolve(mixed)], { encoding: 'utf8' }).trim().split(/\r?\n/);
  execFileSync(tar, ['-xf', resolve(mixed), '-C', staging]);
  const sourceMember = members.find(name => /_STDB\.db$/i.test(name));
  assert.ok(sourceMember);
  const milMember = members.find(name =>
    name.toLowerCase() === sourceMember.toLowerCase().replace('_stdb.db', '_mildb.db'));
  assert.ok(milMember);

  const source = new DatabaseSync(join(staging, sourceMember));
  try {
    const { id, data } = source.prepare('SELECT id, data FROM StBlocks').get();
    const edited = data.replace('D100 + D101', 'D100Z' + sourceIndex + ' + D101')
      .replace('D111 :=', 'D50Z2 :=');
    assert.notEqual(edited, data);
    assert.equal(source.prepare('UPDATE StBlocks SET data = ? WHERE id = ?').run(edited, id).changes, 1);

    const mil = new DatabaseSync(join(staging, milMember));
    try {
      const { data } = mil.prepare('SELECT data FROM MIL WHERE id = ?').get(id);
      const d100 = 'd{s=#:a=100:vt=nn}';
      const first = data.indexOf(d100);
      const second = data.indexOf(d100, first + d100.length);
      assert.ok(first >= 0 && second > first);
      const index = device => 'M{b=' + device + ':m=d{s=Zs:a=2:vt=nn}}';
      const edited = (data.slice(0, second) + index(d100) + data.slice(second + d100.length))
        .replace('d{s=#:a=111:vt=nn}', index('d{s=#:a=50:vt=nn}'));
      assert.equal(mil.prepare('UPDATE MIL SET data = ? WHERE id = ?').run(edited, id).changes, 1);
    } finally {
      mil.close();
    }
  } finally {
    source.close();
  }

  const zip = join(directory, name + '.zip');
  execFileSync(tar, ['-a', '-cf', zip, '-C', staging, ...members]);
  const project = join(directory, name + '.gx3');
  await copyFile(zip, project);
  return project;
}

async function withTraceMonitor(project, args, verify) {
  const child = spawn(resolve(host), [
    '--monitor', project, '--scan-ms', '10', '--operation-error', 'stop', ...args,
  ], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
  const exited = once(child, 'close');
  const lines = createInterface({ input: child.stdout });
  const startup = (async () => {
    for await (const line of lines) {
      const match = /^SCAN-monitor (http:\/\/127\.0\.0\.1:\d+)$/.exec(line);
      if (match) return match[1];
    }
    throw new Error('SCAN-MONITOR exited before startup');
  })();
  try {
    const origin = await Promise.race([startup, delay(20_000, undefined, { ref: false }).then(() => {
      throw new Error('SCAN-MONITOR startup timed out');
    })]);
    const runPath = '/api/v1/runs/1';
    const get = path => fetch(origin + path, { signal: AbortSignal.timeout(5000) });
    const post = (path, body) => fetch(origin + path, {
      method: 'POST',
      headers: { Origin: origin, 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(5000),
    });
    let run;
    for (let attempt = 0; attempt < 100; attempt++) {
      run = await (await get(runPath)).json();
      if (run.state === 'paused' || run.diagnostic) break;
      await delay(100);
    }
    assert.equal(run.state, 'paused', run.diagnostic);
    const command = (view, action, options) => post(runPath + '/commands', {
      generation: view.generation, expected_cursor: view.cursor, op_id: randomUUID(), action, ...options,
    });
    await verify({ get, run, command });
    assert.equal((await post('/api/v1/shutdown', {})).status, 204);
    const [code] = await exited;
    assert.equal(code, 0);
  } finally {
    lines.close();
    if (child.exitCode === null && child.signalCode === null) child.kill();
    await exited;
  }
}

async function checkMonitorTrace(project, expected, failedTrace) {
  await withTraceMonitor(project, ['--set', 'Z2=-1', '--set-at', '0.01:Z2=2', '--set-at', '0.03:Z2=-101'],
    async ({ get, run, command }) => {
      for (const [action, options] of [['run', {}], ['step', { trace_fc: '0' }]]) {
        const rejected = await command(run, action, { trace_addresses: true, ...options });
        assert.equal(rejected.ok, false);
        assert.match(await rejected.text(), /実効番地の記録は単独で1回送り/);
      }
      const projectInfo = await (await get('/api/v1/projects/current')).json();
      for (const [end, trace] of expected.entries()) {
        const response = await command(run, 'step', { trace_addresses: true });
        assert.equal(response.status, 200);
        run = await response.json();
        assert.equal(run.state, 'paused');
        assert.equal(run.end, end);
        assert.equal(run.frame.virtual_time_ns, end * 10_000_000);
        assert.deepEqual(run.address_trace, trace);
        for (const { scheduled_block: [program, position], ld_row: [body, row] } of trace.events) {
          const block = projectInfo.blocks.find(item =>
            item.program_position === program && item.block_position === position);
          assert.ok(block?.sheets?.length, 'The scheduled block must have a drawing');
          const [drawing] = block.sheets;
          assert.equal(drawing.language, 'LD');
          assert.equal(drawing.body_member, body);
          assert.equal(drawing.read_error, null);
          const response = await get('/api/v1/projects/' + run.project_id +
            '/sheets/' + encodeURIComponent(drawing.id));
          assert.equal(response.status, 200);
          const sheet = await response.json();
          assert.equal(sheet.id, drawing.id);
          assert.equal(sheet.language, 'LD');
          assert.equal(sheet.rungs.length, 2);
          assert.equal(sheet.rungs[1].row_id, row);
        }
      }
      const ordinary = await command(run, 'step');
      assert.equal(ordinary.status, 200);
      run = await ordinary.json();
      assert.equal(run.end, expected.length);
      assert.equal(Object.hasOwn(run, 'address_trace'), false);

      const failed = await command(run, 'step', { trace_addresses: true });
      assert.equal(failed.status, 409);
      const { error, run: failedRun } = await failed.json();
      assert.match(error, /device_out_of_range/);
      assert.equal(failedRun.state, 'failed');
      assert.equal(failedRun.end, run.end);
      assert.equal(failedRun.cursor, run.cursor);
      assert.deepEqual(failedRun.frame, run.frame);
      assert.equal(failedRun.checkpoint_available, false);
      assert.deepEqual(failedRun.address_trace, failedTrace);
      assert.deepEqual(failedTrace.events[0].ld_row, expected[0].events[0].ld_row);
      run = failedRun;
      const reset = await command(run, 'reset');
      assert.equal(reset.status, 200);
      run = await reset.json();
      assert.equal(run.state, 'paused');
      assert.equal(Object.hasOwn(run, 'address_trace'), false);
    });
}

let server;
try {
  const signals = [input, answer, { ...answer, id: 'maintenance', address: 'M90', maintenance: true }];
  const ready = await check(simple, signals);
  assert.equal(ready.status, 'ready');
  assert.deepEqual(ready, await check(simple, signals));
  assert.deepEqual(ready.coverage.limitations, []);
  assert.deepEqual(ready.read_only_tags, [
    { signalId: 'fan.running', address: 'M1', dataType: 'bit', writable: false },
  ]);
  assert.equal(ready.findings[0].address, 'M0');
  assert.equal(ready.findings[0].uses[0].access, 'read');
  assert.equal(ready.findings[1].uses[0].access, 'write');
  assert.equal(status(ready, 'maintenance'), 'maintenance');
  const directOnly = await check(simple, signals, 0, undefined, { scans: 1, scan_ms: 10 });
  assert.deepEqual(directOnly.read_only_tags, ready.read_only_tags);
  assert.equal(directOnly.findings[1].runtime.status, 'not_observed');

  const invalid = await check(simple, [
    answer, { ...answer, id: 'orphan', address: 'M90' },
    { ...answer, id: 'reversed', address: 'M0' },
    { ...answer, id: 'wrong-type', type: 'real' },
    { ...answer, id: 'overflow', address: 'D4294967295', type: 'real' },
    { ...answer, id: 'indirect', address: 'D0Z0', type: 'int' },
  ], 1);
  assert.equal(invalid.read_only_tags, null);
  assert.equal(status(invalid, 'orphan'), 'orphan_candidate');
  assert.equal(status(invalid, 'reversed'), 'direction_conflict');
  assert.equal(status(invalid, 'wrong-type'), 'type_conflict');
  assert.equal(status(invalid, 'overflow'), 'invalid_range');
  assert.equal(status(invalid, 'indirect'), 'unresolved_address');

  const addressed = await addressingFixture();
  const fixedBit = { ...answer, id: 'fixed', address: 'D100.A' };
  const indexedSignals = [fixedBit, { ...input, id: 'indexed', address: 'D100.AZ2' }];
  const fixed = await check(addressed, [fixedBit]);
  assert.deepEqual(fixed.read_only_tags, [
    { signalId: 'fixed', address: 'D100.A', dataType: 'bit', writable: false },
  ]);
  assert.equal(fixed.indirect_uses.length, 1);
  assert.deepEqual(fixed.indirect_uses[0].addressing, {
    kind: 'indexed_word_bit', base: 'D100.A', index: 'Z2',
  });
  assert.equal(fixed.indirect_uses[0].access, 'read');
  const indexed = await check(addressed, indexedSignals, 1);
  assert.equal(status(indexed, 'indexed'), 'unresolved_address');
  assert.equal(indexed.read_only_tags, null);

  const tracedProject = await addressingFixture('address-trace', true);
  const traceResult = execFileSync(resolve(host), [
    tracedProject, '--trace-addresses', '--scans', '2', '--scan-ms', '10',
    '--set', 'Z2=-1', '--set-at', '0.01:Z2=2',
  ], { encoding: 'utf8', timeout: 30000 });
  const traces = traceResult.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.deepEqual(traces.map(scan => [scan.scan, scan.virtual_ms, scan.status, scan.trace.omitted]), [
    [1, 10, 'completed', 0], [2, 20, 'completed', 0],
  ]);
  assert.deepEqual(traces.map(scan => scan.trace.events.map(event =>
    [event.access, event.index_register, event.index_value, event.effective_address]
  )), [
    [['read', 2, -1, 'D99.A'], ['write', 2, -1, 'D199.3']],
    [['read', 2, 2, 'D102.A'], ['write', 2, 2, 'D202.3']],
  ]);

  const failure = spawnSync(resolve(host), [
    tracedProject, '--trace-addresses', '--scans', '1', '--operation-error', 'stop',
    '--set', 'Z2=-101',
  ], { encoding: 'utf8', timeout: 30000 });
  assert.ifError(failure.error);
  assert.equal(failure.status, 1, failure.stderr);
  const failed = JSON.parse(failure.stdout.trim());
  assert.equal(failed.status, 'failed');
  assert.match(failed.error, /device_out_of_range/);
  assert.equal(failed.trace.omitted, 0);
  assert.deepEqual(failed.trace.events.map(event => [
    event.access, event.operand, event.index_register, event.index_value, event.word_bit,
    event.effective_address, event.error,
  ]), [['read', 'D100Z2', 2, -101, 10, null, 'device_out_of_range']]);
  await checkMonitorTrace(tracedProject, traces.map(({ trace }) => trace), failed.trace);

  const mixedTrace = await fbdTraceFixture();
  await withTraceMonitor(mixedTrace, ['--tree-from', companion, '--set', 'Z2=2'],
    async ({ get, run, command }) => {
      const project = await (await get('/api/v1/projects/current')).json();
      const response = await command(run, 'step', { trace_addresses: true });
      assert.equal(response.status, 200);
      run = await response.json();
      const [event] = run.address_trace.events;
      assert.equal(run.address_trace.events.length, 1);
      assert.equal(event.effective_address, 'D102');
      const [program, position] = event.scheduled_block;
      const block = project.blocks.find(item => item.program_position === program && item.block_position === position);
      assert.deepEqual(block.sheets.map(sheet => sheet.language), ['FBD', 'FBD']);
      assert.notDeepEqual(block.sheets[0].execution_key, event.scheduled_sheet);
      assert.deepEqual(block.sheets[1].execution_key, event.scheduled_sheet);

    });


  const stTrace = await stTraceFixture('st-indexed');
  await withTraceMonitor(stTrace, [
    '--tree-from', companion, '--set', 'D99=11', '--set', 'D100=20',
    '--set', 'D102=30', '--set', 'D101=10',
    '--watch', 'D49', '--watch', 'D50', '--watch', 'D52',
    '--set', 'Z2=-1', '--set-at', '0.01:Z2=0', '--set-at', '0.02:Z2=2', '--set-at', '0.03:Z2=-51',
  ], async ({ get, run, command }) => {
    const project = await (await get('/api/v1/projects/current')).json();
    const stBlock = project.blocks.find(item => item.sheets?.some(sheet => sheet.language === 'ST'));
    assert.ok(stBlock);
    const sheet = stBlock.sheets.find(sheet => sheet.language === 'ST');
    const source = await (await get('/api/v1/projects/' + run.project_id +
      '/sheets/' + encodeURIComponent(sheet.id))).json();
    assert.equal(source.execution.language, 'ST');
    assert.deepEqual(sheet.execution_key, source.execution.key);
    assert.match(source.text, /D100Z2/);
    assert.match(source.text, /D50Z2/);

    for (const [index, read, write, value] of [[-1, 'D99', 'D49', 22], [0, 'D100', 'D50', 31], [2, 'D102', 'D52', 41]]) {
      const response = await command(run, 'step', { trace_addresses: true });
      assert.equal(response.status, 200);
      run = await response.json();
      assert.deepEqual(run.address_trace.events.map(event =>
        [event.access, event.effective_address, event.index_value, event.scheduled_sheet]), [
        ['read', read, index, sheet.execution_key], ['write', write, index, sheet.execution_key],
      ]);
      assert.equal(run.frame.points.find(point => point.name === write)?.value, value);
    }

    const response = await command(run, 'step', { trace_addresses: true });
    assert.equal(response.status, 409);
    const failed = await response.json();
    assert.match(failed.error, /device_out_of_range/);
    assert.deepEqual(failed.run.frame, run.frame);
    assert.deepEqual(failed.run.address_trace.events.map(event =>
      [event.access, event.effective_address, event.index_value, event.error ?? null]), [
      ['read', 'D49', -51, null], ['write', null, -51, 'device_out_of_range'],
    ]);
  });

  const failedRead = spawnSync(resolve(host), [
    stTrace, '--tree-from', companion, '--operation-error', 'stop',
    '--trace-addresses', '--scans', '1', '--set', 'Z2=-101',
  ], { encoding: 'utf8', timeout: 30000 });
  assert.ifError(failedRead.error);
  assert.equal(failedRead.status, 1, failedRead.stderr);
  const [invalidRead] = JSON.parse(failedRead.stdout).trace.events;
  assert.equal(invalidRead.access, 'read');
  assert.equal(invalidRead.effective_address, null);
  assert.equal(invalidRead.error, 'device_out_of_range');

  const mismatch = await stTraceFixture('st-wrong-index', 3);
  const rejected = spawnSync(resolve(host), [mismatch, '--tree-from', companion, '--scans', '1'],
    { encoding: 'utf8', timeout: 30000 });
  assert.ifError(rejected.error);
  assert.equal(rejected.status, 1, rejected.stderr);
  assert.match(rejected.stderr, /STデバイス D100Z3 とMIL .* が不一致/);


  const trialSignals = [
    { ...input, id: 'indexed.input', address: 'D99', type: 'int' },
    { ...answer, id: 'indexed.output', address: 'D49', type: 'int' },
    { ...input, id: 'indexed.reversed', address: 'D50', type: 'int' },
    { ...answer, id: 'indexed.wrong_type', address: 'D52', type: 'real' },
    { ...answer, id: 'indexed.unseen', address: 'D220', type: 'int' },
    { ...input, id: 'indexed.attempted', address: 'D49', type: 'int' },
    { ...answer, id: 'indexed.out_of_range', address: 'D4294967295', type: 'real' },
  ];
  const trial = { scans: 3, scan_ms: 10, inputs: ['Z2=-1'],
    timed_inputs: ['0.01:Z2=0', '0.02:Z2=2'] };
  const staticTrial = await check(stTrace, trialSignals, 1, companion);
  const observed = await check(stTrace, trialSignals, 1, companion, trial);
  assert.equal(observed.runtime.status, 'completed');
  assert.deepEqual(observed.runtime.settings, trial);
  assert.deepEqual(observed.runtime.scans.map(scan => [scan.scan, scan.status, scan.events]),
    [[1, 'completed', 2], [2, 'completed', 2], [3, 'completed', 2]]);
  assert.deepEqual(observed.findings.map(({ runtime }) => runtime.status),
    ['observed', 'observed', 'observed_mismatch', 'observed_mismatch', 'not_observed',
      'observed_mismatch', 'not_applicable']);
  assert.equal(status(observed, 'indexed.out_of_range'), 'invalid_range');
  assert.deepEqual(observed.findings[1].runtime.uses, [{
    address: 'D49', start: 49, end: 49, word_bit: null, mil_type: 'A16s',
    access: 'write', count: 1, first_scan: 1, last_scan: 1,
  }]);
  const { runtime, findings, ...staticPart } = observed;
  assert.deepEqual({ ...staticPart, findings: findings.map(({ runtime, ...finding }) => finding) }, staticTrial);
  assert.equal(observed.read_only_tags, null);

  const stoppedTrial = { scans: 3, scan_ms: 10, inputs: ['Z2=2'], timed_inputs: ['0.01:Z2=-51'] };
  const stopped = await check(stTrace, trialSignals, 1, companion, stoppedTrial);
  assert.equal(stopped.runtime.status, 'stopped');
  assert.deepEqual(stopped.runtime.scans.map(scan => scan.status), ['completed', 'stopped']);
  assert.equal(stopped.findings[5].runtime.status, 'inconclusive');
  assert.deepEqual(stopped.findings[5].runtime.uses, []);
  assert.equal(stopped.runtime.stopped_trace.events[0].effective_address, 'D49');
  assert.equal(stopped.runtime.stopped_trace.events.at(-1).error, 'device_out_of_range');

  const analog = { ...answer, id: 'fan.frequency', address: 'D121', type: 'int' };
  const mixedSignals = [
    analog,
    { ...answer, id: 'st.frequency', address: 'D110', type: 'int' },
    { ...answer, id: 'fbd.running', address: 'M130' },
    { ...input, id: 'common.start', address: 'M100' },
  ];
  const mixedReady = await check(mixed, mixedSignals, 0, companion);
  assert.equal(mixedReady.coverage.st_sheets, 1);
  assert.equal(mixedReady.coverage.fbd_sheets, 1);
  assert.deepEqual(mixedReady.callable_pous, []);
  assert.deepEqual(mixedReady.calls, []);
  assert(mixedReady.coverage.limitations.includes('unresolved_project_calls'));
  assert.equal(mixedReady.findings[0].uses[0].block, 'LadderTrial');
  for (const [index, language, block, position] of [
    [1, 'ST', 'SourceTrial', 5],
    [2, 'FBD', 'FunctionTrial', 19],
  ]) {
    const write = mixedReady.findings[index].uses.find(use => use.access === 'write');
    assert.deepEqual([write.language, write.block, write.mil_position], [language, block, position]);
  }
  const common = mixedReady.findings[3].uses;
  assert.deepEqual([...new Set(common.map(use => use.language))].sort(), ['FBD', 'LD', 'ST']);
  assert(common.every(use => use.access === 'read'));
  assert.deepEqual(mixedReady.read_only_tags, [
    { signalId: 'fan.frequency', address: 'D121', dataType: 'i16', writable: false },
    { signalId: 'st.frequency', address: 'D110', dataType: 'i16', writable: false },
    { signalId: 'fbd.running', address: 'M130', dataType: 'bit', writable: false },
  ]);
  const pendingSignals = [...mixedSignals, { ...answer, id: 'pending', address: 'M90' }];
  const pending = await check(mixed, pendingSignals, 1, companion);
  assert.equal(status(pending, 'pending'), 'unresolved');
  console.log('Equipment IF: read/write evidence, read-only tags, and unresolved call coverage');

  const inputs = join(directory, 'inputs');
  await mkdir(inputs);
  await Promise.all([
    copyFile(simple, join(inputs, 'simple.gx3')),
    copyFile(addressed, join(inputs, 'addressing.gx3')),
    copyFile(mixed, join(inputs, 'mixed.gx3')),
    copyFile(stTrace, join(inputs, 'st-indexed.gx3')),
    copyFile(companion, join(inputs, 'tree.gx3')),
    writeFile(join(inputs, 'ready.json'), JSON.stringify({ version: 1, signals })),
    writeFile(join(inputs, 'addressing.json'), JSON.stringify({ version: 1, signals: indexedSignals })),
    writeFile(join(inputs, 'mixed-ready.json'), JSON.stringify({ version: 1, signals: mixedSignals })),
    writeFile(join(inputs, 'pending.json'), JSON.stringify({ version: 1, signals: pendingSignals })),
    writeFile(join(inputs, 'trial.json'), JSON.stringify({ version: 1, signals: trialSignals, trial })),
    writeFile(join(inputs, 'stopped.json'), JSON.stringify({ version: 1, signals: trialSignals, trial: stoppedTrial })),
  ]);
  server = spawn(resolve(host), ['--st-fb', 'rest', directory, '0'], { stdio: ['ignore', 'ignore', 'pipe'] });
  const port = await new Promise((ready, reject) => {
    let text = '';
    const timer = setTimeout(() => reject(new Error(`REST startup: ${text}`)), 15000);
    server.once('error', error => {
      clearTimeout(timer);
      reject(error);
    });
    server.once('exit', code => {
      clearTimeout(timer);
      reject(new Error(`REST exited ${code}: ${text}`));
    });
    server.stderr.on('data', chunk => {
      text += chunk;
      const match = text.match(/http:\/\/127\.0\.0\.1:(\d+)\//);
      if (match) {
        clearTimeout(timer);
        ready(match[1]);
      }
    });
  });
  const requests = [
    { standard: 'simple.gx3', definition: 'ready.json' },
    { standard: 'addressing.gx3', definition: 'addressing.json' },
    { standard: 'mixed.gx3', definition: 'mixed-ready.json', compressed: 'tree.gx3' },
    { standard: 'mixed.gx3', definition: 'pending.json', compressed: 'tree.gx3' },
    { standard: 'st-indexed.gx3', definition: 'trial.json', compressed: 'tree.gx3' },
    { standard: 'st-indexed.gx3', definition: 'stopped.json', compressed: 'tree.gx3' },
  ];
  const expected = [ready, indexed, mixedReady, pending, observed, stopped];
  for (const [index, request] of requests.entries()) {
    const reply = await fetch(`http://127.0.0.1:${port}/api/v1/scada/validate-external-if`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(request),
      signal: AbortSignal.timeout(30000),
    });
    assert.equal(reply.status, 200);
    assert.deepEqual(await reply.json(), expected[index]);
  }
  const commands = [
    { id: 1, method: 'tools/list' },
    ...requests.map((arguments_, index) => ({
      id: index + 2, method: 'tools/call',
      params: { name: 'gx3_validate_external_if', arguments: arguments_ },
    })),
  ];
  const replies = execFileSync(resolve(host), ['--st-fb', 'mcp', directory], {
    input: commands.map(command => JSON.stringify({ jsonrpc: '2.0', ...command })).join('\n') + '\n',
    encoding: 'utf8',
    timeout: 30000,
  }).trim().split(/\r?\n/).map(line => JSON.parse(line));
  const tool = replies[0].result.tools.find(item => item.name === 'gx3_validate_external_if');
  assert.deepEqual(tool.inputSchema.required, ['standard', 'definition']);
  assert.equal(tool.inputSchema.properties.compressed.type, 'string');
  for (const [index, reply] of replies.slice(1).entries()) {
    assert.equal(reply.result.isError, expected[index].status === 'rejected');
    assert.deepEqual(reply.result.structuredContent, expected[index]);
  }
  console.log('Equipment IF: CLI, REST and MCP reports match for accepted and unresolved definitions');
} finally {
  if (server?.pid && server.exitCode === null && server.signalCode === null) {
    const exit = once(server, 'exit');
    server.kill();
    await exit;
  }
  await rm(directory, { recursive: true });
}
