// Start the simulator without the browser UI, then drive it over REST and SLMP.
// Usage: node tools/check_headless_slmp.mjs <gx3sim> [sample.gx3]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { connect } from 'node:net';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, sample = 'samples/contact-coil.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_headless_slmp.mjs <gx3sim> [sample.gx3]');
const runPath = '/api/v1/runs/1';

function timeout(message) {
  return delay(20_000, undefined, { ref: false }).then(() => {
    throw new Error(message);
  });
}

// One SLMP 3E binary request to the own station; resolves with [end code, data].
function slmp(address, command, sub, data) {
  const [host, port] = [address.slice(0, address.lastIndexOf(':')), Number(address.slice(address.lastIndexOf(':') + 1))];
  const body = Buffer.concat([Buffer.from([0x10, 0x00]), u16(command), u16(sub), data]);
  const frame = Buffer.concat([Buffer.from([0x50, 0x00, 0x00, 0xff, 0xff, 0x03, 0x00]), u16(body.length), body]);
  return new Promise((done, fail) => {
    const socket = connect({ host, port }, () => socket.write(frame));
    let reply = Buffer.alloc(0);
    socket.setTimeout(5_000, () => socket.destroy(new Error('SLMP reply timed out')));
    socket.on('error', fail);
    socket.on('data', (chunk) => {
      reply = Buffer.concat([reply, chunk]);
      if (reply.length >= 9 && reply.length >= 9 + reply.readUInt16LE(7)) {
        socket.end();
        assert.equal(reply.readUInt16LE(0), 0x00d0, 'SLMP 3E response subheader');
        done([reply.readUInt16LE(9), reply.subarray(11, 9 + reply.readUInt16LE(7))]);
      }
    });
  });
}

function u16(value) {
  const buffer = Buffer.alloc(2);
  buffer.writeUInt16LE(value);
  return buffer;
}

// Device M<number>, one point, in bit units.
const bitDevice = (number) => Buffer.from([number & 0xff, (number >> 8) & 0xff, number >> 16, 0x90, 0x01, 0x00]);

const child = spawn(resolve(executable), [
  '--monitor', sample,
  '--watch', 'M0', '--watch', 'M1', '--scan-ms', '200',
  '--slmp', '0', '--slmp-write', 'M0',
], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
const exited = once(child, 'close');
const lines = createInterface({ input: child.stdout });
const startup = (async () => {
  for await (const line of lines) {
    const match = /^SCAN-monitor (http:\/\/127\.0\.0\.1:\d+)$/.exec(line);
    if (match) return match[1];
  }
  const [code, signal] = await exited;
  throw new Error(`gx3sim exited before startup (${code ?? signal})`);
})();

try {
  const origin = await Promise.race([startup, timeout('gx3sim startup timed out')]);
  const request = async (path, options) => {
    const response = await fetch(new URL(path, origin), { signal: AbortSignal.timeout(5_000), ...options });
    if (!response.ok) throw new Error(`${path}: HTTP ${response.status} ${await response.text()}`);
    return response;
  };
  const post = (path, data) => request(path, {
    method: 'POST',
    headers: { Origin: origin, 'Content-Type': 'application/json' },
    body: JSON.stringify(data),
  });

  // Without --assets the host serves only the API.
  const page = await fetch(new URL('/', origin), { signal: AbortSignal.timeout(5_000) });
  assert.ok(!page.ok, 'The headless host must not serve a UI page');

  let run;
  for (let attempt = 0; attempt < 100; attempt++) {
    run = await (await request(runPath)).json();
    if (run.state === 'paused' || run.diagnostic) break;
    await delay(100);
  }
  assert.equal(run.state, 'paused', run.diagnostic ?? 'GX3 did not load');
  const info = await (await request(`/api/v1/projects/${run.project_id}`)).json();
  assert.match(info.slmp_address ?? '', /^127\.0\.0\.1:\d+$/, 'The project reports its SLMP address');

  const step = async () => {
    run = await (await post(`${runPath}/commands`, {
      generation: run.generation,
      expected_cursor: run.cursor,
      op_id: randomUUID(),
      action: 'step',
      inputs: [],
    })).json();
    return run;
  };
  const readM1 = async () => {
    const [code, data] = await slmp(info.slmp_address, 0x0401, 0x0001, bitDevice(1));
    assert.equal(code, 0, `SLMP read end code 0x${code.toString(16)}`);
    return data[0] >> 4;
  };

  await step();
  assert.equal(await readM1(), 0);

  // M0 is the contact for M1. Like a CPU, the SLMP write lands in the END processing
  // of the next step, so M1 turns on in the step after that.
  const [writeCode] = await slmp(info.slmp_address, 0x1401, 0x0001, Buffer.concat([bitDevice(0), Buffer.from([0x10])]));
  assert.equal(writeCode, 0, `SLMP write end code 0x${writeCode.toString(16)}`);
  const ends = [];
  for (let i = 0; i < 2; i++) {
    await step();
    ends.push(await readM1());
  }
  assert.deepEqual(ends, [0, 1]);

  // Writes outside --slmp-write are refused.
  const [refused] = await slmp(info.slmp_address, 0x1401, 0x0001, Buffer.concat([bitDevice(1), Buffer.from([0x00])]));
  assert.notEqual(refused, 0, 'A write outside --slmp-write must be refused');

  assert.equal((await post('/api/v1/shutdown', {})).status, 204);
  const [code, signal] = await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  assert.equal(code, 0, signal ?? 'gx3sim did not exit cleanly');
  console.log(`Headless host passed on ${process.platform}: REST stepped the scan and SLMP wrote M0 and read M1.`);
} finally {
  lines.close();
  if (child.exitCode === null && child.signalCode === null) child.kill();
  await exited;
}
