// A large contiguous ZR range over SLMP, as a hub moves a production table: read and write
// it with requests of at most 960 words, check every word, and print how long it takes.
// Usage: node tools/check_slmp_zr_bulk.mjs <gx3sim> [sample.gx3] [words]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { connect } from 'node:net';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, sample = 'samples/contact-coil.gx3', size = '20000'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_slmp_zr_bulk.mjs <gx3sim> [sample.gx3] [words]');
const total = Number(size);
assert.ok(Number.isInteger(total) && total > 960 && total <= 1 << 20, 'words must be 961..1048576');
const runPath = '/api/v1/runs/1';
const CHUNK = 960;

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

// ZR<number>, `count` words.
const words = (number, count) => Buffer.concat([
  Buffer.from([number & 0xff, (number >> 8) & 0xff, number >> 16, 0xb0]), u16(count),
]);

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

  async write(number, values) {
    const data = Buffer.concat([words(number, values.length), ...values.map(u16)]);
    const [code] = await this.request(0x1401, 0x0000, data);
    return code;
  }

  async read(number, count) {
    const [code, data] = await this.request(0x0401, 0x0000, words(number, count));
    assert.equal(code, 0, `SLMP read end code 0x${code.toString(16)}`);
    return Array.from({ length: count }, (_, index) => data.readUInt16LE(index * 2));
  }

  async readCode(number, count) {
    return (await this.request(0x0401, 0x0000, words(number, count)))[0];
  }

  close() {
    this.socket.end();
  }
}

const child = spawn(resolve(executable), [
  '--monitor', sample, '--scan-ms', '200', '--slmp', '0', '--slmp-write', `ZR0-ZR${total - 1}`,
], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
const exited = once(child, 'close');
const lines = createInterface({ input: child.stdout });
let client;

const chunks = Array.from({ length: Math.ceil(total / CHUNK) }, (_, index) => [index * CHUNK, Math.min(CHUNK, total - index * CHUNK)]);
const pattern = (round, number) => (number * 7 + round * 13) & 0xffff;
const ms = (start) => performance.now() - start;
const median = (values) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];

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
  const step = async () => {
    const started = performance.now();
    run = await request(`${runPath}/commands`, {
      generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action: 'step', inputs: [],
    });
    return ms(started);
  };
  await step();

  // The request limits: 960 words read or write, and only inside --slmp-write.
  assert.notEqual(await client.readCode(0, CHUNK + 1), 0, 'A read of 961 words is refused');
  assert.notEqual(await client.write(total - CHUNK + 1, new Array(CHUNK).fill(1)), 0,
    'A write past the end of the permitted range is refused');

  const readAll = async () => {
    const values = [];
    for (const [number, count] of chunks) values.push(...await client.read(number, count));
    return values;
  };
  const writeAll = async (round) => {
    for (const [number, count] of chunks) {
      const code = await client.write(number, Array.from({ length: count }, (_, index) => pattern(round, number + index)));
      assert.equal(code, 0, `SLMP write ZR${number} end code 0x${code.toString(16)}`);
    }
  };
  const expected = (round) => Array.from({ length: total }, (_, number) => pattern(round, number));
  const timings = { write: [], read: [], step: [] };
  for (let round = 1; round <= 5; round++) {
    let started = performance.now();
    await writeAll(round);
    timings.write.push(ms(started));
    timings.step.push(await step());
    started = performance.now();
    const values = await readAll();
    timings.read.push(ms(started));
    assert.deepEqual(values, expected(round), `Round ${round}: every ZR word reads back after the END`);
  }

  const summary = Object.fromEntries(Object.entries(timings).map(([name, values]) => [name, median(values).toFixed(1)]));
  console.log(`ZR bulk passed on ${process.platform}: ${total} words in ${chunks.length} requests of up to ${CHUNK} words.`);
  console.log(`Median of 5 rounds (ms): write ${summary.write}, step with ${total} pending words ${summary.step}, read ${summary.read}`);
  // A generous bound that still catches a pathological slowdown on a CI runner.
  assert.ok(median(timings.read) < 5_000 && median(timings.write) < 5_000, 'Bulk ZR access is far too slow');

  await request('/api/v1/shutdown', {});
  const [code, signal] = await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  assert.equal(code, 0, signal ?? 'gx3sim did not exit cleanly');
} finally {
  client?.close();
  lines.close();
  if (child.exitCode === null && child.signalCode === null) child.kill();
  await exited;
}
