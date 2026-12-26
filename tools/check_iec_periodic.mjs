// Fixed scan and event execution type programs of an IEC XML, with the intervals and the triggers from
// samples/iec-periodic/settings.json. samples/iec-periodic/build.mjs writes the XML and says what each device shows.
// samples/iec-periodic.gx3 is the XML imported into GX Works3, given the same intervals and triggers in the program
// setting and converted; it runs without the settings, and has to show the same.
// The expected values follow the rules of the CPU manual for scans of 200 ms.
// Usage: node tools/check_iec_periodic.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkDevices, withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_iec_periodic.mjs <gx3sim>');
const settings = fileURLToPath(new URL('../samples/iec-periodic/settings.json', import.meta.url));
const saved = fileURLToPath(new URL('../samples/iec-periodic.gx3', import.meta.url));
const build = fileURLToPath(new URL('../samples/iec-periodic/build.mjs', import.meta.url));

// Interrupts: enabled at 0.6 s, disabled at 1.2 s and enabled again at 1.6 s. M50 and D10.3 are ON from 0.4 s to 0.8 s.
const inputs = ['0.6:M10=1', '1.2:M10=0', '1.2:M11=1', '1.6:M10=1', '1.6:M11=0', '0.4:M50=1', '0.8:M50=0', '0.4:D10=8', '0.8:D10=0'];
// After the scan at 0, 200, 400 ... ms.
const expected = {
  D200: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
  // Once when EI comes, however many intervals passed; then four times a scan. The scan of DI still has its four.
  D100: [0, 0, 0, 1, 5, 9, 13, 13, 14, 18, 22, 26],
  D110: [0, 0, 0, 1, 1, 2, 2, 2, 3, 3, 4, 4],
  // The runs of FAST before the last one of SLOW.
  D111: [0, 0, 0, 1, 1, 9, 9, 9, 14, 14, 22, 22],
  D120: [0, 0, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2],
  D130: [0, 0, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2],
  D98: [0, 0, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2],
  D140: [0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 2, 2],
  D141: [0, 0, 0, 0, 0, 6, 6, 6, 6, 6, 11, 11],
};

const directory = mkdtempSync(join(tmpdir(), 'gx3-iec-periodic-'));
try {
  const xml = join(directory, 'periodic.xml');
  const make = (path, names = []) => execFileSync(process.execPath, [build, path, ...names]);
  make(xml);
  const options = ['--initial', 'latch', ...inputs.flatMap((input) => ['--set-at', input])];
  const runs = async ({ command, read, project }) => {
    assert.doesNotMatch((await project()).diagnostics.join(), /fixed_scan|event/);
    for (const again of [null, 'restart', 'reset']) {
      if (again) await command(again);
      for (let scan = 0; scan < expected.D200.length; scan += 1) {
        await command('step');
        for (const [device, values] of Object.entries(expected)) {
          await checkDevices(read, 'signed_word', 'D', Number(device.slice(1)), [values[scan]]);
        }
      }
    }
  };
  await withMonitor(executable, xml, [...options, '--cpu-settings', settings], runs);
  await withMonitor(executable, saved, options, runs);
  const list = execFileSync(executable, [saved, '--gx3-order'], { encoding: 'utf8' });
  for (const [name, mode] of [['MAIN', 'scan'], ['FAST', 'fixed_scan'], ['SLOW', 'fixed_scan'], ['ON_M50', 'event']]) {
    assert.match(list, new RegExp(`\\t${mode}\\t\\w+\\t${name}\\t`));
  }

  // What the settings leave out, or say about another program, stops the trial with the reason.
  const own = join(directory, 'settings.json');
  const fails = (programs, part, path = xml) => {
    writeFileSync(own, JSON.stringify({ programs }));
    const { status, stderr } = spawnSync(executable, [path, '--cpu-settings', own, '--scans', '1'], { encoding: 'utf8' });
    assert.notEqual(status, 0, part);
    assert.ok(stderr.includes(part), `${part}: ${stderr}`);
  };
  const all = JSON.parse(readFileSync(settings, 'utf8')).programs;
  fails({ ...all, SLOW: undefined }, 'SLOW: 定周期実行のプログラムですが、XMLに周期がありません');
  fails({ ...all, ON_M50: undefined }, 'ON_M50: イベント実行のプログラムですが、XMLに起動の条件がありません');
  fails({ ...all, ON_M50: all.FAST }, 'ON_M50: XMLではイベント実行ですが');
  fails({ ...all, SPARE: all.FAST }, 'programs の SPARE は');
  fails({ ...all, ON_M50: { event: { interrupt: 'I50' } } }, '割込みポインタ');
  fails({ FAST: all.FAST }, 'GX3に保存された周期と起動の条件を使います',
    fileURLToPath(new URL('../samples/iec-execution.gx3', import.meta.url)));

  // The same settings go into a GX3 file: only into another file, which waits for GX Works3 to convert it.
  const written = join(directory, 'written.gx3');
  writeFileSync(own, JSON.stringify({ programs: { FAST: { fixed_scan: '10ms' }, ON_M50: { event: { elapsed: '5s' } } } }));
  execFileSync(executable, ['--write-cpu-settings', own, saved, written], { encoding: 'utf8' });
  const shown = JSON.parse(execFileSync(executable, ['--show-cpu-settings', written], { encoding: 'utf8' })).programs;
  assert.deepEqual(shown, {
    ...all, MAIN: 'scan', LATER: 'scan', FAST: { fixed_scan: '10ms' }, ON_M50: { event: { elapsed: '5s' } },
  });
  const trial = spawnSync(executable, [written, '--scans', '1'], { encoding: 'utf8' });
  assert.notEqual(trial.status, 0);
  assert.match(trial.stderr, /まだ変換していないGX3/);
  const guide = (project) => {
    const text = execFileSync(executable, ['--cpu-settings-guide', own, project], { encoding: 'utf8' });
    return JSON.parse(text).steps.map(({ value, state }) => `${value} ${state}`);
  };
  assert.deepEqual(guide(saved), [
    '定周期 verified', 'イベント verified', '10（単位 ms） to_set', '時間経過 to_set', '5（単位 s） to_set', 'クリアしない verified',
  ]);
  assert.ok(guide(written).every((step) => step.endsWith(' written')));

  // Without EI in another program, the CPU never runs the fixed scan programs. That is said, not stopped.
  const alone = join(directory, 'alone.xml');
  make(alone, ['FAST', 'LATER']);
  writeFileSync(own, JSON.stringify({ programs: { FAST: all.FAST } }));
  await withMonitor(executable, alone, ['--cpu-settings', own], async ({ command, read, project }) => {
    assert.match((await project()).diagnostics.join(), /FAST: fixed_scan（割込みを許可する EI が無いため動きません）/);
    await command('step');
    await command('step');
    await checkDevices(read, 'signed_word', 'D', 100, [0]);
  });
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('IEC fixed scan and event programs passed: intervals, EI and DI, and both triggers follow the CPU manual, and GX3 files take them.');
