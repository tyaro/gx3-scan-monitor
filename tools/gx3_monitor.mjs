// Start gx3sim on one sample, drive it through its HTTP interface and read values by name.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const runPath = '/api/v1/runs/1';

/** Runs `work(signal)`; after `ms` it fails with `message` and the signal aborts what is left of it. */
async function within(ms, message, work) {
  const late = new AbortController();
  const expired = new Promise((_, fail) => {
    late.signal.addEventListener('abort', () => fail(late.signal.reason), { once: true });
  });
  const timer = setTimeout(() => late.abort(new Error(message)), ms);
  try {
    return await Promise.race([work(late.signal), expired]);
  } finally {
    clearTimeout(timer);
  }
}

/** Ends the child, by force if it does not react, and waits until it has exited. */
async function stop(child, exited, ms) {
  for (const signal of ['SIGTERM', 'SIGKILL']) {
    child.kill(signal);
    if (await within(ms, signal, () => exited).then(() => true, () => false)) return;
  }
  child.stdout.destroy();
  child.unref();
  throw new Error(`gx3sim (PID ${child.pid}) does not exit`);
}

/**
 * Runs `check({ command, read, sheet, project, first })` on the paused sample, then shuts gx3sim down. `first` is the
 * run as it was paused, before any command.
 * `executable` is a path, or a path followed by arguments that come before those of gx3sim.
 * `limits.start` covers everything from the start of the process until the sample is paused.
 */
export async function withMonitor(executable, sample, args, check, limits = {}) {
  const { start = 60_000, shutdown = 60_000, kill = 5_000 } = limits;
  const [program, ...before] = [executable].flat();
  const child = spawn(resolve(program), [...before, '--monitor', sample, '--scan-ms', '200', ...args],
    { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
  let failure;
  const exited = new Promise((done) => {
    child.once('exit', (code, signal) => done(signal ?? code));
    child.once('error', (error) => { failure = error; done(); });
  });
  try {
    let origin;
    const request = async (path, data, signal) => {
      const response = await fetch(new URL(path, origin), {
        signal: AbortSignal.any([AbortSignal.timeout(10_000), ...(signal ? [signal] : [])]),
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
    await within(start, 'gx3sim startup timed out', async (signal) => {
      for await (const line of createInterface({ input: child.stdout })) {
        origin = /^SCAN-monitor (http:\/\/127\.0\.0\.1:\d+)$/.exec(line)?.[1];
        if (origin) break;
      }
      if (!origin) throw new Error('gx3sim exited before startup', { cause: failure });
      for (;;) {
        run = await request(runPath, undefined, signal);
        if (run.state === 'paused' || run.diagnostic) break;
        await delay(100, undefined, { signal });
      }
    });
    assert.equal(run.state, 'paused', run.diagnostic ?? 'GX3 did not load');
    const command = async (action, inputs = [], options = {}) => {
      run = await request(`${runPath}/commands`, {
        generation: run.generation, expected_cursor: run.cursor, op_id: randomUUID(), action, inputs, ...options,
      });
      assert.equal(run.diagnostic ?? null, null, `stopped after END ${run.cursor}`);
      return run;
    };
    const sheet = (id) => request(`/api/v1/projects/${run.project_id}/sheets/${encodeURIComponent(id)}`);
    const project = () => request('/api/v1/projects/current');
    const read = async (names, kind) => {
      const { points } = await request(`/api/v1/projects/${run.project_id}/watch/${run.generation}`,
        names.map((name) => ({ name, kind })));
      return points.map(({ value, reason }) => value ?? reason);
    };
    await check({ command, read, sheet, project, first: run });
    assert.equal(await request('/api/v1/shutdown', {}), null);
    const ending = await within(shutdown, 'gx3sim shutdown timed out', () => exited);
    if (ending !== 0) throw new Error(`gx3sim ended with ${ending}`);
  } catch (error) {
    if (child.exitCode !== null || child.signalCode !== null) throw error;
    try {
      await stop(child, exited, kill);
    } catch (left) {
      throw new AggregateError([error, left], `${error.message}; ${left.message}`);
    }
    throw error;
  }
}

/** Compares consecutive devices by name; `null` is not compared. */
export async function checkDevices(read, kind, area, first, values) {
  const names = values.map((_, i) => `${area}${first + i}`);
  const shown = await read(names, kind);
  names.forEach((name, i) => values[i] === null || assert.equal(shown[i], values[i], name));
}
