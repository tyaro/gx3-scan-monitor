// Two linked stations of one synthetic GX3: one loses its power or stops, the other goes on and sees it in SW.
// Usage: node tools/check_station_restart.mjs <gx3sim>
// retain-labels.gx3 (samples/retain-labels/build.mjs) latches D500 and W100, not D600 and W200.
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { connect } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_station_restart.mjs <gx3sim>');
const project = fileURLToPath(new URL('../rust/gx3sim-reader/tests/fixtures/retain-labels.gx3', import.meta.url));
const directory = mkdtempSync(join(tmpdir(), 'gx3-station-restart-'));

// D500 of each station goes to D700 of the other.
const config = (extra) => {
  const path = join(directory, `${Object.keys(extra).join('-') || 'plain'}.json`);
  const station = (name) => ({ name, project, scan_ms: 100, initial: 'latch', ...extra });
  const route = (link, from, to) => ({
    link, points: 1, source: { station: from, device: 'D500' }, receivers: [{ station: to, device: 'D700' }],
  });
  writeFileSync(path, JSON.stringify({
    stations: [station('A'), station('B')],
    networks: [{ number: 1, cycle_ms: 100, routes: [route('LW0', 'A', 'B'), route('LW10', 'B', 'A')],
      members: [{ station: 'A', number: 1 }, { station: 'B', number: 2 }] }],
  }));
  return path;
};

// On the virtual timeline: M0 is ON for the first scan only, so what is there later was kept.
function scheduled() {
  const inputs = { timed_inputs: ['0:M0=1', '0.1:M0=0'] };
  const run = (...options) => execFileSync(resolve(executable), [
    '--multi', config(inputs), '--fast', '--until-ms', '1500', ...options,
    ...['A:D500', 'A:D600', 'A:D700', 'B:D500', 'B:D700'].flatMap((watch) => ['--watch-end', watch]),
  ], { encoding: 'utf8', timeout: 60_000 }).split(/\r?\n/);
  const values = (lines, station, device) => Object.fromEntries(lines
    .map((line) => line.split(' '))
    .filter(([kind, name, , , address]) => kind === 'WATCH' && name === station && address === device)
    .map(([, , time, scan, , value]) => [Number(time) / 1e6, [Number(scan), Number(value)]]));

  const plain = run();
  const cut = run('--station-restart', 'A:450:820');
  assert.deepEqual(cut.filter((line) => line.startsWith('POWER')), [
    'POWER A OFF 400000000 900000000', 'POWER A ON 900000000',
  ]);
  const at = (device) => values(cut, 'A', device);
  assert.deepEqual(Object.keys(at('D500')).map(Number), [0, 100, 200, 300, 400, 900, 1000, 1100, 1200, 1300, 1400]);
  assert.deepEqual([at('D500')[400], at('D600')[400], at('D700')[400]], [[4, 21], [4, 22], [4, 21]]);
  // The timed inputs count from the return of the power, so M0 is ON again in the first scan.
  assert.equal(at('D500')[900][0], 0);
  assert.deepEqual([at('D700')[900], at('D700')[1000]], [[0, 0], [1, 21]]);
  // B never stops and keeps the last value of A.
  for (const device of ['D500', 'D700']) assert.deepEqual(values(cut, 'B', device), values(plain, 'B', device));
}

// Without inputs, driven over SLMP and the standard input.
async function commanded() {
  const child = spawn(resolve(executable), ['--multi', config({ slmp: '127.0.0.1:0' }), '--commands'], { windowsHide: true });
  const exited = once(child, 'close');
  const lines = [];
  for (const stream of [child.stdout, child.stderr]) createInterface({ input: stream }).on('line', (line) => lines.push(line));
  const until = async (pattern) => {
    for (let attempt = 0; attempt < 200; attempt += 1) {
      const match = lines.map((line) => pattern.exec(line)).find(Boolean);
      if (match) return match;
      await delay(50);
    }
    throw new Error(`${pattern} did not appear:\n${lines.join('\n')}`);
  };
  // One 3E request for one word of D, or M0 in bit units. Null when the PLC closes the connection.
  const request = (port, command, sub, data, end = 0) => new Promise((done, fail) => {
    const body = Buffer.concat([Buffer.from([0x10, 0, command & 0xff, command >> 8, sub, 0]), Buffer.from(data)]);
    const socket = connect({ host: '127.0.0.1', port }, () => {
      socket.write(Buffer.concat([Buffer.from([0x50, 0, 0, 0xff, 0xff, 3, 0, body.length, 0]), body]));
    });
    let reply = Buffer.alloc(0);
    socket.setTimeout(5_000, () => socket.destroy(new Error('SLMP reply timed out')));
    socket.on('error', (error) => (error.code === 'ECONNRESET' ? done(null) : fail(error)));
    socket.on('close', () => done(null));
    socket.on('data', (chunk) => {
      reply = Buffer.concat([reply, chunk]);
      if (reply.length >= 9 && reply.length >= 9 + reply.readUInt16LE(7)) {
        assert.equal(reply.readUInt16LE(9), end, 'SLMP end code');
        done(reply.subarray(11));
        socket.end();
      }
    });
  });
  const word = async (port, number) => (await request(port, 0x0401, 0, [number & 0xff, number >> 8, 0, 0xa8, 1, 0]))?.readUInt16LE(0);
  const sw = async (port, number) => (await request(port, 0x0401, 0, [number, 0, 0, 0xb5, 1, 0]))?.readUInt16LE(0);
  // This mode has no remote operation, and says so while the PLC has power.
  const stop = (port) => request(port, 0x1002, 0, [1, 0], 0xc059);
  const m0 = (port, on) => request(port, 0x1401, 1, [0, 0, 0, 0x90, 1, 0, on ? 0x10 : 0]);
  const eventually = async (read, expected, what) => {
    let value;
    for (let attempt = 0; attempt < 100; attempt += 1) {
      value = await read();
      if (value === expected) return;
      await delay(50);
    }
    assert.equal(value, expected, what);
  };
  try {
    const [a, b] = [Number((await until(/^PLC A SLMP TCP .*:(\d+) /))[1]), Number((await until(/^PLC B SLMP TCP .*:(\d+) /))[1])];
    await m0(a, true);
    await eventually(() => word(a, 600), 22, 'D600 of A');
    await m0(a, false);
    await eventually(() => word(b, 700), 21, 'D700 of B');

    assert.ok(await stop(a), 'an answer to the remote STOP');
    child.stdin.write('restart C\nrestart A 1500\n');
    await until(/restart C: .*未登録/);
    await until(/^POWER A OFF /);
    assert.equal(await word(a, 500), undefined, 'A does not answer without power');
    assert.equal(await stop(a), null, 'nor to an operation it refuses');
    assert.ok(await stop(b));
    assert.equal(await word(b, 700), 21, 'B goes on with the last value of A');
    await eventually(() => sw(b, 0xb0), 1, 'station 1 off the link');
    await until(/^POWER A ON /);
    assert.ok(await stop(a));
    assert.deepEqual([await word(a, 500), await word(a, 600)], [21, 0], 'only the latched D500 stays');
    await m0(a, true);
    await eventually(() => word(a, 600), 22, 'A takes writes again');

    // Stopped and let go while running. The last value of A stays in B, and its state is told in SW.
    await eventually(() => sw(b, 0xb0), 0, 'station 1 back on the link');
    assert.deepEqual([await sw(b, 0x40), await sw(b, 0x42)], [1, 2]);
    child.stdin.write('resume A\nstop A\n');
    await until(/resume A: .*止めた局/);
    await until(/^STATION A STOP \d+$/);
    await eventually(() => sw(b, 0xb0), 1, 'station 1 stopped');
    assert.equal(await word(b, 700), 21);
    child.stdin.write('resume A\n');
    await until(/^STATION A RESUME \d+$/);
    await eventually(() => sw(b, 0xb0), 0, 'station 1 goes on');

    // The end of the commands does not end the trial.
    child.stdin.end();
    await delay(300);
    assert.equal(child.exitCode, null);
    assert.equal(await word(b, 700), 21);
  } finally {
    child.kill();
    await exited;
  }
}

// A restart that comes due while its station is stopped is dropped; the trial goes on to its end.
async function conflicting() {
  const child = spawn(resolve(executable), [
    '--multi', config({}), '--commands', '--until-ms', '2000', '--station-restart', 'A:1500:1600',
  ], { windowsHide: true });
  let output = '';
  for (const stream of [child.stdout, child.stderr]) stream.setEncoding('utf8').on('data', (text) => { output += text; });
  child.stdin.write('stop A\n');
  const [code] = await once(child, 'close');
  assert.equal(code, 0, output);
  assert.match(output, /^STATION A STOP /m);
  assert.match(output, /^--station-restart A: .*局停止/m);
  assert.match(output, /^PLC B 試走 20 スキャン完了/m);
}

try {
  scheduled();
  await commanded();
  await conflicting();
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('Station restart passed: one station lost its power, kept its latched values and stopped on command while the other went on.');
