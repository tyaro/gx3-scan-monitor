import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
// GNU tar cannot write or read ZIP; use libarchive's bsdtar outside Windows.
const tar = process.platform === 'win32' ? 'tar' : 'bsdtar';

const [hostArg] = process.argv.slice(2);
assert(hostArg && process.argv.length === 3, 'node tools/check_scada_bindings.mjs <gx3sim.exe>');
const host = resolve(hostArg);
await mkdir('rust/target', { recursive: true });
const workspace = await mkdtemp(resolve('rust/target/scada-bindings-'));
const inputs = join(workspace, 'inputs');
await mkdir(inputs);

async function synthetic(file, base, { pvKind = 6, capacityKWords = 32 } = {}) {
  const staging = await mkdtemp(join(workspace, 'gx3-'));
  await writeFile(join(staging, 'Config.xml'),
    '<Project><Config ArchiveType="0" Unit="R08CPU" UnitId="4098"/></Project>');
  const membersInArchive = ['Config.xml', 'TagFbSetting.xml', 'LabelData.db'];
  if (capacityKWords !== null) {
    const header = Buffer.alloc(128);
    header.writeUInt16LE(128);
    header.writeUInt16LE(header.length, 2);
    header.writeUInt16LE(4098, 14);
    const name = Buffer.from('DEMO\0', 'utf16le');
    const record = Buffer.alloc(14);
    record.writeUInt32LE((record.length + name.length) / 2);
    record.writeUInt16LE(0x3300, 4);
    record.writeUInt16LE(0x0100, 6);
    record.writeUInt16LE(2, 8);
    record.writeUInt16LE(capacityKWords, 10);
    record.writeUInt16LE(name.length / 2, 12);
    await writeFile(join(staging, 'CPU.PRM'), Buffer.concat([header, record, name, Buffer.alloc(4, 255)]));
    membersInArchive.push('CPU.PRM');
  }
  await writeFile(join(staging, 'TagFbSetting.xml'), `<TagFbSetting><ApplyTagFbSettingRows>
     <ApplyRow No="1" Name="DEMO_LOOP" ApplyName="DEMO_LOOP" TagType="SWM" TagStruct="M+TM_SWM"/>
   </ApplyTagFbSettingRows></TagFbSetting>`);
  const db = new DatabaseSync(join(staging, 'LabelData.db'));
  try {
    db.exec(`
      CREATE TABLE LabelTbl(LabelID TEXT, LabelTypeID INTEGER);
      CREATE TABLE ColumnDataTbl(LabelID TEXT, RowID INTEGER, ColumnID INTEGER, ColumnStrValue TEXT, ColumnIntValue INTEGER);
      CREATE TABLE InstanceLayerTbl(InstanceID INTEGER, ParentInstanceID INTEGER, LabelID TEXT, RowID INTEGER);
      CREATE TABLE DeviceAssignTbl(LabelID TEXT, RowID INTEGER, RelatedLabelID TEXT, RelatedRowID INTEGER, InstanceID INTEGER, MELSECDevice TEXT);
      INSERT INTO LabelTbl VALUES ('100', 5122);
      INSERT INTO ColumnDataTbl VALUES ('100', 1, 2, 'DEMO_LOOP', NULL), ('100', 1, 3, 'M+TM_SWM', 99);
      INSERT INTO InstanceLayerTbl VALUES (1, -1, '100', 1);
    `);
    const columns = db.prepare("INSERT INTO ColumnDataTbl VALUES ('200', ?, 2, ?, NULL), ('200', ?, 3, NULL, ?)");
    const instance = db.prepare("INSERT INTO InstanceLayerTbl VALUES (?, 1, '200', ?)");
    const device = db.prepare("INSERT INTO DeviceAssignTbl VALUES ('100', 1, '200', ?, ?, ?)");
    const members = [
      ['FUNC', 0, 4], ['MAN', 1, 1, '3'], ['AUT', 1, 1, '4'], ['CAS', 1, 1, '5'],
      ['MANI', 2, 1, '3'], ['AUTI', 2, 1, '4'], ['CASI', 2, 1, '5'], ['TRKF', 4, 1, 'D'],
      ['PV', 10, pvKind], ['MV', 12, 6], ['SVC', 14, 6], ['SV', 90, 6],
    ];
    for (const [index, [name, offset, kind, bit]] of members.entries()) {
      const row = index + 1;
      columns.run(row, name, row, kind);
      instance.run(row + 1, row);
      device.run(row, row + 1, `ZR${base + offset}${bit ? `.${bit}` : ''}`);
    }
  } finally {
    db.close();
  }
  const zip = join(workspace, 'fixture.zip');
  execFileSync(tar, ['-a', '-cf', zip, '-C', staging, ...membersInArchive]);
  await copyFile(zip, join(inputs, file));
  await rm(zip);
}

async function tagmap(file, base, type = 'SWM') {
  await writeFile(join(inputs, file),
    `TagName,TagTypeName,BlockNo,MappedWordDeviceNo\nDEMO_LOOP,${type},1,${base}\n`);
}

function assertReady(result, tags, skipped) {
  assert.equal(result.status, 'ready');
  assert.equal(result.compatible, true);
  assert.equal(result.scada_read.ready, true);
  assert.equal(result.scada_read.skipped_count, skipped);
  assert.equal(result.scada_read.instruments.length, tags);
  for (const instrument of result.scada_read.instruments) {
    assert.equal(instrument.signals.length, 11);
    for (const { hub, slot_type: slotType } of instrument.signals) {
      assert.equal(hub.writable, false);
      assert.equal(slotType, hub.dataType === 'bit' ? 'bool' : 'number');
      if (hub.dataType === 'f32') assert.equal(hub.wordOrder, 'low_high');
    }
  }
}

let server;
try {
  await synthetic('valid.gx3', 100);
  await synthetic('wrong-member.gx3', 100, { pvKind: 2 });
  await synthetic('missing-capacity.gx3', 100, { capacityKWords: null });
  // SV starts at the largest representable ZR word and needs a second word.
  const overflow = 0xffff_ffff - 90;
  await synthetic('range.gx3', overflow, { capacityKWords: null });
  const lastWord = 32 * 1024 - 1;
  // SV at +90 takes two words. Move the start by one word to cross the boundary.
  const endInside = lastWord - 91;
  await synthetic('inside.gx3', endInside);
  await synthetic('outside.gx3', endInside + 1);
  await tagmap('inside.csv', endInside);
  await tagmap('outside.csv', endInside + 1);
  await tagmap('valid.csv', 100);
  await tagmap('old-allocation.csv', 200);
  await tagmap('wrong-tag.csv', 100, '2PIDH');
  await tagmap('range.csv', overflow);
  if (process.platform === 'win32') {
    const csv = join(workspace, 'TAGMAP.csv');
    const cab = join(workspace, 'synthetic.cab');
    await copyFile(join(inputs, 'valid.csv'), csv);
    execFileSync('makecab.exe', [csv, cab], { cwd: workspace });
    await copyFile(cab, join(inputs, 'valid.fadb'));
    await writeFile(join(inputs, 'invalid.fadb'), 'not a cabinet');
  }

  server = spawn(host, ['--st-fb', 'rest', workspace, '0'], { stdio: ['ignore', 'ignore', 'pipe'] });
  const port = await new Promise((resolvePort, reject) => {
    let messages = '';
    const deadline = setTimeout(() => reject(new Error(`REST startup: ${messages}`)), 15000);
    server.on('error', reject);
    server.on('exit', code => {
      clearTimeout(deadline);
      reject(new Error(`REST exited ${code}: ${messages}`));
    });
    server.stderr.on('data', chunk => {
      messages += chunk;
      const port = messages.match(/http:\/\/127\.0\.0\.1:(\d+)\//)?.[1];
      if (port) {
        clearTimeout(deadline);
        resolvePort(port);
      }
    });
  });
  const url = `http://127.0.0.1:${port}/api/v1/scada/validate-bindings`;
  const comparisons = [];
  async function request(standard, tagmap, multipart = false) {
    const options = { method: 'POST', signal: AbortSignal.timeout(60000) };
    if (multipart) {
      options.body = new FormData();
      for (const [key, file] of Object.entries({ standard, tagmap })) {
        options.body.append(key, new Blob([await readFile(join(inputs, file))]), file);
      }
    } else {
      options.headers = { 'Content-Type': 'application/json' };
      options.body = JSON.stringify({ standard, tagmap });
    }
    const response = await fetch(url, options);
    const result = await response.json();
    assert.equal(response.status, 200, JSON.stringify(result));
    assert.equal(response.headers.get('cache-control'), 'no-store');
    if (!comparisons.some(test => test.standard === standard && test.tagmap === tagmap)) {
      comparisons.push({ standard, tagmap, result });
    }
    return result;
  }

  const ready = await request('valid.gx3', 'valid.csv');
  assertReady(ready, 1, 0);
  assert.deepEqual(await request('valid.gx3', 'valid.csv', true), ready);
  if (process.platform === 'win32') {
    assert.deepEqual(await request('valid.gx3', 'valid.fadb'), ready);
    assert.deepEqual(await request('valid.gx3', 'valid.fadb', true), ready);
    const badCabinet = await fetch(url, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ standard: 'valid.gx3', tagmap: 'invalid.fadb' }),
      signal: AbortSignal.timeout(15000),
    });
    assert.equal(badCabinet.status, 422);
    assert.match((await badCabinet.json()).error, /MSCF/);
  }
  const inside = await request('inside.gx3', 'inside.csv');
  assertReady(inside, 1, 0);
  assert.deepEqual(inside.scada_read.file_register, {
    words: 32768, last_word: 32767, file_name: 'DEMO', source: 'CPU.PRM/0x3300',
  });
  assert.equal(inside.scada_read.instruments[0].signals.find(signal => signal.member === 'SV').hub.address,
    'ZR32766');
  const outside = await request('outside.gx3', 'outside.csv');
  assert.equal(outside.status, 'rejected');
  assert.equal(outside.compatible, true);
  assert.deepEqual(outside.scada_read.file_register, inside.scada_read.file_register);
  assert.deepEqual(outside.scada_read.invalid[0].issues, [
    { field: 'SV', code: 'file_register_out_of_range', word_range: [32767, 32768] },
  ]);
  assert.equal(outside.scada_read.instruments, null);
  const missing = await request('missing-capacity.gx3', 'valid.csv');
  assert.equal(missing.status, 'rejected');
  assert.equal(missing.compatible, true);
  assert.equal(missing.scada_read.file_register, null);
  assert.match(missing.scada_read.file_register_diagnostic, /CPU\.PRM/);
  assert.equal(missing.scada_read.instruments, null);
  const wrongTag = await request('valid.gx3', 'wrong-tag.csv');
  assert.equal(wrongTag.status, 'rejected');
  assert.equal(wrongTag.compatible, false);
  assert.deepEqual(wrongTag.differences[0].fields, ['tag_type']);
  assert.equal(wrongTag.scada_read, undefined);
  const oldAllocation = await request('valid.gx3', 'old-allocation.csv');
  assert.equal(oldAllocation.status, 'rejected');
  assert.equal(oldAllocation.compatible, false);
  assert.equal(oldAllocation.scada_read, undefined);
  for (const [gx3, csv, field, code] of [
    ['wrong-member.gx3', 'valid.csv', 'PV', 'type_mismatch'],
    ['range.gx3', 'range.csv', 'SV', 'out_of_range'],
  ]) {
    const result = await request(gx3, csv);
    assert.equal(result.status, 'rejected');
    assert.equal(result.compatible, true);
    assert.deepEqual(result.scada_read.invalid[0].issues, [{ field, code }]);
    assert.equal(result.scada_read.instruments, null);
  }
  console.log('REST synthetic: valid (JSON and multipart), wrong FADB type, wrong REAL type, out-of-range REAL');
  console.log('REST synthetic ZR capacity: ZR32766–ZR32767 accepted, ZR32767–ZR32768 rejected, missing CPU setting reported');


  const messages = [
    { id: 1, method: 'initialize', params: { protocolVersion: '2025-11-25' } },
    { method: 'notifications/initialized' },
    { id: 2, method: 'tools/list' },
    ...comparisons.map(({ standard, tagmap }, index) => ({
      id: index + 3,
      method: 'tools/call',
      params: { name: 'gx3_validate_scada_bindings', arguments: { standard, tagmap } },
    })),
  ];
  const lines = execFileSync(host, ['--st-fb', 'mcp', workspace], {
    input: messages.map(message => JSON.stringify({ jsonrpc: '2.0', ...message })).join('\n') + '\n',
    encoding: 'utf8',
    maxBuffer: 4 * 1024 * 1024,
    timeout: 60000,
  }).trim().split(/\r?\n/).map(line => JSON.parse(line));
  const responses = new Map(lines.map(reply => [reply.id, reply.result]));
  assert.equal(responses.get(1).protocolVersion, '2025-11-25');
  const tool = responses.get(2).tools.find(tool => tool.name === 'gx3_validate_scada_bindings');
  assert.deepEqual(tool.inputSchema.required, ['standard', 'tagmap']);
  for (const [index, { result }] of comparisons.entries()) {
    const reply = responses.get(index + 3);
    assert.equal(reply.isError, result.status === 'rejected');
    assert.deepEqual(reply.structuredContent, result);
  }
  console.log(`MCP: all ${comparisons.length} results match REST`);
} finally {
  if (server?.pid && server.exitCode === null && server.signalCode === null) {
    const exit = once(server, 'exit');
    server.kill();
    await exit;
  }
  await rm(workspace, { recursive: true });
}
