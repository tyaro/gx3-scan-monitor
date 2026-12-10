// A GX Works3 project whose circuit writes members of a structure array label:
// STORE is CarrierData(0..2) with members ID (INT), FLAG (BOOL) and COUNT (DINT).
//   MOV K123 STORE[1].ID / OUT STORE[2].FLAG / DMOV K70000 STORE[0].COUNT
//   MOV K11 WVAL / MOV K22 HIDDEN / EMOV E1.5 RVAL
//   MOV STORE[1].ID D100 / MOV K2 Z0 / MOV K456 STORE[Z0].ID
// The check runs it and reads back what the circuit wrote, by device (D100) and by label name.
// Usage: node tools/check_structure_array_members.mjs <gx3sim> [samples/structure-array-members.gx3]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, sample = 'samples/structure-array-members.gx3'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_structure_array_members.mjs <gx3sim> [sample.gx3]');
const runPath = '/api/v1/runs/1';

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
  for (let scan = 0; scan < 2; scan++) {
    run = await request(`${runPath}/commands`, {
      generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action: 'step', inputs: [],
    });
    assert.equal(run.diagnostic ?? null, null, `scan ${scan} stopped`);
  }
  const watch = await request(`/api/v1/projects/${run.project_id}/watch/${run.generation}`, [
    { name: 'D100', kind: 'signed_word' },
    { name: 'Z0', kind: 'signed_word' },
    { name: 'WVAL', kind: 'auto' },
    { name: 'HIDDEN', kind: 'auto' },
    { name: 'RVAL', kind: 'auto' },
    { name: 'STORE[1].ID', kind: 'auto' },
    { name: 'STORE[2].ID', kind: 'auto' },
    { name: 'STORE[0].COUNT', kind: 'auto' },
    { name: 'STORE[2].FLAG', kind: 'auto' },
    { name: 'STORE[0].FLAG', kind: 'auto' },
  ]);
  // STORE[2].ID is written through STORE[Z0].ID with Z0 = 2.
  assert.deepEqual(watch.points.map(({ value, reason }) => value ?? reason),
    [123, 2, 11, 22, 1.5, 123, 456, 70000, true, false],
    'D100, Z0, WVAL, HIDDEN, RVAL, STORE[1].ID, STORE[2].ID, STORE[0].COUNT, STORE[2].FLAG, STORE[0].FLAG');
  const rejected = await request(`/api/v1/projects/${run.project_id}/watch/${run.generation}`, [
    { name: 'STORE[3].ID', kind: 'auto' },
    { name: 'STORE.ID', kind: 'auto' },
  ]);
  assert.ok(rejected.points.every(({ reason }) => reason), 'Out-of-range and unindexed array names are rejected');
  assert.equal(await request('/api/v1/shutdown', {}), null);
  await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  console.log('Structure array members passed: D100 = STORE[1].ID = 123, STORE[2].ID = 456 through Z0.');
} finally {
  if (child.exitCode === null) child.kill();
}
