const suffixes = { A16s: ':S', A32: ':UD', A32u: ':UD', A32s: ':D', Ar32: ':E' };
const typedSuffixes = [...new Set(Object.values(suffixes))];
export const guid = id => id?.replace(/^_guid\//i, '').toLowerCase();

export function diagramValue(points, name) {
  const exact = points.get(name);
  if (exact || !/^[A-Z]+[0-9A-F]+$/.test(name)) return exact;
  const typed = typedSuffixes.map(suffix => points.get(name + suffix)).filter(Boolean);
  return typed.length === 1 ? typed[0] : undefined;
}

export function replayAt(call, index, definition, circuit, aliases = {}) {
  const values = new Map();
  const cells = new Map();
  const transfers = [];
  const steps = [];
  const selected = call.events[index];
  const normalize = target => {
    if (!target) return target;
    const staticLabel = target.replace(/^l\{id=(_lid\/[^{}]+)\}$/, '$1').replaceAll(':m=l{id=', ':m=pl{id=');
    if (Object.hasOwn(aliases, staticLabel)) return aliases[staticLabel];
    return staticLabel.replace(/^_lid\/(\d+)\/(-?\d+)(?=$|[.\[])/, (raw, table, row) =>
      table === definition.table ? (definition.names?.[row] ?? raw) : raw);
  };
  function remember(target, reading) {
    if (!target || !reading) return;
    const alias = normalize(target);
    const value = { ...reading, type: reading.code === 'Ar32' ? 'f32' : reading.code };
    const suffix = suffixes[reading.code];
    // Keep typed word interpretations apart, even if the same base was read twice.
    const key = suffix && /^[A-Z]+[0-9A-F]+$/.test(alias) ? alias + suffix : alias;
    values.set(key, value);
    if (key === alias || !/^[A-Z]+[0-9A-F]+$/.test(target)) values.set(alias, value);
  }
  for (const input of call.inputs) {
    if (definition.table) remember('_lid/' + definition.table + '/' + input.row, input);
  }
  for (const event of call.events.slice(0, index + 1)) {
    const at = event.circuit;
    if (!at) continue;
    const sameDrawing = at.language === circuit.language && (at.language === 'LD'
      ? at.body === circuit.body : at.sheet === circuit.sheet);
    const reads = event.reads ?? [];
    for (const {target, reading} of reads) {
      if (sameDrawing || !target?.startsWith('一時値 ')) remember(target, reading);
    }
    if (event.kind === 'write' && (sameDrawing || !event.target?.startsWith('一時値 '))) {
      remember(event.target, event.after);
    }
    if (!sameDrawing) continue;
    if (at.language === 'FBD') steps.push(event);
    const key = at.language === 'LD' ? guid(at.row) + '/' + at.cell : at.position;
    if (event.kind === 'circuit_step') {
      const previous = cells.get(key);
      if (at.language !== 'LD' || at.operation !== '分岐・合流') {
        cells.set(key, { ...previous, rail: event.rail, reads: reads.map(read => ({ ...read, target: normalize(read.target) })), operation: at.operation });
      }
    } else if (event.kind === 'write') {
      cells.set(key, { reads: reads.map(read => ({ ...read, target: normalize(read.target) })),
        write: event.after, target: normalize(event.target), operation: at.operation });
    }
    if (event.transfer) {
      const [from, to] = event.transfer.map(normalize);
      transfers.push({ from, to });
    }
  }
  return { values, cells, transfers, steps, event: selected, index };
}

/** The label written by an event, with the names of the function's own labels. */
export function targetName(target, table, name) {
  return target?.replace(/_lid\/(\d+)\/(-?\d+)/g, (reference, owner, row, at) =>
    owner === table ? name(row) : target[at - 1] === '.' ? 'メンバー（宣言行 ' + row + '）' : reference);
}

const pinName = value => value?.toUpperCase();
const pinKey = (node, direction, pin) => JSON.stringify([String(node), direction, pinName(pin)]);
const invertedReading = (reading, invert) => invert && typeof reading.value === 'boolean'
  ? { ...reading, value: !reading.value } : reading;

export function fbdPinReplay(steps, blocks, wires, nested = []) {
  const pins = new Map();
  const observed = new Map();
  const invocations = new Map();
  const calls = new Map(nested.map(call => [call.id, call]));
  const byPosition = new Map();
  const byNode = new Map();
  const resolved = wires.filter(wire => wire.source_resolved !== false && wire.points.length >= 2);
  const at = position => {
    if (!byPosition.has(position)) byPosition.set(position, { reads: [], sinks: [] });
    return byPosition.get(position);
  };
  const unique = predicate => {
    const candidates = resolved.filter(predicate);
    return candidates.length === 1 ? candidates[0] : undefined;
  };
  for (const block of blocks) {
    const node = String(block.node);
    const output = pinKey(node, 'Out', block.output);
    const inputs = [];
    const related = resolved.filter(wire => wire.source_id === node || wire.target_id === node);
    const outputs = [output, ...(block.ports ?? []).map(port => pinKey(node, 'Out', port.pin))];
    byNode.set(node, { inputs, outputs, related });
    block.inputs.forEach((input, index) => {
      const key = pinKey(node, 'In', input.pin);
      inputs.push(key);
      const wire = unique(wire => wire.target_id === node && pinName(wire.target_formal) === pinName(input.pin));
      at(input.position).reads.push({ ...input, node, key, wire, first: index === 0,
        fromWrite: block.result_on_write });
    });
    const activate = at(block.result);
    if (block.invocation) activate.invocation = { node, noInputs: !inputs.length, ports: block.ports ?? [] };
    else activate.result = { node, output, fromWrite: block.result_on_write };
    at(block.store).store = node;
    for (const [position, target] of block.sinks) {
      const wire = unique(wire => wire.source_id === node && wire.target_id === String(target) &&
        pinName(wire.source_formal) === pinName(block.output));
      if (wire) at(position).sinks.push({ node, wire });
    }
    for (const port of block.ports ?? []) {
      const wire = port.sink == null ? undefined : unique(wire => wire.source_id === node &&
        wire.target_id === String(port.sink) && pinName(wire.source_formal) === pinName(port.pin));
      at(port.position).sinks.push({ node, wire, key: pinKey(node, 'Out', port.pin) });
    }
  }

  function reset(node) {
    const block = byNode.get(node);
    for (const key of [...block.inputs, ...block.outputs]) pins.delete(key);
    for (const wire of block.related) observed.delete(wire);
    invocations.delete(node);
  }
  let selectedNode;
  for (const event of steps) {
    selectedNode = undefined;
    const location = byPosition.get(event.circuit.position);
    if (!location) continue;
    const written = event.kind === 'write';
    selectedNode = location.store;
    if (location.invocation) {
      const {node, noInputs, ports} = location.invocation;
      selectedNode = node;
      if (event.kind === 'invocation') {
        if (noInputs) reset(node);
        invocations.set(node, event.call);
        const exit = calls.get(event.call)?.exit;
        for (const port of ports) {
          const value = port.row == null ? undefined : exit?.find(reading => reading.row === port.row);
          if (value) pins.set(pinKey(node, 'Out', port.pin), value);
        }
      }
    }
    for (const read of location.reads) {
      selectedNode = read.node;
      if (written !== Boolean(read.fromWrite)) continue;
      if (read.first) reset(read.node);
      const value = written ? event.after : event.reads?.[read.operand]?.reading;
      if (!value) continue;
      const input = invertedReading(value, read.inverted);
      pins.set(read.key, input);
      if (read.wire) observed.set(read.wire, invertedReading(input, read.wire.negated));
    }
    if (location.result) {
      const {node, output, fromWrite} = location.result;
      selectedNode = node;
      if (written && fromWrite && event.after) pins.set(output, event.after);
      if (!written && !fromWrite && event.status !== 'error' && typeof event.rail === 'boolean') {
        pins.set(output, {code: 'Abl', value: event.rail});
      }
    }
    if (written) {
      for (const sink of location.sinks) {
        selectedNode = sink.node;
        if (sink.key) pins.set(sink.key, event.after);
        if (sink.wire) observed.set(sink.wire, event.after);
      }
    }
  }
  return { selectedNode, observed, invocations, value: (node, direction, pin) => pins.get(pinKey(node, direction, pin)) };
}

export function observedWires(wires, nodes, transfers) {
  const byId = new Map(nodes.map(node => [node.local_id, node]));
  const canonical = name => name?.trim().toUpperCase();
  const matches = (node, name) => node &&
    [node.device, node.expression].some(value => canonical(value) === name);
  const observed = new Set();
  for (const transfer of transfers) {
    const from = canonical(transfer.from);
    const to = canonical(transfer.to);
    if (!from || !to || from === to) continue;
    const direct = wires.filter(wire => wire.source_resolved !== false &&
      matches(byId.get(wire.source_id), from) && matches(byId.get(wire.target_id), to));
    if (direct.length === 1) observed.add(direct[0]);
  }
  return observed;
}
