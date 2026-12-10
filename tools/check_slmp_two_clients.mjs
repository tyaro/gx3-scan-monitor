// Two SLMP clients on one simulated CPU, like two hubs on one PLC: each writes its own
// range, both read the same range, and writes that reach the same END keep their order.
// Usage: node tools/check_slmp_two_clients.mjs <gx3sim> [sample.gx3]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { connect } from 'node:net';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, sample = 'samples/contact-coil.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_slmp_two_clients.mjs <gx3sim> [sample.gx3]');
const runPath = '/api/v1/runs/1';

function timeout(message) {
  return delay(20_000, undefined, { ref: false }).then(() => {
    throw new Error(message);
  });
}

const u16 = (value) => {
  const buffer = Buffer.alloc(2);
  buffer.writeUInt16LE(value);
  return buffer;
};

// D<number>, `count` words.
const words = (number, count) => Buffer.concat([
  Buffer.from([number & 0xff, (number >> 8) & 0xff, number >> 16, 0xa8]), u16(count),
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

  close() {
    this.socket.end();
  }
}

const child = spawn(resolve(executable), [
  '--monitor', sample, '--watch', 'D300', '--scan-ms', '200',
  '--slmp', '0', '--slmp-write', 'D100:D', '--slmp-write', 'D200:D',
  '--slmp-write', 'D300',
], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
const exited = once(child, 'close');
const lines = createInterface({ input: child.stdout });
const clients = [];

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
      signal: AbortSignal.timeout(5_000),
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
  const [host, port] = [info.slmp_address.replace(/:\d+$/, ''), Number(info.slmp_address.split(':').at(-1))];
  const step = async () => {
    run = await request(`${runPath}/commands`, {
      generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action: 'step', inputs: [],
    });
    return run.frame;
  };
  const [hubA, hubB] = await Promise.all([Client.open(host, port), Client.open(host, port)]);
  clients.push(hubA, hubB);
  await step();

  // Each client writes its own range at the same time. Both see both writes at once,
  // and the next END applies them together.
  const before = run.frame.applied_through;
  assert.deepEqual(await Promise.all([hubA.write(100, [11, 12]), hubB.write(200, [21, 22])]), [0, 0]);
  const shared = async () => [...await hubA.read(100, 2), ...await hubA.read(200, 2)];
  assert.deepEqual(await shared(), [11, 12, 21, 22]);
  assert.deepEqual([...await hubB.read(100, 2), ...await hubB.read(200, 2)], [11, 12, 21, 22]);
  let frame = await step();
  assert.equal(frame.applied_through, before + 2, 'Both writes reached the same END');
  assert.deepEqual(await shared(), [11, 12, 21, 22]);

  // Two writes to one word before the same END: the one accepted later wins, in either order.
  for (const [first, second] of [[hubA, hubB], [hubB, hubA]]) {
    const value = first === hubA ? 300 : 400;
    assert.equal(await first.write(300, [value]), 0);
    assert.equal(await second.write(300, [value + 1]), 0);
    assert.deepEqual(await first.read(300, 1), [value + 1], 'Reads see the latest accepted write');
    frame = await step();
    assert.equal(frame.points[0].value, value + 1, 'The END keeps the later write');
    assert.deepEqual(await second.read(300, 1), [value + 1]);
  }

  // Many interleaved writes from both clients before one END: each range keeps its own
  // client's last value, and the run applies every accepted request.
  const start = run.frame.applied_through;
  const burst = (client, number, base) =>
    Promise.all(Array.from({ length: 50 }, (_, index) => client.write(number, [base + index, base + index + 1000])));
  const codes = await Promise.all([burst(hubA, 100, 1), burst(hubB, 200, 2)]);
  assert.ok(codes.flat().every((code) => code === 0));
  frame = await step();
  assert.equal(frame.applied_through, start + 100);
  assert.deepEqual(await hubA.read(100, 2), [50, 1050]);
  assert.deepEqual(await hubB.read(200, 2), [51, 1051]);
  assert.deepEqual(await hubB.read(100, 2), await hubA.read(100, 2), 'Both clients read the same END');

  // A write outside --slmp-write is refused for either client and changes nothing.
  assert.notEqual(await hubB.write(102, [9]), 0);
  assert.deepEqual(await hubA.read(102, 1), [0]);

  await request('/api/v1/shutdown', {});
  const [code, signal] = await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  assert.equal(code, 0, signal ?? 'gx3sim did not exit cleanly');
  console.log('Two SLMP clients passed: separate writes, shared reads, and write order within one END.');
} finally {
  clients.forEach((client) => client.close());
  lines.close();
  if (child.exitCode === null && child.signalCode === null) child.kill();
  await exited;
}
