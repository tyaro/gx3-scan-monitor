// SLMP label access against the simulator, frame for frame as the hub sends it: 4E frames,
// array label read (041C) and array label write (141B), subcommand 0000, no abbreviations.
// The sample's circuit sets STORE[1].ID=123, STORE[2].ID=456 (through Z0), STORE[0].COUNT=70000,
// STORE[2].FLAG ON, WVAL=11, HIDDEN=22 (no external access) and RVAL=1.5 every scan.
// Nothing writes STORE[0].ID or STORE[1].COUNT. Writes are allowed under STORE[0] only.
// Then samples/label-device-alias.gx3: global labels assigned to devices, ALIASR (INT, D210)
// and ALIASW (INT, D200), both with external access. Its circuit runs MOV K33 D210,
// MOV D200 D201 and MOV ALIASW D202, so a label and its device must be one cell.
// Then samples/struct-member-arrays.gx3: the first sample plus CarrierData.ARR (INT, 0..3),
// written by MOV K41 STORE[1].ARR[2], MOV K42 STORE[Z0].ARR[1] (Z0=2), MOV K3 Z1,
// MOV K43 STORE[0].ARR[Z1] and read back by MOV STORE[1].ARR[2] D110.
// Each of the three also runs on samples/iec-slmp-labels, IEC XML with the same labels and values.
// Usage: node tools/check_slmp_labels.mjs <gx3sim> [sample.gx3]
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { connect } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const [, , executable, sample = 'samples/structure-array-members.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_slmp_labels.mjs <gx3sim> [sample.gx3]');
const runPath = '/api/v1/runs/1';
// End codes measured on an R08ENCPU for 041C and 141B.
// A missing label, or one without "Access from External Device".
const LABEL = 0x40c0;
// An index outside the array.
const LABEL_INDEX = 0x40c1;
// A whole structure or array instead of a leaf.
const LABEL_WHOLE = 0x40ce;
// Several names in one request, one of them missing: the whole request is refused.
// An out-of-range or whole name among several keeps its own code.
const LABEL_REQUEST = 0x4030;
// A 141B data length that does not match the label's type.
const LABEL_LENGTH = 0x40cb;

function timeout(message) {
  return delay(60_000, undefined, { ref: false }).then(() => {
    throw new Error(message);
  });
}

const u16 = (value) => {
  const buffer = Buffer.alloc(2);
  buffer.writeUInt16LE(value);
  return buffer;
};

// Label name: length in UTF-16 code units, then UTF-16LE.
const name = (text) => Buffer.concat([u16(text.length), Buffer.from(text, 'utf16le')]);
// Count, abbreviation count 0, then the labels (with data length and data for a write).
const readRequest = (names) => Buffer.concat([u16(names.length), u16(0), ...names.map(name)]);
const writeRequest = (items) => Buffer.concat([
  u16(items.length), u16(0), ...items.flatMap(([text, data]) => [name(text), u16(data.length), data]),
]);

// One persistent 4E binary connection; replies are matched by serial number.
class Client {
  constructor(socket) {
    this.socket = socket;
    this.buffer = Buffer.alloc(0);
    this.serial = 0;
    this.waiting = new Map();
    socket.on('data', (chunk) => {
      this.buffer = Buffer.concat([this.buffer, chunk]);
      while (this.buffer.length >= 13 && this.buffer.length >= 13 + this.buffer.readUInt16LE(11)) {
        const length = 13 + this.buffer.readUInt16LE(11);
        const reply = this.buffer.subarray(0, length);
        this.buffer = this.buffer.subarray(length);
        assert.equal(reply.readUInt16LE(0), 0x00d4, 'SLMP 4E response subheader');
        const entry = this.waiting.get(reply.readUInt16LE(2));
        if (entry) {
          this.waiting.delete(reply.readUInt16LE(2));
          clearTimeout(entry.timer);
          entry.resolve([reply.readUInt16LE(13), reply.subarray(15)]);
        }
      }
    });
    socket.on('error', (error) => this.fail(error));
    socket.on('close', () => this.fail(new Error('SLMP connection closed before the reply')));
  }

  fail(error) {
    for (const entry of this.waiting.values()) {
      clearTimeout(entry.timer);
      entry.reject(error);
    }
    this.waiting.clear();
  }

  static open(host, port) {
    return new Promise((done, fail) => {
      const socket = connect({ host, port }, () => done(new Client(socket)));
      socket.once('error', fail);
    });
  }

  request(command, sub, data) {
    const serial = this.serial = (this.serial + 1) & 0xffff;
    const body = Buffer.concat([u16(0x10), u16(command), u16(sub), data]);
    const frame = Buffer.concat([
      Buffer.from([0x54, 0x00]), u16(serial), Buffer.from([0, 0, 0x00, 0xff, 0xff, 0x03, 0x00]), u16(body.length), body,
    ]);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.fail(new Error('SLMP reply timed out')), 10_000);
      this.waiting.set(serial, { resolve, reject, timer });
      this.socket.write(frame);
    });
  }

  readLabels(names) {
    return this.request(0x041c, 0x0000, readRequest(names));
  }

  // Batch read (0401) of words from D.
  async readD(start, points) {
    const address = Buffer.alloc(4);
    address.writeUIntLE(start, 0, 3);
    address[3] = 0xa8;
    const [code, data] = await this.request(0x0401, 0x0000, Buffer.concat([address, u16(points)]));
    assert.equal(code, 0, `D${start} read end code 0x${code.toString(16)}`);
    return Array.from({ length: points }, (_, index) => data.readInt16LE(index * 2));
  }

  writeLabels(items) {
    return this.request(0x141b, 0x0000, writeRequest(items));
  }

  close() {
    this.socket.end();
  }
}

// Reply item: data type ID, 0, data length, data.
const item = (type, data) => Buffer.concat([Buffer.from([type, 0]), u16(data.length), data]);
const int16 = (value) => {
  const buffer = Buffer.alloc(2);
  buffer.writeInt16LE(value);
  return buffer;
};
const int32 = (value) => {
  const buffer = Buffer.alloc(4);
  buffer.writeInt32LE(value);
  return buffer;
};
const real = (value) => {
  const buffer = Buffer.alloc(4);
  buffer.writeFloatLE(value);
  return buffer;
};
const hex = (buffer) => buffer.toString('hex');

// Start the monitor paused on a sample, step two scans and hand the SLMP client to `test`.
async function withMonitor(project, labelWrites, test) {
  const child = spawn(resolve(executable), [
    '--monitor', project, '--scan-ms', '200', '--slmp', '0', '--slmp-label-write', labelWrites,
  ], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
  const exited = once(child, 'close');
  const lines = createInterface({ input: child.stdout });
  let client;

  try {
    const origin = await Promise.race([(async () => {
      for await (const line of lines) {
        const match = /^SCAN-monitor (http:\/\/127\.0\.0\.1:\d+)$/.exec(line);
        if (match) return match[1];
      }
      throw new Error('gx3sim exited before startup');
    })(), timeout('gx3sim startup timed out')]);
    const request = async (path, data) => {
      const response = await fetch(new URL(path, origin), {
        signal: AbortSignal.timeout(10_000),
        ...(data && {
          method: 'POST',
          headers: { Origin: origin, 'Content-Type': 'application/json' },
          body: JSON.stringify(data),
        }),
      });
      if (!response.ok) throw new Error(`${path}: HTTP ${response.status} ${await response.text()}`);
      return response.status === 204 ? null : response.json();
    };
    let run;
    for (let attempt = 0; attempt < 100; attempt++) {
      run = await request(runPath);
      if (run.state === 'paused' || run.diagnostic) break;
      await delay(100);
    }
    assert.equal(run.state, 'paused', run.diagnostic ?? 'GX3 did not load');
    const info = await request(`/api/v1/projects/${run.project_id}`);
    client = await Client.open('127.0.0.1', Number(info.slmp_address.split(':').at(-1)));
    const step = async (count = 1) => {
      for (let index = 0; index < count; index++) {
        run = await request(`${runPath}/commands`, {
          generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action: 'step', inputs: [],
        });
      }
    };
    await step(2);
    const readOne = async (label) => {
      const [code, reply] = await client.readLabels([label]);
      assert.equal(code, 0, `${label}: end code 0x${code.toString(16)}`);
      return hex(reply);
    };
    await test({ client, step, readOne });

    await request('/api/v1/shutdown', {});
    const [code, signal] = await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
    assert.equal(code, 0, signal ?? 'gx3sim did not exit cleanly');
  } finally {
    client?.close();
    lines.close();
    if (child.exitCode === null && child.signalCode === null) child.kill();
    await exited;
  }
}

const directory = mkdtempSync(join(tmpdir(), 'gx3-slmp-labels-'));
process.once('exit', () => rmSync(directory, { recursive: true, force: true }));
const xml = join(directory, 'labels.xml');
execFileSync(process.execPath, [fileURLToPath(new URL('../samples/iec-slmp-labels/build.mjs', import.meta.url)), xml]);
async function onBoth(project, labelWrites, test) {
  for (const own of [project, xml]) await withMonitor(own, labelWrites, test);
}

await onBoth(sample, 'STORE[0]', async ({ client, step, readOne }) => {
  // One read of six labels: names are matched without regard to case.
  const [end, data] = await client.readLabels(['STORE[1].ID', 'STORE[2].ID', 'store[0].count', 'STORE[2].FLAG', 'RVAL', 'WVAL']);
  assert.equal(end, 0, `Label read end code 0x${end.toString(16)}`);
  assert.equal(hex(data), hex(Buffer.concat([
    u16(6),
    item(4, int16(123)),
    item(4, int16(456)),
    item(5, int32(70000)),
    item(1, Buffer.from([1, 0])),
    item(6, real(1.5)),
    item(4, int16(11)),
  ])), 'Label read reply');

  // A label without external access and a missing label; an index out of range; a whole.
  for (const [name, expected] of [['HIDDEN', LABEL], ['NOPE', LABEL], ['STORE[3].ID', LABEL_INDEX], ['STORE', LABEL_WHOLE], ['STORE[0]', LABEL_WHOLE]]) {
    const [code] = await client.readLabels([name]);
    assert.equal(code, expected, `${name}: end code 0x${code.toString(16)}`);
  }
  // A failing name takes the whole request down with it.
  const [mixed] = await client.readLabels(['STORE[1].ID', 'NOPE']);
  assert.equal(mixed, LABEL_REQUEST, `mixed request: end code 0x${mixed.toString(16)}`);
  const [mixedIndex] = await client.readLabels(['STORE[1].ID', 'STORE[3].ID']);
  assert.equal(mixedIndex, LABEL_INDEX, `mixed out of range: end code 0x${mixedIndex.toString(16)}`);
  // Index spelling is lenient: spaces and leading zeros read the same element.
  const id123 = await readOne('STORE[1].ID');
  assert.equal(await readOne('STORE[ 1 ].ID'), id123, 'STORE[ 1 ].ID reads STORE[1].ID');
  assert.equal(await readOne('STORE[01].ID'), id123, 'STORE[01].ID reads STORE[1].ID');

  const [written] = await client.writeLabels([['STORE[0].ID', int16(777)]]);
  assert.equal(written, 0, `Label write end code 0x${written.toString(16)}`);
  const id777 = hex(Buffer.concat([u16(1), item(4, int16(777))]));
  assert.equal(await readOne('STORE[0].ID'), id777, 'A waiting write is visible at once');
  await step();
  assert.equal(await readOne('STORE[0].ID'), id777, 'The END applied the write and the circuit keeps it');

  // Outside --slmp-label-write: refused, and nothing is written.
  const [outside] = await client.writeLabels([['STORE[0].ID', int16(1)], ['STORE[1].COUNT', int32(5)]]);
  assert.notEqual(outside, 0, 'A write outside the allowlist is refused');
  // Wrong data length for an INT.
  const [length] = await client.writeLabels([['STORE[0].ID', int32(1)]]);
  assert.equal(length, LABEL_LENGTH, `A write with the wrong data length: end code 0x${length.toString(16)}`);
  await step();
  assert.equal(await readOne('STORE[1].COUNT'), hex(Buffer.concat([u16(1), item(5, int32(0))])));
  assert.equal(await readOne('STORE[0].ID'), id777, 'Refused requests write nothing');
  console.log(`SLMP label read/write passed on ${process.platform}: end codes outside the allowlist 0x${outside.toString(16)}, wrong length 0x${length.toString(16)}.`);
});

await onBoth('samples/label-device-alias.gx3', 'ALIASW', async ({ client, step, readOne }) => {
  // The circuit writes D210; the label assigned to it reads the same value.
  assert.equal(await readOne('ALIASR'), hex(Buffer.concat([u16(1), item(4, int16(33))])), 'ALIASR reads D210');
  // A label write lands in D200, which the circuit reads both by device and by label.
  const [written] = await client.writeLabels([['ALIASW', int16(99)]]);
  assert.equal(written, 0, `ALIASW write end code 0x${written.toString(16)}`);
  // The first END applies the write after that scan's circuit; the next scan's circuit uses it.
  await step(2);
  assert.deepEqual(await client.readD(200, 3), [99, 99, 99], 'D200 (ALIASW), D201 = D200, D202 = ALIASW');
  assert.equal(await readOne('ALIASW'), hex(Buffer.concat([u16(1), item(4, int16(99))])));
  console.log(`SLMP labels assigned to devices passed on ${process.platform}: ALIASR = D210 = 33, ALIASW = 99 reached D200 through D202.`);
});

await onBoth('samples/struct-member-arrays.gx3', 'STORE[0]', async ({ client, step, readOne }) => {
  // Elements of an array member, written with constant and Z indexes on either level.
  const [end, data] = await client.readLabels(['STORE[1].ARR[2]', 'store[2].arr[1]', 'STORE[0].ARR[3]', 'STORE[0].ARR[0]']);
  assert.equal(end, 0, `Member array read end code 0x${end.toString(16)}`);
  assert.equal(hex(data), hex(Buffer.concat([
    u16(4), item(4, int16(41)), item(4, int16(42)), item(4, int16(43)), item(4, int16(0)),
  ])), 'Member array read reply');
  assert.deepEqual(await client.readD(110, 1), [41], 'D110 = STORE[1].ARR[2]');

  // Indexes out of either declared range, a non-index, and the array as a whole.
  for (const [name, expected] of [['STORE[0].ARR[4]', LABEL_INDEX], ['STORE[0].ARR[-1]', LABEL], ['STORE[3].ARR[0]', LABEL_INDEX], ['STORE[0].ARR', LABEL_WHOLE]]) {
    const [code] = await client.readLabels([name]);
    assert.equal(code, expected, `${name}: end code 0x${code.toString(16)}`);
  }

  // --slmp-label-write STORE[0] covers its member array elements, and only those.
  const [written] = await client.writeLabels([['STORE[0].ARR[0]', int16(555)]]);
  assert.equal(written, 0, `STORE[0].ARR[0] write end code 0x${written.toString(16)}`);
  const [outside] = await client.writeLabels([['STORE[1].ARR[0]', int16(1)]]);
  assert.notEqual(outside, 0, 'A write outside the allowlist is refused');
  // The first END applies the write after that scan's circuit; the next scan keeps it.
  await step(2);
  assert.equal(await readOne('STORE[0].ARR[0]'), hex(Buffer.concat([u16(1), item(4, int16(555))])));
  assert.equal(await readOne('STORE[1].ARR[0]'), hex(Buffer.concat([u16(1), item(4, int16(0))])));
  assert.equal(await readOne('STORE[1].ARR[2]'), hex(Buffer.concat([u16(1), item(4, int16(41))])));
  console.log(`SLMP structure member arrays passed on ${process.platform}: STORE[1].ARR[2] = 41, STORE[2].ARR[1] = 42, STORE[0].ARR[3] = 43, D110 = 41, STORE[0].ARR[0] written.`);
});

// Without --monitor, every label with external access is open, by its name as declared.
for (const project of [sample, xml]) {
  const child = spawn(resolve(executable), [project, '--slmp', '127.0.0.1:0'], { stdio: ['ignore', 'ignore', 'pipe'], windowsHide: true });
  const exited = once(child, 'close');
  let client;
  try {
    const port = await Promise.race([(async () => {
      for await (const line of createInterface({ input: child.stderr })) {
        const match = /^SLMP TCP 127\.0\.0\.1:(\d+) /.exec(line);
        if (match) return Number(match[1]);
      }
      throw new Error('gx3sim exited before startup');
    })(), timeout('gx3sim startup timed out')]);
    client = await Client.open('127.0.0.1', port);
    const names = project === xml ? ['STORE[1].ID', '番号ａ'] : ['STORE[1].ID'];
    const expected = hex(Buffer.concat([u16(names.length), item(4, int16(123)), ...(project === xml ? [item(4, int16(5))] : [])]));
    let reply;
    for (let attempt = 0; attempt < 50 && reply !== expected; attempt++) {
      const [code, data] = await client.readLabels(names);
      assert.equal(code, 0, `${names}: end code 0x${code.toString(16)}`);
      reply = hex(data);
      if (reply !== expected) await delay(100);
    }
    assert.equal(reply, expected, 'Labels without --monitor');
    const [hidden] = await client.readLabels(['HIDDEN']);
    assert.equal(hidden, LABEL, `HIDDEN: end code 0x${hidden.toString(16)}`);
  } finally {
    client?.close();
    child.kill();
    await exited;
  }
}
await withMonitor(xml, '番号ａ', async ({ client, readOne }) => {
  assert.equal(await readOne('番号ａ'), hex(Buffer.concat([u16(1), item(4, int16(5))])));
  const [written] = await client.writeLabels([['番号ａ', int16(6)]]);
  assert.equal(written, 0, `番号ａ write end code 0x${written.toString(16)}`);
});
// A label on bit 3 of D40, which nothing in the circuit writes.
await withMonitor(xml, 'MARK', async ({ client, step, readOne }) => {
  assert.equal(await readOne('MARK'), hex(Buffer.concat([u16(1), item(1, u16(0))])));
  const [written] = await client.writeLabels([['MARK', u16(1)]]);
  assert.equal(written, 0, `MARK write end code 0x${written.toString(16)}`);
  await step(2);
  assert.equal(await readOne('MARK'), hex(Buffer.concat([u16(1), item(1, u16(1))])));
  assert.deepEqual(await client.readD(40, 1), [8], 'D40 (MARK is its bit 3)');
});
console.log(`SLMP labels passed without --monitor and with a Japanese name on ${process.platform}.`);
