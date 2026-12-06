<script>
  import { diagramValue, fbdPinReplay, observedWires } from './fc-replay.js';
  import DiagramDevicePicker from './DiagramDevicePicker.svelte';
  let { sheet, points, draftSelection, onselect, onopencall, traceTarget, replay, nestedCalls,
    highlight = [], canPickDevice, onpickdevice } = $props();
  const scale = 14;
  const x = value => value * scale;
  const y = value => value * scale;
  const number = new Intl.NumberFormat('ja-JP', {maximumSignificantDigits: 8, useGrouping: false});
  function valueText(point) {
    if (point?.value === true) return 'ON';
    if (point?.value === false) return 'OFF';
    if (typeof point?.value === 'number') {
      if (['Ar32', 'Ar64'].includes(point.code) && Number.isInteger(point.value) && Math.abs(point.value) < 1e21) {
        return point.value.toFixed(1);
      }
      return number.format(point.value);
    }
    if (point?.reason === 'temp_unwritten' || point?.reason?.includes('function_local_unset')) return '未代入';
    return point?.reason ? '不定' : '—';
  }
  const nodes = $derived(new Map(sheet.nodes.map(node => [node.local_id, node])));
  const placed = $derived(sheet.nodes.filter(node => node.position && node.size));
  const traceWires = $derived(replay ? observedWires(sheet.wires.filter(wire => wire.points.length >= 2),
    placed, replay.transfers) : new Set());
  const blockTrace = $derived(replay && sheet.trace_logic?.length
    ? fbdPinReplay(replay.steps, sheet.trace_logic, sheet.wires, nestedCalls) : null);
  const current = $derived(replay?.event.circuit && replay.cells.get(replay.event.circuit.position));
  const traceNode = $derived.by(() => {
    if (blockTrace?.selectedNode) return blockTrace.selectedNode;
    const target = current?.target ?? traceTarget;
    if (!target) return undefined;
    const outputs = placed.filter(node => ['outVariable', 'inOutVariable', 'coil'].includes(node.node_kind) &&
      (node.device === target || node.expression === target));
    return outputs.length === 1 ? outputs[0].local_id : undefined;
  });
  const selectedBlock = $derived(blockTrace?.selectedNode ? nodes.get(blockTrace.selectedNode) : null);
  const bounds = $derived.by(() => {
    let left = Infinity, top = Infinity, right = -Infinity, bottom = -Infinity;
    function include(px, py) {
      left = Math.min(left, px); top = Math.min(top, py);
      right = Math.max(right, px); bottom = Math.max(bottom, py);
    }
    for (const node of placed) {
      const [px, py] = node.position;
      include(px, py - (node.instance_name ? 2 : 0));
      include(px + node.size[0], py + node.size[1]);
    }
    for (const wire of sheet.wires) for (const [px, py] of wire.points) include(px, py);
    if (!Number.isFinite(left)) return [0, 0, 0, 0];
    return [x(left) - 24, y(top) - 18, x(right - left) + 48, y(bottom - top) + 36];
  });

  function terminal(id, formal) {
    const node = nodes.get(id);
    return [node?.expression || node?.instance_name || node?.type_name || id, formal].filter(Boolean).join('.');
  }

  function openCall(node) {
    const id = blockTrace?.invocations.get(node.local_id);
    const values = id == null ? [] : node.pins.flatMap(pin => {
      const reading = blockTrace.value(node.local_id, pin.direction, pin.name);
      return reading ? [{ ...pin, reading }] : [];
    });
    onopencall(node.callee_sheet, id, values);
  }

  function prefix(text, max) {
    const chars = [...text];
    return chars.length > max ? chars.slice(0, max - 1).join('') + '…' : text;
  }
</script>

{#if bounds[2]}
  <div class="diagram">
    {#if replay?.event.circuit}
      <div class="diagram-trace" aria-label="選択位置のFBD記録">
        <b>MIL {replay.event.circuit.position} · {replay.event.circuit.operation}</b>
        {#if typeof current?.rail === 'boolean'}<span>条件 {current.rail ? 'ON' : 'OFF'}</span>{/if}
        {#if replay.event.kind === 'write'}
          <span>{current?.target ?? traceTarget ?? '書込み'} {valueText(replay.event.before)} → {valueText(replay.event.after)}</span>
        {:else if current?.write}
          <span>{current.target ?? '書込み'} = {valueText(current.write)}</span>
        {/if}
        {#each current?.reads ?? [] as read}
          {#if read.target}<span>{read.target} = {valueText(read.reading)}</span>{/if}
        {/each}
        {#if selectedBlock}
          <span class="block-summary" aria-label="選択ブロックのピン">
            <strong>{selectedBlock.type_name}</strong>
            {#each selectedBlock.pins as pin}
              {@const value = blockTrace.value(selectedBlock.local_id, pin.direction, pin.name)}
              {#if value}<span>{pin.name} = {valueText(value)}</span>{/if}
            {/each}
          </span>
        {/if}
        {#if !traceWires.size && !blockTrace?.observed.size}<span>表示できる結線の記録なし</span>{/if}
      </div>
    {/if}
    <svg viewBox={bounds.join(' ')} width={bounds[2]} height={bounds[3]}
        role={onselect || onopencall || canPickDevice ? 'group' : 'img'} aria-label={sheet.title}>
      {#each sheet.wires as wire}
        {#if wire.points.length >= 2}
          {@const recorded = blockTrace?.observed.get(wire)}
          <polyline class:unresolved={wire.source_resolved === false} class:trace-wire={traceWires.has(wire) || Boolean(recorded)}
            data-source-id={wire.source_id} data-source-formal={wire.source_formal}
            data-target-id={wire.target_id} data-target-formal={wire.target_formal}
            data-wire-value={recorded ? valueText(recorded) : undefined}
            points={wire.points.map(([px, py]) => x(px) + ',' + y(py)).join(' ')}>
            <title>{terminal(wire.source_id, wire.source_formal)} → {terminal(wire.target_id, wire.target_formal)}
              {recorded ? ' · ' + valueText(recorded) : ''}</title>
          </polyline>
        {/if}
      {/each}
      {#each placed as node (node.local_id)}
        {@const [px, py] = node.position}
        {@const width = x(node.size[0])}
        {@const height = y(node.size[1])}
        {@const block = node.node_kind === 'block'}
        {@const calleeKind = node.instance_name ? 'FB' : 'FC'}
        {@const device = node.device || node.expression}
        {@const point = replay ? diagramValue(points, device) : points.get(device)}
        {@const name = node.expression || node.type_name || node.node_kind}
        {@const showValue = !block && !onselect && (node.device || point)}
        <g transform={'translate(' + x(px) + ' ' + y(py) + ')'} class:block class:on={point?.value === true} class:reference={highlight.includes(node.device)}
            class:fc-cell-selected={node.local_id === traceNode}
            data-node={node.local_id} data-device={node.device || undefined}
            data-invocation={blockTrace?.invocations.get(node.local_id)}
            data-route-reference={highlight.includes(node.device) ? '' : undefined}>
          <title>{[name, node.instance_name, point?.reason ?? (point ? valueText(point) : '')].filter(Boolean).join(' · ')}</title>
          {#if node.instance_name}<text class="instance" x="0" y="-8">{node.instance_name}</text>{/if}
          <rect width={width} height={height} rx={block ? 3 : 5}/>
          <text class="name" x={width / 2} y={block ? 17 : (showValue ? height * .38 : height / 2 + 4)}>
            {prefix(name, Math.max(3, Math.floor((width - 12) / 8)))}
          </text>
          {#if showValue}
            <text class="value" x={width / 2} y={height * .73}>{valueText(point)}</text>
          {/if}
          {#each node.pins.filter(pin => pin.position) as pin}
            {@const input = pin.direction === 'In'}
            {@const [portX, portY] = pin.position}
            {@const recorded = blockTrace?.value(node.local_id, pin.direction, pin.name)}
            {@const value = recorded ? valueText(recorded) : undefined}
            <g class="pin" class:trace-pin={Boolean(recorded)} data-pin={pin.name} data-direction={pin.direction}
                data-type={pin.data_type || undefined} data-pin-value={value}>
              <title>{pin.name}{pin.data_type ? ' · ' + pin.data_type : ''}{value ? ' · ' + value : ''}</title>
              <circle cx={x(portX)} cy={y(portY)} r="3"/>
              <text x={x(portX) + (input ? 7 : -7)} y={y(portY) + 4}
                text-anchor={input ? 'start' : 'end'}>{pin.name}{pin.data_type ? ' · ' + pin.data_type : ''}</text>
              {#if recorded}
                <text class="pin-value" x={x(portX) + (input ? 7 : -7)} y={y(portY) + 16}
                  text-anchor={input ? 'start' : 'end'}>{prefix(value, Math.max(3, Math.floor((width / 2 - 9) / 7)))}</text>
              {/if}
            </g>
          {/each}
          {#if onselect && node.node_kind === 'outVariable'}
            <rect class="edit-hit" class:chosen={draftSelection === node.local_id} role="button" tabindex="0"
              aria-pressed={draftSelection === node.local_id} aria-label={'出力変数を選択 ' + node.expression}
              {width} {height} rx="4" onclick={() => onselect(node.local_id)} onkeydown={event => {
                if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onselect(node.local_id); }
              }}/>
          {/if}
          {#if onopencall && node.callee_sheet}
            <rect class="open-hit" role="button" tabindex="0" aria-label={calleeKind + '本体を開く ' + name}
              {width} {height} rx="3" ondblclick={() => openCall(node)}
              onclick={event => { if (event.detail === 0) openCall(node); }}
              onkeydown={event => {
                if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); openCall(node); }
              }}>
              <title>{name} · {blockTrace?.invocations.has(node.local_id)
                ? 'ダブルクリックでこの呼出しの実行順を開く' : 'ダブルクリックで' + calleeKind + '本体を開く'}</title>
            </rect>
          {:else if !block && canPickDevice?.(device)}
            <DiagramDevicePicker {device} {width} {height} onpick={onpickdevice}/>
          {/if}
        </g>
      {/each}
    </svg>
  </div>
{:else}
  <p>このシートに表示できるFBD要素がありません。</p>
{/if}

<style>
  .diagram {overflow:auto;border:1px solid var(--banto-border);border-radius:6px;margin:0 0 20px;
    background-color:var(--scan-canvas);
    background-image:linear-gradient(to right,var(--scan-grid) 1px,transparent 1px),
      linear-gradient(to bottom,var(--scan-grid) 1px,transparent 1px);background-size:14px 14px}
  svg {display:block;max-width:none;color:var(--scan-wire)}
  polyline {fill:none;stroke:currentColor;stroke-width:2;stroke-linejoin:round}
  polyline.unresolved {stroke-dasharray:4 3}
  polyline.trace-wire {stroke:var(--scan-live);stroke-width:4}
  .diagram-trace {position:sticky;left:0;display:flex;gap:6px 14px;flex-wrap:wrap;padding:6px 10px;
    background:var(--banto-primary-tint);font-size:12px}
  .block-summary {display:inline-flex;flex-wrap:wrap;gap:4px 10px;font-variant-numeric:tabular-nums}
  rect {fill:var(--scan-canvas);stroke:var(--scan-wire);stroke-width:1.5}
  .block rect {fill:var(--scan-component);stroke:var(--scan-component-outline)}
  .on rect {fill:var(--scan-live-fill);stroke:var(--scan-live);stroke-width:2}
  text {fill:var(--banto-text);font:12px ui-monospace,monospace}
  .name,.value {text-anchor:middle;font-weight:650}
  .instance,.pin text {fill:var(--banto-text-muted);font-size:11px}
  .pin circle {fill:var(--scan-wire)}
  .trace-pin circle {fill:var(--scan-live)}
  .pin .pin-value {fill:var(--banto-primary);font-weight:700;paint-order:stroke;
    stroke:var(--scan-component);stroke-width:3px;stroke-linejoin:round}
  .on .value {fill:var(--scan-live)}
  .reference rect {fill:var(--banto-primary-tint);stroke:var(--banto-primary);stroke-width:2}
  .fc-cell-selected > rect {stroke:var(--banto-primary);stroke-width:3}
  .edit-hit {fill:transparent;stroke:transparent;cursor:pointer}
  .edit-hit.chosen,.edit-hit:hover,.edit-hit:focus-visible {stroke:var(--banto-primary);stroke-width:2}
  g.block .open-hit {fill:transparent;stroke:transparent;cursor:pointer}
  g.block .open-hit:hover,g.block .open-hit:focus-visible {stroke:var(--banto-primary);stroke-width:2}
</style>
