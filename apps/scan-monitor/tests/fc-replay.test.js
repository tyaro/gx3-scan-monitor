import assert from 'node:assert/strict';
import test from 'node:test';
import { diagramValue, fbdPinReplay, observedWires, replayAt, targetName } from '../src/fc-replay.js';

const definition = { table: '10', names: { 1: 'Input' } };
const bool = value => ({ code: 'Abl', value });

test('ladder replay shows only observations up to the selected event in one call', () => {
  const contact = { language: 'LD', body: 'main', row: '_GUID/AbC', cell: '0,0', operation: '接点' };
  const coil = { ...contact, cell: '1,0', operation: 'コイル' };
  const readContact = value => ({ kind: 'circuit_step', circuit: contact, rail: value,
    reads: [{ target: '_lid/10/1', reading: bool(value) }] });
  const writeCoil = value => ({ kind: 'write', circuit: coil, target: 'M1', after: bool(value) });
  const call = { inputs: [{ row: 1, ...bool(false) }],
    events: [readContact(false), writeCoil(false), readContact(true), writeCoil(true)] };
  const later = replayAt(call, 3, definition, coil);
  const earlier = replayAt(call, 0, definition, contact);
  const nextCall = replayAt({ inputs: [], events: [readContact(true)] }, 0, definition, contact);
  assert.equal(later.values.get('M1').value, true);
  assert.equal(later.cells.get('abc/0,0').rail, true);
  assert.equal(earlier.values.get('Input').value, false);
  assert.equal(earlier.cells.get('abc/0,0').rail, false);
  assert.equal(earlier.values.has('M1'), false);
  assert.equal(nextCall.values.has('M1'), false);
});

test('FBD replay separates sheets and only matches a uniquely identified wire', () => {
  const move = { language: 'FBD', sheet: 1, position: 3, operation: 'MOV' };
  const reading = { code: 'A16s', value: -7 };
  const member = 'I{b=l{id=_lid/10/1}:m=l{id=_lid/20/3}}';
  const call = { inputs: [], events: [
    { kind: 'write', circuit: { ...move, sheet: 2 }, target: '一時値 1', after: reading },
    { kind: 'write', circuit: move, target: 'D2', after: reading,
      reads: [{ target: member, reading }], transfer: [member, 'D2'] },
  ] };
  const replay = replayAt(call, 1, definition, move,
    { [member.replace(':m=l{id=', ':m=pl{id=')]: 'Input.Field' });
  assert.equal(replay.values.has('一時値 1'), false);
  assert.equal(diagramValue(replay.values, 'D2').value, -7);
  assert.equal(replay.values.get('Input.Field').value, -7);
  replay.values.set('D2:D', { code: 'A32s', value: 65529 });
  assert.equal(diagramValue(replay.values, 'D2'), undefined);

  const nodes = [{ local_id: 'i', expression: 'Input.Field' }, { local_id: 'o', device: 'D2' }];
  const direct = { source_id: 'i', target_id: 'o' };
  assert.deepEqual([...observedWires([direct], nodes, replay.transfers)], [direct]);
  assert.equal(observedWires([direct, { ...direct }], nodes, replay.transfers).size, 0);
  assert.equal(observedWires([{ ...direct, source_resolved: false }], nodes, replay.transfers).size, 0);
});

test('FBD replay visits comparison and AND pins in execution order and highlights consumed wires', () => {
  const graph = [
    { node: 10, result: 5, store: 6, output: 'EQ', sinks: [],
      inputs: [{ pin: 'IN1', position: 5, operand: 0 }, { pin: 'IN2', position: 5, operand: 1 }] },
    { node: 11, result: 8, store: 9, output: 'AND', sinks: [[9, 12]],
      inputs: [{ pin: 'IN1', position: 7, operand: 0 }, { pin: 'IN2', position: 8, operand: 0, inverted: true }] },
  ];
  const wire = (source_id, source_formal, target_id, target_formal, negated = false) =>
    ({ source_id, source_formal, target_id, target_formal, negated, points: [[0, 0], [1, 1]] });
  const fromWord = wire('1', '', '10', 'IN1');
  const toAnd = wire('10', 'EQ', '11', 'IN1');
  const negated = wire('2', '', '11', 'IN2', true);
  const toOutput = wire('11', 'AND', '12', '');
  const unconsumed = wire('10', 'EQ', '13', 'IN1');
  const wires = [fromWord, toAnd, negated, toOutput, unconsumed];
  const step = (position, rail, ...readings) => ({ circuit: { position },
    kind: 'circuit_step', rail, reads: readings.map(reading => ({ reading })) });
  const word = { code: 'A16s', value: -7 };
  const steps = [
    step(5, true, word, word), { circuit: { position: 6 }, kind: 'write', after: bool(true) },
    step(7, true, bool(true)), step(8, false, bool(true)),
    { circuit: { position: 9 }, kind: 'write', after: bool(false) },
    step(7, false, bool(false)),
  ];
  const compared = fbdPinReplay(steps.slice(0, 1), graph, wires);
  assert.equal(compared.value('10', 'In', 'IN2').value, -7);
  assert.equal(compared.value('10', 'Out', 'EQ').value, true);
  assert.equal(compared.observed.get(fromWord).value, -7);
  assert.equal(compared.observed.has(toAnd), false);

  const firstAndPin = fbdPinReplay(steps.slice(0, 3), graph, wires);
  assert.equal(firstAndPin.selectedNode, '11');
  assert.equal(firstAndPin.observed.get(toAnd).value, true);
  assert.equal(firstAndPin.value('11', 'In', 'IN2'), undefined);
  assert.equal(firstAndPin.value('11', 'Out', 'AND'), undefined);

  const finished = fbdPinReplay(steps.slice(0, 5), graph, wires);
  assert.equal(finished.value('11', 'In', 'IN2').value, false);
  assert.equal(finished.observed.get(negated).value, true);
  assert.equal(finished.value('11', 'Out', 'AND').value, false);
  assert.equal(finished.observed.get(toOutput).value, false);
  assert.equal(finished.observed.has(unconsumed), false);

  const repeated = fbdPinReplay(steps, graph, wires);
  assert.equal(repeated.value('11', 'In', 'IN1').value, false);
  assert.equal(repeated.value('11', 'In', 'IN2'), undefined);
  assert.equal(repeated.value('11', 'Out', 'AND'), undefined);
  assert.equal(repeated.observed.has(toOutput), false);
});

test('function-frame pins use successful writes and the return value recorded by FUNCALL', () => {
  const graph = [{ node: 4, result: 9, result_on_write: true, store: 11, output: 'LT', sinks: [],
    inputs: [{ pin: 'IN1', position: 5, operand: 0 }, { pin: 'IN2', position: 7, operand: 0 }] }];
  const write = (position, after) => ({ circuit: { position }, kind: 'write', after });
  const condition = (position, rail) => ({ circuit: { position }, kind: 'circuit_step', rail });
  const steps = [
    write(5, {code:'A16', value:8}), condition(5, true),
    write(7, {code:'A16', value:3}), condition(7, true),
    write(9, bool(false)), condition(9, true),
  ];
  const partial = fbdPinReplay(steps.slice(0, 4), graph, []);
  assert.equal(partial.value('4', 'In', 'IN1').value, 8);
  assert.equal(partial.value('4', 'In', 'IN2').value, 3);
  assert.equal(partial.value('4', 'Out', 'LT'), undefined);
  const called = fbdPinReplay(steps, graph, []);
  assert.equal(called.selectedNode, '4');
  assert.equal(called.value('4', 'Out', 'LT').value, false);
});

test('repeated calls at one FBD block keep distinct child records and observed pins', () => {
  const graph = [{ node: 4, result: 9, result_on_write: true, store: 9, output: '', invocation: true,
    inputs: [{ pin: 'IN', position: 5, operand: 0 }],
    sinks: [], ports: [{ pin: 'Q', position: 11, sink: 8, row: 2 }] }];
  const wire = (source_id, source_formal, target_id, target_formal) =>
    ({ source_id, source_formal, target_id, target_formal, points: [[0, 0], [2, 2]] });
  const input = wire('1', '', '4', 'IN');
  const output = wire('4', 'Q', '8', '');
  const write = (position, value) => ({ circuit: { position }, kind: 'write', after: bool(value) });
  const invoke = call => ({ circuit: { position: 9 }, kind: 'invocation', call });
  const first = [write(5, true), invoke(24), write(11, true)];
  const invoked = fbdPinReplay(first.slice(0, 2), graph, [input, output],
    [{ id: 24, exit: [{ row: 2, ...bool(true) }] }]);
  assert.equal(invoked.value('4', 'Out', 'Q').value, true);
  assert.equal(invoked.observed.has(output), false);
  const second = [...first, write(5, false)];
  assert.equal(fbdPinReplay(first, graph, [input, output]).invocations.get('4'), 24);
  const entering = fbdPinReplay(second, graph, [input, output]);
  assert.equal(entering.invocations.has('4'), false);
  assert.equal(entering.observed.has(output), false);
  assert.equal(entering.value(4, 'Out', 'Q'), undefined);
  const finished = fbdPinReplay([...second, invoke(25), write(11, false)], graph, [input, output]);
  assert.equal(finished.invocations.get('4'), 25);
  assert.equal(finished.value(4, 'In', 'IN').value, false);
  assert.equal(finished.observed.get(output).value, false);
});

test('a written element shows the name of the label and marks the member of its structure', () => {
  const name = row => ({ 2: 'Items', 3: 'Marks' })[row];
  assert.equal(targetName('_lid/10/3[1]', '10', name), 'Marks[1]');
  assert.equal(targetName('_lid/10/2[1]._lid/20/6[0]', '10', name), 'Items[1].メンバー（宣言行 6）[0]');
  assert.equal(targetName('_lid/30/2', '10', name), '_lid/30/2');
  assert.equal(targetName(undefined, '10', name), undefined);
});
