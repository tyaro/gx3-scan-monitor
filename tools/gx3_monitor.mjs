// Start gx3sim on one sample, drive it through its HTTP interface and read values by name.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const runPath = '/api/v1/runs/1';

function timeout(message) {
  return delay(60_000, undefined, { ref: false }).then(() => {
    throw new Error(message);
  });
}

/** Runs `check({ command, read })` on the paused sample, then shuts gx3sim down. */
export async function withMonitor(executable, sample, args, check) {
  const child = spawn(resolve(executable), ['--monitor', sample, '--scan-ms', '200', ...args],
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
    const command = async (action, inputs = []) => {
      run = await request(`${runPath}/commands`, {
        generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action, inputs,
      });
      assert.equal(run.diagnostic ?? null, null, `stopped after END ${run.cursor}`);
    };
    const read = async (names, kind) => {
      const { points } = await request(`/api/v1/projects/${run.project_id}/watch/${run.generation}`,
        names.map((name) => ({ name, kind })));
      return points.map(({ value, reason }) => value ?? reason);
    };
    await check({ command, read });
    assert.equal(await request('/api/v1/shutdown', {}), null);
    await Promise.race([exited, timeout('gx3sim shutdown timed out')]);
  } finally {
    if (child.exitCode === null) child.kill();
  }
}

/** Compares consecutive devices by name; `null` is not compared. */
export async function checkDevices(read, kind, area, first, values) {
  const names = values.map((_, i) => `${area}${first + i}`);
  const shown = await read(names, kind);
  names.forEach((name, i) => values[i] === null || assert.equal(shown[i], values[i], name));
}
