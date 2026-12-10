// --slmp-reply-after-end: a write is answered after the END that applies it, as a CPU does.
// Paused, the reply waits for the next step; running, it arrives within about one scan, and a
// read right after the reply sees the applied value.
// Usage: node tools/check_slmp_reply_after_end.mjs <gx3sim> [sample.gx3]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { connect } from 'node:net';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, sample = 'samples/contact-coil.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_slmp_reply_after_end.mjs <gx3sim> [sample.gx3]');
const runPath = '/api/v1/runs/1';
const SCAN_MS = 200;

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
      const timer = setTimeout(() => this.fail(new Error('SLMP reply timed out')), 10_000);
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
  '--monitor', sample, '--watch', 'M1', '--scan-ms', String(SCAN_MS), '--slmp', '0', '--slmp-write', 'M0', '--slmp-reply-after-end',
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
  await command('step');

  // Paused: no END, so the reply waits until the next step applies the write.
  let replied = false;
  const write = client.writeBit(M, 0, true).then(() => { replied = true; });
  await delay(500);
  assert.equal(replied, false, 'A write is not answered before the END that applies it');
  const appliedBefore = run.frame.applied_through;
  await command('step');
  await Promise.race([write, timeout('The write was not answered after the step')]);
  assert.equal(run.frame.applied_through, appliedBefore + 1, 'The step applied the write');
  assert.equal(await client.readBit(M, 0), 1);
  await command('step');
  assert.equal(run.frame.points.find((point) => point.name === 'M1')?.value, true, 'The circuit read M0 in the scan after the END');

  // Running: each reply arrives within about one scan, never at once.
  await command('run');
  const latencies = [];
  for (let index = 0; index < 10; index++) {
    const started = performance.now();
    await client.writeBit(M, 0, index % 2 === 0);
    latencies.push(performance.now() - started);
    assert.equal(await client.readBit(M, 0), index % 2 === 0 ? 1 : 0, 'A read after the reply sees the applied value');
  }
  const mean = latencies.reduce((sum, value) => sum + value, 0) / latencies.length;
  console.log(`Write reply after END passed on ${process.platform}: mean ${mean.toFixed(1)} ms, max ${Math.max(...latencies).toFixed(1)} ms at ${SCAN_MS} ms scans.`);
  assert.ok(Math.max(...latencies) < SCAN_MS * 5, 'A running write is answered within a few scans');
  assert.ok(mean > SCAN_MS / 10, 'Running writes wait for an END instead of being answered at once');

  await request('/api/v1/shutdown', {});
  const [code, signal] = await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  assert.equal(code, 0, signal ?? 'gx3sim did not exit cleanly');
} finally {
  client?.close();
  lines.close();
  if (child.exitCode === null && child.signalCode === null) child.kill();
  await exited;
}
