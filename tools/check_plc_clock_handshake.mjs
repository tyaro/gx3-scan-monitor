// The PLC clock with the PLC owning it: the sample circuit copies the clock into D3010-D3016
// every scan (DATERD) and sets it from D3000-D3006 when M1000 rises (DATEWRP), with M1001 as
// the done flag while M1000 stays ON. A client writes the time and M1000, waits for M1001,
// then turns M1000 OFF. This is the handshake a hub uses to set the PLC clock.
// Usage: node tools/check_plc_clock_handshake.mjs <gx3sim> [samples/plc-clock-handshake.gx3]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { connect } from 'node:net';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, sample = 'samples/plc-clock-handshake.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_plc_clock_handshake.mjs <gx3sim> [sample.gx3]');
const runPath = '/api/v1/runs/1';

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

// <code><number>, `count` points (D is 0xa8, M is 0x90).
const device = (code, number, count) => Buffer.concat([
  Buffer.from([number & 0xff, (number >> 8) & 0xff, number >> 16, code]), u16(count),
]);
const D = 0xa8;
const M = 0x90;

// One persistent 3E binary connection. The server answers each request in order.
class Client {
  constructor(socket) {
    this.socket = socket;
    this.buffer = Buffer.alloc(0);
    this.waiting = [];
    socket.on('data', (chunk) => {
      this.buffer = Buffer.concat([this.buffer, chunk]);
      while (this.buffer.length >= 9 && this.buffer.length >= 9 + this.buffer.readUInt16LE(7)) {
        const length = 9 + this.buffer.readUInt16LE(7);
        const reply = this.buffer.subarray(0, length);
        this.buffer = this.buffer.subarray(length);
        assert.equal(reply.readUInt16LE(0), 0x00d0, 'SLMP 3E response subheader');
        const entry = this.waiting.shift();
        if (entry) {
          clearTimeout(entry.timer);
          entry.resolve([reply.readUInt16LE(9), reply.subarray(11)]);
        }
      }
    });
    socket.on('error', (error) => this.fail(error));
    socket.on('close', () => this.fail(new Error('SLMP connection closed before the reply')));
  }

  // Settle every waiting request so a silent or closed server fails the check promptly.
  fail(error) {
    for (const entry of this.waiting.splice(0)) {
      clearTimeout(entry.timer);
      entry.reject(error);
    }
  }

  static open(host, port) {
    return new Promise((done, fail) => {
      const socket = connect({ host, port }, () => done(new Client(socket)));
      socket.once('error', fail);
    });
  }

  request(command, sub, data) {
    const body = Buffer.concat([u16(0x10), u16(command), u16(sub), data]);
    const frame = Buffer.concat([Buffer.from([0x50, 0x00, 0x00, 0xff, 0xff, 0x03, 0x00]), u16(body.length), body]);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.fail(new Error('SLMP reply timed out')), 5_000);
      this.waiting.push({ resolve, reject, timer });
      this.socket.write(frame);
    });
  }

  async writeWords(code, number, values) {
    const [end] = await this.request(0x1401, 0x0000, Buffer.concat([device(code, number, values.length), ...values.map(u16)]));
    assert.equal(end, 0, `SLMP word write end code 0x${end.toString(16)}`);
  }

  async readWords(code, number, count) {
    const [end, data] = await this.request(0x0401, 0x0000, device(code, number, count));
    assert.equal(end, 0, `SLMP word read end code 0x${end.toString(16)}`);
    return Array.from({ length: count }, (_, index) => data.readUInt16LE(index * 2));
  }

  // Bit units pack two points per byte, the first in the high nibble.
  async writeBit(code, number, on) {
    const [end] = await this.request(0x1401, 0x0001, Buffer.concat([device(code, number, 1), Buffer.from([on ? 0x10 : 0x00])]));
    assert.equal(end, 0, `SLMP bit write end code 0x${end.toString(16)}`);
  }

  async readBit(code, number) {
    const [end, data] = await this.request(0x0401, 0x0001, device(code, number, 1));
    assert.equal(end, 0, `SLMP bit read end code 0x${end.toString(16)}`);
    return data[0] >> 4;
  }

  close() {
    this.socket.end();
  }
}

const child = spawn(resolve(executable), [
  '--monitor', sample, '--scan-ms', '1000', '--slmp', '0',
  '--slmp-write', 'D3000-D3006', '--slmp-write', 'M1000',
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
  const command = async (action) => {
    run = await request(`${runPath}/commands`, {
      generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action, inputs: [],
    });
  };
  const step = async (count = 1) => {
    for (let index = 0; index < count; index++) await command('step');
  };
  const clock = () => client.readWords(D, 3010, 7);
  const done = () => client.readBit(M, 1001);

  // The circuit reads the clock every scan: power-on 2026-11-26 12:00:00 Thursday,
  // one second per 1000 ms scan.
  await step();
  assert.deepEqual(await clock(), [2026, 11, 26, 12, 0, 0, 4], 'DATERD copies the clock at power-on');
  await step(3);
  assert.deepEqual(await clock(), [2026, 11, 26, 12, 0, 3, 4], 'The clock advances with the virtual time');

  // Paused, one scan at a time: the write lands at the next END, the circuit sees M1000 in the
  // scan after it, sets the clock and turns M1001 ON; DATERD (the first rung) shows it a scan later.
  await client.writeWords(D, 3000, [2030, 1, 2, 3, 4, 5, 3]);
  await client.writeBit(M, 1000, true);
  await step();
  assert.equal(await done(), 0, 'M1001 stays OFF until the circuit has seen M1000');
  await step();
  assert.equal(await done(), 1, 'M1001 turns ON in the scan that set the clock');
  await step();
  assert.deepEqual(await clock(), [2030, 1, 2, 3, 4, 6, 3], 'The set clock advances from the written time');
  // DATEWRP sets the clock only when M1000 rises, so holding M1000 does not hold the clock.
  await step(2);
  assert.deepEqual(await clock(), [2030, 1, 2, 3, 4, 8, 3], 'Holding M1000 ON does not set the clock again');
  await client.writeBit(M, 1000, false);
  await step(2);
  assert.equal(await done(), 0, 'M1001 turns OFF after the client turns M1000 OFF');

  // Running, the way a hub does it: write, request, wait for done, release.
  await command('run');
  assert.equal(run.state, 'running');
  await client.writeWords(D, 3000, [2031, 6, 7, 8, 9, 10, 6]);
  await client.writeBit(M, 1000, true);
  const started = performance.now();
  while (!await done()) {
    assert.ok(performance.now() - started < 10_000, 'M1001 did not turn ON while running');
    await delay(50);
  }
  await client.writeBit(M, 1000, false);
  while (await done()) {
    assert.ok(performance.now() - started < 20_000, 'M1001 did not turn OFF while running');
    await delay(50);
  }
  const now = await clock();
  assert.deepEqual(now.slice(0, 5).concat(now[6]), [2031, 6, 7, 8, 9, 6], `Clock after the running handshake: ${now}`);
  assert.ok(now[5] >= 10 && now[5] <= 20, `The clock runs on from the set second: ${now}`);
  console.log(`PLC clock handshake passed on ${process.platform}: set by DATEWRP, read by DATERD, done on M1001.`);

  await request('/api/v1/shutdown', {});
  const [code, signal] = await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  assert.equal(code, 0, signal ?? 'gx3sim did not exit cleanly');
} finally {
  client?.close();
  lines.close();
  if (child.exitCode === null && child.signalCode === null) child.kill();
  await exited;
}
