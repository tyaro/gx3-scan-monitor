// GX Works3 projects (R08EN) whose programs are all ST, about array indexes:
//   samples/st-fb-index.gx3    calculated indexes in FB bodies (STORE[No + 1].COUNT) and in the arguments of
//                              FB calls, and comparisons that follow one another with AND
// The expected values were read from the CPU simulator of GX Works3 running these projects.
// samples/<name>/build.mjs writes the import XML the programs come from.
// Usage: node tools/check_st_index.mjs <gx3sim>
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_st_index.mjs <gx3sim>');
const runPath = '/api/v1/runs/1';

// First device number and the words from there.
const samples = {
  'samples/st-fb-index.gx3': [
    [200, [0, 0, 104, 0, 0, 106, 5, 108, 0, 207, 103, 100, 101, 102, 0, 0, 0, 0, 0, 0]],
    [300, [103]],
    [310, [52, 77, 63, 60]],
    [320, [104, 54]],
    [330, [107, 53]],
    [340, [5, 88]],
    [350, [207, 54]],
    [360, [1, 1, 2]],
  ],
};

function timeout(message) {
  return delay(60_000, undefined, { ref: false }).then(() => {
    throw new Error(message);
  });
}

async function check(sample, words) {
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
    for (const [first, values] of words) {
      const names = values.map((_, i) => `D${first + i}`);
      const { points } = await request(`/api/v1/projects/${run.project_id}/watch/${run.generation}`,
        names.map((name) => ({ name, kind: 'word' })));
      assert.deepEqual(points.map(({ value, reason }) => value ?? reason), values, `${sample} D${first}`);
    }
    assert.equal(await request('/api/v1/shutdown', {}), null);
    await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  } finally {
    if (child.exitCode === null) child.kill();
  }
}

for (const [sample, words] of Object.entries(samples)) await check(sample, words);
console.log('ST array indexes passed: every checked value matches the CPU simulator of GX Works3.');
