// The clock set of banto-hub's WASM driver (guest clock-v1) against the simulator, frame for frame: 4E frames,
// iQ-R device specification (subcommands 0002/0003), one connection, running, with
// --slmp-reply-after-end so each write is answered after the END that applies it, as a CPU does.
// The hub reads SM210-SM211, writes SD210-SD216, turns SM210 ON, then reads SM210-SM211 up to
// three times without waiting. This checks two cases:
// - SM213 OFF: the first read after SM210 already shows the result, and the clock is set.
// - SM213 ON (kept ON for the hub's clock read): the SD write and SM210 land in different ENDs,
//   SM213 copies the clock over SD210-SD216 in between (H-5), and the hub sees "success" while
//   the clock is unchanged. H-5 was seen on an R08ENCPU too (2026-12-17), with the
//   hub's native driver, which waits 100 ms before each read after SM210.
// Usage: node tools/check_slmp_plc_clock_hub.mjs <gx3sim> [sample.gx3]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { connect } from 'node:net';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, sample = 'samples/contact-coil.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_slmp_plc_clock_hub.mjs <gx3sim> [sample.gx3]');
const runPath = '/api/v1/runs/1';
const SD = 0xa9;
const SM = 0x91;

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

// iQ-R device specification: 4-byte device number, 2-byte device code, points.
const device = (code, number, count) => Buffer.concat([
  Buffer.from([number & 0xff, (number >> 8) & 0xff, (number >> 16) & 0xff, number >>> 24, code, 0]), u16(count),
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

  async readBits(number, count) {
    const [end, data] = await this.request(0x0401, 0x0003, device(SM, number, count));
    assert.equal(end, 0, `SLMP bit read end code 0x${end.toString(16)}`);
    return Array.from({ length: count }, (_, index) => (data[index >> 1] >> (index & 1 ? 0 : 4)) & 1);
  }

  async writeBit(number, on) {
    const [end] = await this.request(0x1401, 0x0003, Buffer.concat([device(SM, number, 1), Buffer.from([on ? 0x10 : 0x00])]));
    assert.equal(end, 0, `SLMP bit write end code 0x${end.toString(16)}`);
  }

  async readClock() {
    const [end, data] = await this.request(0x0401, 0x0002, device(SD, 210, 7));
    assert.equal(end, 0, `SLMP word read end code 0x${end.toString(16)}`);
    return Array.from({ length: 7 }, (_, index) => data.readUInt16LE(index * 2));
  }

  async writeClock(words) {
    const [end] = await this.request(0x1401, 0x0002, Buffer.concat([device(SD, 210, 7), ...words.map(u16)]));
    assert.equal(end, 0, `SLMP word write end code 0x${end.toString(16)}`);
  }

  close() {
    this.socket.end();
  }
}

const weekday = (year, month, day) => new Date(Date.UTC(year, month - 1, day)).getUTCDay();
const clockWords = (year, month, day, hour, minute, second) =>
  [year, month, day, hour, minute, second, weekday(year, month, day)];

// The guest's clock set: returns 'ok', 'device' (SM211), 'verificationFailed' or 'rejected'.
async function hubClockSet(client, words) {
  const [pending] = await client.readBits(210, 2);
  if (pending) return 'rejected';
  await client.writeClock(words);
  await client.writeBit(210, true);
  for (let attempt = 0; attempt < 3; attempt++) {
    const [busy, error] = await client.readBits(210, 2);
    if (error) return 'device';
    if (!busy) return 'ok';
  }
  return 'verificationFailed';
}

const child = spawn(resolve(executable), [
  '--monitor', sample, '--scan-ms', '20', '--slmp', '0', '--slmp-reply-after-end',
  '--slmp-write', 'SD210-SD216', '--slmp-write', 'SM210', '--slmp-write', 'SM213',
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
  run = await request(`${runPath}/commands`, {
    generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action: 'run', inputs: [],
  });
  assert.equal(run.state, 'running');

  // SM213 OFF: the hub sees the result on its first read and the clock is set.
  const target = clockWords(2030, 1, 2, 3, 4, 5);
  assert.equal(await hubClockSet(client, target), 'ok', 'The hub clock set succeeds with SM213 OFF');
  await client.writeBit(213, true);
  const set = await client.readClock();
  assert.deepEqual(set.slice(0, 5).concat(set[6]), target.slice(0, 5).concat(target[6]), `Clock after the set: ${set}`);
  assert.ok(set[5] >= 5 && set[5] <= 15, `The clock runs on from the set second: ${set}`);

  // SM213 ON: the hub reports success but the clock is unchanged (H-5 on a CPU that serves
  // each write at its own END).
  const other = clockWords(2040, 5, 6, 7, 8, 9);
  assert.equal(await hubClockSet(client, other), 'ok', 'The hub sees no error with SM213 ON');
  const after = await client.readClock();
  assert.deepEqual(after.slice(0, 4), set.slice(0, 4), `With SM213 ON the clock keeps running from the old value: ${after}`);
  console.log(`Hub clock sequence passed on ${process.platform}: set with SM213 OFF; with SM213 ON the hub saw "ok" and the clock stayed ${after.join(',')} (H-5).`);

  await request('/api/v1/shutdown', {});
  const [code, signal] = await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  assert.equal(code, 0, signal ?? 'gx3sim did not exit cleanly');
} finally {
  client?.close();
  lines.close();
  if (child.exitCode === null && child.signalCode === null) child.kill();
  await exited;
}
