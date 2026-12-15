import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, rm, rmdir, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [, , executable, sample = 'samples/contact-coil.gx3', assets = 'apps/scan-monitor/dist'] = process.argv;
assert.ok(executable, 'Usage: node tools/check_public_sample.mjs <gx3sim.exe> [sample.gx3] [assets]');
const runPath = '/api/v1/runs/1';

function timeout(message) {
  return delay(20_000, undefined, { ref: false }).then(() => {
    throw new Error(message);
  });
}

async function withHost(extraArgs, verify) {
  const child = spawn(resolve(executable), [
    '--monitor', sample,
    '--watch', 'M0', '--watch', 'M1', '--manual-input', 'M0', '--scan-ms', '200',
    '--assets', assets,
    ...extraArgs,
  ], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
  const exited = once(child, 'close');
  const lines = createInterface({ input: child.stdout });
  const startup = (async () => {
    for await (const line of lines) {
      const match = /^SCAN-monitor (http:\/\/127\.0\.0\.1:\d+)$/.exec(line);
      if (match) return match[1];
    }
    const [code, signal] = await exited;
    throw new Error(`SCAN-MONITOR exited before startup (${code ?? signal})`);
  })();
  try {
    const origin = await Promise.race([startup, timeout('SCAN-MONITOR startup timed out')]);
    const request = async (path, options) => {
      const response = await fetch(new URL(path, origin), {
        signal: AbortSignal.timeout(5_000),
        ...options,
      });
      if (!response.ok) {
        throw new Error(`${path}: HTTP ${response.status} ${await response.text()}`);
      }
      return response;
    };
    const post = (path, data) => request(path, {
      method: 'POST',
      headers: { Origin: origin, 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    });

    let run;
    for (let attempt = 0; attempt < 100; attempt++) {
      run = await (await request(runPath)).json();
      if (run.state === 'paused' || run.diagnostic) break;
      await delay(100);
    }
    assert.equal(run.state, 'paused', run.diagnostic ?? 'GX3 did not load');
    const send = async (action, inputs = []) => {
      const response = await post(`${runPath}/commands`, {
        generation: run.generation,
        expected_cursor: run.cursor,
        op_id: randomUUID(),
        action,
        inputs,
      });
      run = await response.json();
      return run;
    };
    const result = await verify({ request, post, send, run });
    const [code, signal] = await Promise.race([exited, timeout('SCAN-MONITOR shutdown timed out')]);
    assert.equal(code, 0, signal ?? 'SCAN-MONITOR did not exit cleanly');
    return result;
  } finally {
    lines.close();
    if (child.exitCode === null && child.signalCode === null) child.kill();
    await exited;
  }
}

function snapshot({ frame }) {
  assert.ok(frame, 'A completed scan frame is required');
  const bit = (name) => frame.points.find((point) => point.name === name)?.value;
  return [frame.end, frame.virtual_time_ns, bit('M0'), bit('M1')];
}

const scratch = await mkdtemp(join(tmpdir(), 'gx3sim-sample-'));
const state = join(scratch, 'contact-coil.gx3state');
try {
  const before = await withHost(['--state-file', state], async ({ request, post, send, run: initialRun }) => {
    const html = await (await request('/')).text();
    const script = /<script\b[^>]*\bsrc="(\/assets\/[^"]+)"/.exec(html);
    assert.ok(script, 'Built SCAN-MONITOR HTML has no script asset');
    assert.ok((await (await request(script[1])).arrayBuffer()).byteLength > 0);

    const infoPath = '/api/v1/projects/' + initialRun.project_id;
    const info = await (await request(infoPath)).json();
    assert.equal(info.has_original_info, true);
    assert.equal(info.original, undefined, 'Original data is fetched per section');
    const original = async section => (await request(infoPath + '/original/' + section)).json();
    const { rows: [summary] } = await original('summary');
    const { rows: members, total: memberCount } = await original('members');
    const { rows: execution } = await original('execution');
    assert.equal(summary.sha256, info.sha256);
    assert.equal(summary.member_count, memberCount);
    assert.equal(members.length, Math.min(100, memberCount));
    assert.ok(members.some(member => member.name === 'CPU.PRM' && member.size > 0));
    assert.ok(execution.some(program => program.name === 'MAIN' && program.mode === 'scan'));
    // The synthetic sample has no unit with saved settings.
    const units = await original('unit_parameters');
    assert.deepEqual([units.total, units.diagnostic], [0, null]);
    const searchPath = infoPath + '/original/members';
    const match = await (await post(searchPath, { filter:'cpu.prm', offset:0 })).json();
    assert.ok(match.rows.some(member => member.name === 'CPU.PRM'));
    const next = await (await post(searchPath, { offset:1 })).json();
    assert.equal(next.total, memberCount);
    assert.equal(next.rows[0].index, members[1].index);
    await assert.rejects(request('/api/v1/projects/0/original/summary'), /HTTP 404/);

    assert.deepEqual(snapshot(await send('step')), [0, 0, false, false]);
    await send('reserve', [{ name: 'M0', value: true }]);
    const run = await send('step');
    assert.deepEqual(snapshot(run), [1, 200_000_000, true, true]);
    const projectPath = `/api/v1/projects/${run.project_id}`;
    const watch = await (await post(`${projectPath}/watch/${run.generation}`, [
      { name: 'M0', kind: 'auto' },
      { name: 'D0', kind: 'signed_word' },
      { name: 'D0', kind: 'dword' },
      { name: 'D0', kind: 'real' },
      { name: 'missingLabel', kind: 'auto' },
    ])).json();
    assert.equal(watch.cursor, run.cursor);
    assert.deepEqual(watch.points.slice(0, 4).map(({ type, value }) => [type, value]),
      [['bool', true], ['i16', 0], ['u32', 0], ['f32', 0]]);
    assert.ok(watch.points[4].reason);
    const span = await (await request(`${projectPath}/devices/${run.generation}/X0/2/bit`)).json();
    assert.deepEqual(span.points.map(({ name, type }) => [name, type]), [['X0', 'bool'], ['X1', 'bool']]);
    const saved = await post(`${runPath}/checkpoint`, {
      generation: run.generation,
      expected_cursor: run.cursor,
      save_and_exit: true,
    });
    assert.equal(saved.status, 204);
    return snapshot(run);
  });
  assert.ok((await stat(state)).size > 0, 'Saved .gx3state is empty');

  await withHost(['--resume', state], async ({ post, send, run }) => {
    assert.deepEqual(snapshot(run), before);
    await send('reserve', [{ name: 'M0', value: false }]);
    assert.deepEqual(snapshot(await send('step')), [2, 400_000_000, false, false]);
    assert.equal((await post('/api/v1/shutdown', {})).status, 204);
  });
  console.log('Public GX3 passed: loaded, stepped, saved to .gx3state, and resumed in a new host.');
} finally {
  await rm(state, { force: true });
  await rmdir(scratch);
}
