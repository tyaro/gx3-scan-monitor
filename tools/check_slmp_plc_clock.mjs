// The iQ-R clock relays over SLMP, the way banto-hub sets and reads the PLC clock:
// SD210-SD216 hold the clock only while SM213 is ON (copied at every END), and SM210 ON
// sets the clock from SD210-SD216 at the END that applies it, with SM211 for a refused value.
// A CPU restart, a remote RESET and a remote RUN with clear keep the clock; a reset of the trial does not.
// Usage: node tools/check_slmp_plc_clock.mjs <gx3sim> [sample.gx3]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { connect } from 'node:net';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, only] = process.argv;
assert.ok(executable, 'Usage: node tools/check_slmp_plc_clock.mjs <gx3sim> [sample.gx3]');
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

// <code><number>, `count` points (SD is 0xa9, SM is 0x91).
const device = (code, number, count) => Buffer.concat([
  Buffer.from([number & 0xff, (number >> 8) & 0xff, number >> 16, code]), u16(count),
]);
const SD = 0xa9;
const SM = 0x91;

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

  async readBits(code, number, count) {
    const [end, data] = await this.request(0x0401, 0x0001, device(code, number, count));
    assert.equal(end, 0, `SLMP bit read end code 0x${end.toString(16)}`);
    return Array.from({ length: count }, (_, index) => (data[index >> 1] >> (index & 1 ? 0 : 4)) & 1);
  }

  close() {
    this.socket.end();
  }
}

async function check(sample, latch) {
  const child = spawn(resolve(executable), [
    '--monitor', sample, ...(latch ? ['--initial', 'latch'] : []), '--scan-ms', '1000', '--slmp', '0',
    '--slmp-write', 'SD210-SD216', '--slmp-write', 'SM210', '--slmp-write', 'SM213', '--slmp-remote-control',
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
    const open = () => Client.open('127.0.0.1', Number(info.slmp_address.split(':').at(-1)));
    client = await open();
    const command = async (action) => {
      run = await request(`${runPath}/commands`, {
        generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action, inputs: [],
      });
    };
    const step = async (count = 1) => {
      for (let index = 0; index < count; index++) await command('step');
    };
    const clock = () => client.readWords(SD, 210, 7);
    const relays = () => client.readBits(SM, 210, 4);
    await step();

    // SM213 OFF: SD210-SD216 are not the clock.
    assert.deepEqual(await clock(), [0, 0, 0, 0, 0, 0, 0], 'SD210-SD216 stay 0 while SM213 is OFF');

    // SM213 ON: the clock (2026-11-26 12:00:00 Thursday at power-on) is copied at every END
    // and advances with the virtual time, one second per 1000 ms scan.
    await client.writeBit(SM, 213, true);
    await step();
    const first = await clock();
    assert.deepEqual(first.slice(0, 4).concat(first[6]), [2026, 11, 26, 12, 4], `Clock after SM213 ON: ${first}`);
    await step(3);
    assert.equal((await clock())[5], first[5] + 3, 'SD215 advances one second per 1000 ms scan');

    // The banto-hub clock set: SD210-SD216, then SM210 ON; the END that applies SM210 sets the clock,
    // turns SM210 OFF and leaves SM211 OFF. With SM213 ON the same END already shows the new clock.
    const target = [2030, 1, 2, 3, 4, 5, 3];
    await client.writeWords(SD, 210, target);
    await client.writeBit(SM, 210, true);
    assert.deepEqual(await relays(), [1, 0, 0, 1], 'SM210 reads ON until the END applies it');
    await step();
    assert.deepEqual(await relays(), [0, 0, 0, 1], 'SM210 turns OFF and SM211 stays OFF after a set');
    assert.deepEqual(await clock(), target, 'The clock is the value written to SD210-SD216');
    await step(2);
    assert.deepEqual(await clock(), [2030, 1, 2, 3, 4, 7, 3], 'The set clock advances with the scans');

    // A refused value (month 13) turns SM211 ON and leaves the clock running.
    await client.writeBit(SM, 213, false);
    await client.writeWords(SD, 210, [2030, 13, 1, 0, 0, 0, 0]);
    await client.writeBit(SM, 210, true);
    await step();
    assert.deepEqual(await relays(), [0, 1, 0, 0], 'SM211 turns ON for a refused clock value');
    await client.writeBit(SM, 213, true);
    await step();
    assert.deepEqual(await clock(), [2030, 1, 2, 3, 4, 9, 3], 'A refused set leaves the clock unchanged');

    // The next accepted set turns SM211 OFF again.
    await client.writeWords(SD, 210, [2031, 6, 7, 8, 9, 10, 6]);
    await client.writeBit(SM, 210, true);
    await step();
    assert.deepEqual(await relays(), [0, 0, 0, 1], 'SM211 turns OFF after the next accepted set');
    assert.deepEqual(await clock(), [2031, 6, 7, 8, 9, 10, 6]);

    // H-5 (an R08ENCPU does the same): with SM213 ON, an END between the SD210-SD216 write
    // and SM210 copies the clock over the written value, so SM210 "succeeds" without a change.
    await client.writeWords(SD, 210, [2040, 1, 1, 0, 0, 0, 0]);
    await step();
    assert.deepEqual(await clock(), [2031, 6, 7, 8, 9, 11, 6], 'SM213 ON overwrites SD210-SD216 at the next END');
    await client.writeBit(SM, 210, true);
    await step();
    assert.deepEqual(await relays(), [0, 0, 0, 1], 'SM210 reports success');
    assert.deepEqual(await clock(), [2031, 6, 7, 8, 9, 12, 6], 'but the clock was set to its own value');
    // A CPU restart keeps the clock of the last END: the first scan reads it, the next ones advance.
    // SM213 is OFF after the restart, so it is turned ON again to see the clock.
    const afterStart = async () => {
      await client.writeBit(SM, 213, true);
      await step();
      return clock();
    };
    if (latch) {
      await command('restart'); // available with latch ranges only
      assert.deepEqual(await afterStart(), [2031, 6, 7, 8, 9, 12, 6], 'A CPU restart keeps the clock');
    }
    await step();
    assert.deepEqual(await clock(), [2031, 6, 7, 8, 9, 13, 6], 'and the clock goes on from there');

    // So does the remote RESET, which initializes the same way (remote STOP first).
    const remote = async (code, data) => {
      const [end] = await client.request(code, 0x0000, Buffer.from(data));
      assert.equal(end, 0, `Remote control 0x${code.toString(16)} end code 0x${end.toString(16)}`);
      run = await request(runPath);
    };
    await remote(0x1002, [1, 0]);
    // The RESET closes the connection without a reply.
    await assert.rejects(client.request(0x1006, 0x0000, Buffer.from([1, 0])), /closed before the reply/);
    client = await open();
    run = await request(runPath);
    assert.deepEqual(await afterStart(), [2031, 6, 7, 8, 9, 13, 6], 'A remote RESET keeps the clock');

    // Remote RUN that clears every device, latched ones too, leaves the clock alone as well.
    await remote(0x1002, [1, 0]);
    await remote(0x1001, [1, 0, 2, 0]);
    await remote(0x1002, [1, 0]);
    const cleared = await afterStart();
    assert.deepEqual(cleared.slice(0, 4), [2031, 6, 7, 8], `Remote RUN with clear keeps the clock: ${cleared}`);

    // The reset of the trial is a new start, from the power-on date.
    await command('reset');
    assert.deepEqual(await afterStart(), [2026, 11, 26, 12, 0, 0, 4], 'A reset of the trial starts the clock again');
    console.log(`PLC clock passed on ${process.platform} (${sample}): SM210 set, SM211 refusal, SM213 copy, the H-5 overwrite at END, and the clock kept over ${latch ? 'a CPU restart, ' : ''}a remote RESET and RUN with clear.`);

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

if (only) await check(only, false);
else {
  await check('samples/contact-coil.gx3', false);
  await check('rust/gx3sim-reader/tests/fixtures/retain-labels.gx3', true); // has latch ranges
}
