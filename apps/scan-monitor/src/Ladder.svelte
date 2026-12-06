<script>
  import { isDraftContact, ldContactKey } from './draft.js';
  import { guid } from './fc-replay.js';
  import DiagramDevicePicker from './DiagramDevicePicker.svelte';
  let { rung, points, rail = true, label = rung.title, draftSelection, onselect, traceCell, traceCells,
    highlight = [], canPickDevice, onpickdevice } = $props();
  const registers = edge => edge.monitor_points ?? edge.devices ?? edge.operands;
  const hasMultipleValues = $derived(!onselect && rung.edges.some(edge =>
    (traceCells ? edge.operands : registers(edge)).filter(Boolean).length > 1));
  const cellWidth = $derived(hasMultipleValues ? 148 : 80);
  const rowHeight = $derived(hasMultipleValues ? 76 : 59);
  const x = col => 18 + col * cellWidth;
  const y = row => 31 + row * rowHeight;
  const width = $derived(x(rung.width) + 19);
  const height = $derived(Math.max(3 + rowHeight, y(rung.height - 1) + rowHeight - 27));
  const grid = $derived.by(() => {
    const columns = new Map();
    for (const edge of rung.edges) {
      for (const [col, row] of edge.kind === 'vertical_wire' ? [edge.start, edge.end] : [edge.start]) {
        if (!columns.has(row)) columns.set(row, new Set());
        columns.get(row).add(col);
      }
    }
    const nextColumn = new Map();
    for (const [row, points] of columns) {
      const ordered = [...points].sort((a, b) => a - b);
      ordered.forEach((col, index) => nextColumn.set(col + ',' + row, ordered[index + 1] ?? rung.width));
    }
    const nodes = new Map();
    const contactEnds = new Map();
    for (const edge of rung.edges) {
      // As in the saved ladder reader, a contact reaches the next occupied
      // cell or vertical wire on its row, even across empty display columns.
      const end = edge.kind === 'contact'
        ? [nextColumn.get(edge.start.join(',')) ?? edge.end[0], edge.end[1]]
        : edge.end;
      if (edge.kind === 'contact') contactEnds.set(edge, end[0]);
      for (const [col, row] of [edge.start, end]) {
        const key = col + ',' + row;
        const previous = nodes.get(key);
        nodes.set(key, {col,row,count:(previous?.count ?? 0)+1});
      }
    }
    return { contactEnds, nodes, junctions: [...nodes.values()].filter(node => node.count >= 3) };
  });
  const tracedWires = $derived.by(() => {
    const wires = new Map();
    if (!traceCells) return wires;
    const startAt = new Map(rung.edges.filter(edge => edge.kind === 'horizontal_wire')
      .map(edge => [edge.start.join(','), edge]));
    for (const edge of rung.edges) {
      const power = traceCells.get(guid(rung.row_id) + '/' + edge.cell)?.rail;
      if (typeof power !== 'boolean') continue;
      const end = [grid.contactEnds.get(edge) ?? edge.end[0], edge.end[1]];
      let key = end.join(',');
      while (grid.nodes.get(key)?.count === 2) {
        const next = startAt.get(key);
        if (!next || next.end[0] <= next.start[0]) break;
        wires.set(next, power);
        key = next.end.join(',');
      }
    }
    return wires;
  });
  const real = new Intl.NumberFormat('en', { maximumSignificantDigits: 7, useGrouping: false });
  function reading(point) {
    const value = point?.value;
    if (value === true) return 'ON';
    if (value === false) return 'OFF';
    if (value == null) return point?.reason?.includes('indeterminate_value_used') ? '不定' : '—';
    if (point.type !== 'f32' && point.code !== 'Ar32') return String(value);
    if (Math.abs(value) >= 1e7 || (value !== 0 && Math.abs(value) < 0.001)) {
      return value.toExponential(6).replace(/\.?0+e/, 'e');
    }
    const decimal = real.format(value);
    return decimal.includes('.') ? decimal : decimal + '.0';
  }
  function shortLabel(value, limit = cellWidth - 8) {
    const widthOf = char => char.codePointAt(0) < 128 ? 7 : 12;
    const chars = Array.from(value);
    if (chars.reduce((total, char) => total + widthOf(char), 0) <= limit) return value;
    let width = 12;
    let text = '';
    for (const char of chars) {
      width += widthOf(char);
      if (width > limit) break;
      text += char;
    }
    return text + '…';
  }
</script>

<div class="diagram">
  <svg viewBox={'0 0 ' + width + ' ' + height}
    role={onselect || canPickDevice ? 'group' : 'img'} aria-label={label}
    style:--cell-width={cellWidth + 'px'} style:--row-height={rowHeight + 'px'} {width} {height}>
    {#if rail}<line class="rail" x1={x(0)} y1="8" x2={x(0)} y2={height - 7}/>{/if}
    {#each rung.edges as edge}
      {@const [sx, sy] = edge.start}
      {@const [ex, ey] = edge.end}
      {@const wireEnd = grid.contactEnds.get(edge) ?? ex}
      {@const middle = (x(sx) + x(ex)) / 2}
      {@const name = edge.operands[0]}
      {@const watch = edge.devices ? edge.devices[0] : name}
      {@const op = edge.operation.toUpperCase()}
      {@const ordinary = edge.kind === 'contact' && (op === 'A' || op === 'B')}
      {@const normallyClosed = ordinary && op === 'B'}
      {@const coil = edge.kind !== 'contact' && (edge.kind === 'coil' || ['C', 'OUT', 'OUTH'].includes(op))}
      {@const trace = traceCells?.get(guid(rung.row_id) + '/' + edge.cell)}
      {@const data = (traceCells ? edge.operands : registers(edge)).flatMap((operand, i) => {
        const device = registers(edge)[i];
        const name = edge.operands[i] || device;
        const write = trace?.write && (trace.target === name || trace.target === device ||
          (coil && i === 0 && trace.target?.startsWith('I{')));
        const read = edge.kind === 'contact' ? trace?.reads?.[i]?.reading : undefined;
        return operand ? [{ device, name, point: write ? trace.write : read ?? points.get(device) ??
          (traceCells && !device ? points.get(name) : undefined) }] : [];
      })}
      {@const value = (traceCells ? edge.operands[0] : registers(edge)[0]) ? data[0]?.point?.value : undefined}
      {@const power = trace?.rail ?? tracedWires.get(edge)}
      {@const symbolState = (coil || ordinary) && typeof value === 'boolean'
        ? (normallyClosed ? !value : value) : null}
      {@const instruction = !ordinary && !coil}
      {@const half = instruction ? 33 : 12}
      <g data-cell={edge.cell} data-kind={edge.kind} data-start={edge.start.join(',')} data-end={edge.end.join(',')}
          data-device={watch || undefined} data-route-reference={highlight.includes(watch) ? '' : undefined}
          data-trace-rail={power ?? undefined}
          class:trace-visited={Boolean(trace)} class:trace-on={power === true}
          class:trace-off={power === false}
          class:active={symbolState === true} class:fc-cell-selected={Boolean(traceCell && edge.cell === traceCell)}>
        {#if traceCell && edge.cell === traceCell}<rect class="reference-box" x={middle - 38} y={y(sy) - 26} width="76" height="51" rx="3"/>{/if}
        {#if highlight.includes(watch)}<rect class="reference-box" x={middle - 38} y={y(sy) - 26} width="76" height="51" rx="3"/>{/if}
        {#if !op && !name}
          <line class="trace-outgoing" x1={x(sx)} y1={y(sy)} x2={x(ex)} y2={y(ey)}/>
        {:else}
          <title>{[op, ...edge.operands, ...data.map(item =>
            item.name + ' = ' + (item.point?.reason ?? reading(item.point)) +
            (item.point?.type ? ' (' + item.point.type + ')' : '')),
            symbolState === null ? null : coil ? null : symbolState ? '接点閉' : '接点開'].filter(v => v != null).join(' · ')}</title>
          <line x1={x(sx)} y1={y(sy)} x2={middle - half} y2={y(sy)}/>
          <line class="trace-outgoing" x1={middle + half} y1={y(sy)} x2={x(wireEnd)} y2={y(ey)}/>
          {#if symbolState}<rect class="state-fill" x={middle - 16} y={y(sy) - 12} width="32" height="24" rx="3"/>{/if}
          {#if ordinary}
            <path class="symbol" d={'M' + (middle-12) + ' ' + (y(sy)-9) + 'v18 M' + (middle+12) + ' ' + (y(sy)-9) + 'v18'}/>
            {#if normallyClosed}<line class="symbol" x1={middle-12} y1={y(sy)+10} x2={middle+12} y2={y(sy)-10}/>{/if}
          {:else if coil}
            <path class="symbol" d={'M' + (middle-6) + ' ' + (y(sy)-9) + 'q-12 9 0 18 M' + (middle+6) + ' ' + (y(sy)-9) + 'q12 9 0 18'}/>
            {#if op === 'OUTH'}<text class="operation coil-mark" x={middle} y={y(sy)+4}>H</text>{/if}
          {:else}
            <rect class="instruction" x={middle-half} y={y(sy)-10} width={half * 2} height="20" rx="2"/>
            <text class="operation" x={middle} y={y(sy)+4}>{shortLabel(op, half * 2 - 6)}</text>
          {/if}
          {#if name}
            <text class="operand" x={middle} y={y(sy)-15}>{shortLabel(edge.operands.join(' '))}</text>
          {/if}
          {#if !onselect}
            {#each data.slice(0, 2) as item, i}
              {@const text = reading(item.point)}
              <text class="value" class:numeric={typeof item.point?.value === 'number'} data-readout={item.device}
                x={middle} y={y(sy) + 22 + i * 14}>
                {data.length > 1 ? shortLabel(item.name + ' = ' + text) : text}
              </text>
            {/each}
          {/if}
          {#if onselect && isDraftContact(edge)}
            {@const key = ldContactKey(rung, edge)}
            <rect class="edit-hit" class:chosen={draftSelection === key} role="button" tabindex="0"
              aria-pressed={draftSelection === key} aria-label={'接点を選択 ' + name + ' ' + edge.cell}
              x={middle - 38} y={y(sy) - 26} width="76" height="44" rx="3"
              onclick={() => onselect(key)} onkeydown={event => {
                if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onselect(key); }
              }}/>
          {:else if data.length === 1 && canPickDevice?.(data[0].device)}
            <DiagramDevicePicker device={data[0].device} x={middle - 37} y={y(sy) - 26}
              width={74} height={53} onpick={onpickdevice}/>
          {:else}
            {#each data.slice(0, 2) as item, i}
              {#if canPickDevice?.(item.device)}
                <DiagramDevicePicker device={item.device} x={x(sx) + 2} y={y(sy) + 11 + i * 14}
                  width={x(ex) - x(sx) - 4} height={14} onpick={onpickdevice}/>
              {/if}
            {/each}
          {/if}
        {/if}
      </g>
    {/each}
    {#each grid.junctions as node}
      <circle cx={x(node.col)} cy={y(node.row)} r="3"/>
    {/each}
  </svg>
</div>

<style>
  .diagram {overflow-x:auto;background:var(--scan-canvas)}
  svg {display:block;max-width:none;color:var(--scan-wire);
    background:linear-gradient(to right,var(--scan-grid) 1px,transparent 1px) 18px 0 / var(--cell-width) var(--row-height)}
  line,path,rect {stroke:var(--scan-wire);stroke-width:1.6;fill:none}
  circle {fill:currentColor}
  .rail {stroke-width:3}
  .active {color:var(--scan-live)}
  .state-fill {fill:var(--scan-live);stroke:none}
  .active .symbol {stroke:var(--scan-canvas);stroke-width:2.3}
  .trace-visited:not(.active) .symbol {stroke:var(--banto-primary)}
  .trace-on .trace-outgoing {stroke:var(--scan-live);stroke-width:3}
  .trace-off .trace-outgoing {stroke-dasharray:3 3}
  .instruction {fill:var(--banto-surface-subtle)}
  text {fill:var(--banto-text);text-anchor:middle;font:600 12px ui-monospace,monospace}
  .operand {paint-order:stroke;stroke:var(--scan-canvas);stroke-width:3px;stroke-linejoin:round}
  .value,.operation {fill:currentColor;font-size:10px}
  .numeric {fill:var(--banto-primary);font-size:11px;paint-order:stroke;stroke:var(--scan-canvas);stroke-width:3px}
  .active .coil-mark {fill:var(--scan-canvas)}
  .edit-hit {fill:transparent;stroke:transparent;cursor:pointer}
  .edit-hit.chosen,.edit-hit:hover,.edit-hit:focus-visible {stroke:var(--banto-primary)}
  .reference-box {fill:var(--banto-primary-tint);stroke:var(--banto-primary)}
</style>
