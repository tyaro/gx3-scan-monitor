// Check that withMonitor() of gx3_monitor.mjs never waits without end and leaves no process behind.
// This file also plays gx3sim: `--monitor <mode>` picks how it misbehaves.
// Usage: node tools/check_gx3_monitor.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withMonitor } from './gx3_monitor.mjs';

const self = fileURLToPath(import.meta.url);

function play(mode, pidFile) {
  writeFileSync(pidFile, `${process.pid}`);
  process.on('SIGTERM', () => {}); // Windows ends the process anyway
  setInterval(() => {}, 1000);
  if (mode === 'silent') return;
  const server = createServer((request, response) => {
    if (request.url === '/api/v1/shutdown') {
      response.once('close', () => {
        if (mode === 'good') process.exit();
        if (mode === 'crash') process.exit(1);
      });
      response.writeHead(204).end();
      return;
    }
    const state = mode === 'loading' ? 'loading' : 'paused';
    response.end(JSON.stringify({ state, generation: 1, cursor: 0, project_id: 1 }));
  });
  server.listen(0, '127.0.0.1', () => console.log(`SCAN-monitor http://127.0.0.1:${server.address().port}`));
}

function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

if (process.argv[2] === '--monitor') {
  play(process.argv[3], process.argv.at(-1));
} else {
  const folder = mkdtempSync(join(tmpdir(), 'gx3-monitor-'));
  const pidFile = join(folder, 'pid');
  const limits = { start: 3_000, shutdown: 1_000, kill: 1_000 };
  const attempt = async (mode, check = () => {}) => {
    const began = performance.now();
    let error;
    await withMonitor([process.execPath, self], mode, [pidFile], check, limits).catch((caught) => { error = caught; });
    // The sum of the limits, with room for a slow machine.
    assert.ok(performance.now() - began < 15_000, `${mode}: took too long`);
    assert.ok(!alive(Number(readFileSync(pidFile, 'utf8'))), `${mode}: gx3sim is still running`);
    return error?.message;
  };
  try {
    assert.equal(await attempt('good'), undefined);
    assert.equal(await attempt('crash'), 'gx3sim ended with 1');
    assert.equal(await attempt('silent'), 'gx3sim startup timed out');
    assert.equal(await attempt('loading'), 'gx3sim startup timed out');
    assert.equal(await attempt('stubborn'), 'gx3sim shutdown timed out');
    assert.equal(await attempt('stubborn', () => { throw new Error('wrong value'); }), 'wrong value');
  } finally {
    rmSync(folder, { recursive: true });
  }
  console.log('gx3_monitor passed: every wait ends and no process is left.');
}
