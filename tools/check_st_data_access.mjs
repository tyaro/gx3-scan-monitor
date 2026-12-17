// A GX Works3 project (R08EN) whose programs are all ST, one per group of data accesses:
//   ST_CONST    constants (VAR_GLOBAL_CONSTANT) as values, operands and an index
//   ST_ALIAS    array labels assigned to W, D and M devices, shared with the devices
//   ST_MEMBER   ITEMS[i].ID, ITEMS[i].SLOT[j] and ITEMS[i].ID.3 with constant, label and calculated indexes
//   ST_UWORD    arithmetic and comparisons of WORD labels (unsigned)
//   ST_WLOGIC   AND, OR, XOR and NOT of words
//   ST_ELEMBIT  a bit of an array element
//   ST_BLOCK    BMOV and FMOV of devices and array elements
// The expected values were read from the CPU simulator of GX Works3 running this project.
// samples/st-data-access/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_data_access.mjs <gx3sim> [samples/st-data-access.gx3]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, sample = 'samples/st-data-access.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_data_access.mjs <gx3sim> [sample.gx3]');
const runPath = '/api/v1/runs/1';

// D11 shows StartValue, a variable declared with the initial value 77: GX Works3 shows 77, and a trial
// shows 0 because it starts variables from zero unless it reads the saved initial values. That needs
// a project with latch settings or a saved device memory, and this one has neither. D23 is not written.
const words = [
  ['D', 0, [200, 65531, 4464, 1, 0, 16320, 0xF0F0, 201, 1, null, 22, null]],
  ['D', 20, [10, 11, 12, null, 4464, 1, 0, 16416, 102, 201, 103, 203, 100, 0x8004, 1, 1, 305]],
  ['D', 40, [1, 5, 0xFFFA, 21844, 2, 1, 1, 1, 3, 32765]],
  ['D', 50, [0x3001, 0xFCF7, 0xCCF6, 0x0F0C, 0x3CF3, 1, 0x0308]],
  ['D', 60, [0x8001, 258, 1]],
  ['D', 1003, [33]],
  ['D', 1100, [500, 501, 502, 503, 504, 505, 502, 503, 504, 509]],
  ['D', 1120, [500, 501, 502, 503]],
  ['D', 1130, [0, 0]],
  ['D', 1140, [22, 0]],
  ['D', 1150, [7, 7, 7]],
  ['D', 1200, [0, 0, 4464, 1, 4465, 1]],
  ['D', 1300, [0, 0, 0, 16416]],
  ['W', '100', [0, 0, 22, 0, 0, 0, 0, 16]],
];

function timeout(message) {
  return delay(60_000, undefined, { ref: false }).then(() => {
    throw new Error(message);
  });
}

const child = spawn(resolve(executable), ['--monitor', sample, '--scan-ms', '200'],
  { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
const exited = once(child, 'close');
const lines = createInterface({ input: child.stdout });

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
  const command = async (action) => {
    run = await request(`${runPath}/commands`, {
      generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action, inputs: [],
    });
    assert.equal(run.diagnostic ?? null, null, `stopped after END ${run.cursor}`);
  };
  await command('step');
  await command('step');
  const read = async (names, kind) => {
    const { points } = await request(`/api/v1/projects/${run.project_id}/watch/${run.generation}`,
      names.map((name) => ({ name, kind })));
    return points.map(({ value, reason }) => value ?? reason);
  };
  for (const [area, first, values] of words) {
    const names = values.map((_, i) => area === 'W'
      ? `W${(parseInt(first, 16) + i).toString(16).toUpperCase()}` : `${area}${Number(first) + i}`);
    const shown = await read(names, 'word');
    names.forEach((name, i) => values[i] === null || assert.equal(shown[i], values[i], name));
  }
  // Every bit is compared by name, so a bit that cannot be read fails even where OFF is expected.
  const bits = { M10: true, M20: true, M21: true, M40: true, M41: false, M42: true, M43: false, M44: false,
    M45: true, M50: true, M60: true, M61: true, M62: true, M102: true, M103: false, M105: true, M120: true };
  const shown = await read(Object.keys(bits), 'auto');
  assert.deepEqual(Object.fromEntries(Object.keys(bits).map((name, i) => [name, shown[i]])), bits);
  // The same cells by label name.
  assert.deepEqual(await read(['ITEMS[1].ID', 'ITEMS[2].TOTAL', 'ITEMS[2].RATE'], 'auto'), [3, 70000, 2.5]);
  assert.equal(await request('/api/v1/shutdown', {}), null);
  await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  console.log('ST data accesses passed: every checked value matches the CPU simulator of GX Works3.');
} finally {
  if (child.exitCode === null) child.kill();
}
