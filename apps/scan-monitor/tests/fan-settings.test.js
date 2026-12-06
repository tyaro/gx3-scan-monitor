import assert from 'node:assert/strict';
import test from 'node:test';
import { fanDefinition, fanDevice } from '../src/fan-settings.js';

test('the same device is normalized for diagram picks and typed assignments', () => {
  assert.equal(fanDevice('command', ' y0f '), 'YF');
  assert.equal(fanDevice('feedback', 'x004f'), 'X4F');
  assert.equal(fanDevice('feedback', 'M1'), null);
  assert.equal(fanDevice('command', 'D1:E'), null);
  assert.equal(fanDevice('command', 'M4294967296'), null);
  assert.deepEqual(fanDefinition({command:'y0f', feedback:'x004f', running:'', delay_ms:0}),
    {version:1, command:'YF', feedback:'X4F', delay_ms:0});
});

test('fan export rejects overlapping observations and partial delay values', () => {
  const draft = {command:'M10', feedback:'X1', running:'M010', delay_ms:400};
  assert.throws(() => fanDefinition(draft), /別の番地/);
  assert.throws(() => fanDefinition({...draft, running:'M20', delay_ms:0.5}), /整数/);
});

test('analog bindings require REAL and reject overlapping word pairs', () => {
  const draft = {command:'Y0', feedback:'X1', delay_ms:400, analog_enabled:true,
    speed_command:'D100:E', frequency:'d0102:e', current:'W30:E', rated_hz:60,
    rated_amps:12, ramp_hz_per_sec:25};
  assert.equal(fanDefinition(draft).analog.frequency, 'D102:E');
  assert.equal(fanDevice('frequency', 'D102'), null);
  assert.throws(() => fanDefinition({...draft, current:'D103:E'}), /重複/);
  assert.throws(() => fanDefinition({...draft, rated_hz:0}), /有限値/);
});
