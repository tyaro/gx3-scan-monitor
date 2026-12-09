<script>
  import Ladder from './Ladder.svelte';
  import { guid } from './fc-replay.js';
  let { sheet, points, draftSelection, onselect, onopencall, traceLocation, replay, highlight = [],
    canPickDevice, onpickdevice, addressRow } = $props();
  const reading = value => value === true ? 'ON' : value === false ? 'OFF' : value ?? '—';
  const recorded = point => point?.reason?.includes('function_local_unset') ? '未代入' :
    point?.reason?.includes('indeterminate_value_used') ? '不定' : reading(point?.value);
</script>

{#if !onselect}<p class="legend">
  <span><i class="state-key filled" aria-hidden="true"></i>接点 閉・コイル ON</span>
  <span><i class="state-key" aria-hidden="true"></i>接点 開・コイル OFF</span>
  <span>記号の下はデバイス値</span>
  {#if replay}<span>検算経路は緑がON、破線がOFF</span>{/if}
</p>{/if}

{#snippet portView(port)}
  {#if port}
    {@const value = points.get(port.device)?.value}
    {#if port.grid}
      <Ladder rung={port.grid} {points} {highlight} rail={port.direction === 'input'} label={port.name}
        {canPickDevice} {onpickdevice}/>
    {:else if port.actual && canPickDevice?.(port.device)}
      <button type="button" class="actual"
        aria-label={'設備信号に ' + port.device + ' を選択'} onclick={() => onpickdevice(port.device)}>
        {port.actual} <b>{reading(value)}</b>
      </button>
    {:else if port.actual}
      <div class="actual" class:reference={highlight.includes(port.device)} data-device={port.device}
        data-route-reference={highlight.includes(port.device) ? '' : undefined}>
        {port.actual}{#if port.device} <b>{reading(value)}</b>{/if}
      </div>
    {/if}
  {/if}
{/snippet}

{#each sheet.rungs ?? [] as rung (rung.row_id)}
  {@const traced = Boolean(traceLocation && guid(traceLocation.row) === guid(rung.row_id))}
  {@const addressSelected = Boolean(addressRow && guid(addressRow) === guid(rung.row_id))}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (記録段にプログラムからフォーカスするため) -->
  <div class="rung" class:fc-circuit-selected={traced} class:address-trace-selected={addressSelected}
    tabindex={addressSelected ? -1 : undefined} data-row-id={rung.row_id} data-position={rung.position}>
    <h4>{rung.title}</h4>
    {#if traced && replay?.event.kind === 'write'}
      <div class="trace-write" aria-label="選択位置の書込み記録">
        {traceLocation.targetName ?? '書込み'} {recorded(replay.event.before)} → {recorded(replay.event.after)}
      </div>
    {/if}
    {#if rung.kind === 'grid'}
      <Ladder {rung} {points} {draftSelection} {onselect} {highlight}
        traceCell={traced ? traceLocation.cell : null} traceCells={replay?.cells}
        {canPickDevice} {onpickdevice}/>
    {:else if rung.call}
      {@const inputs = rung.call.ports.filter(port => port.direction === 'input')}
      {@const outputs = rung.call.ports.filter(port => port.direction === 'output')}
      {@const calleeKind = rung.call.kind === 'FB' ? 'FB' : 'FC'}
      <div class="call-scroll">
        <div class="call" role="group" aria-label={rung.call.instance || rung.call.name}>
          <div class="call-name">
            <strong>{rung.call.name}</strong>
            {#if rung.call.instance}<small>{rung.call.instance}</small>{/if}
          </div>
          {#each Array(Math.max(inputs.length, outputs.length)) as _, i}
            <div class="port input-port">{@render portView(inputs[i])}</div>
            <div class="terminals">
              <span>{inputs[i]?.name ?? ''}</span><span>{outputs[i]?.name ?? ''}</span>
            </div>
            <div class="port output-port">{@render portView(outputs[i])}</div>
          {/each}
          {#if onopencall && rung.call.callee_sheet}
            <button class="open-call" aria-label={calleeKind + '本体を開く ' + rung.call.name}
              title={'ダブルクリックで' + calleeKind + '本体を開く'}
              style:grid-row={'1 / ' + (Math.max(inputs.length, outputs.length) + 2)}
              ondblclick={() => onopencall(rung.call.callee_sheet)}
              onclick={event => { if (event.detail === 0) onopencall(rung.call.callee_sheet); }}></button>
          {/if}
        </div>
      </div>
    {:else}
      <p class:error={rung.kind === 'unknown'}>{rung.text}</p>
    {/if}
  </div>
{/each}

{#if !sheet.rungs?.length}<p>シートに保存回路がありません。</p>{/if}

<style>
  .reference {background:var(--banto-primary-tint);color:var(--banto-primary)}
  .legend {display:flex;flex-wrap:wrap;gap:4px 14px;font-size:12px;margin:6px 0 10px}
  .legend span {display:inline-flex;align-items:center;gap:6px}
  .state-key {flex:none;width:16px;height:12px;border:1px solid var(--scan-wire);border-radius:2px;background:var(--scan-canvas)}
  .state-key.filled {border-color:var(--scan-live);background:var(--scan-live)}
  .rung {border:1px solid var(--banto-border);margin-top:-1px;background:var(--scan-canvas)}
  .fc-circuit-selected,.address-trace-selected {outline:2px solid var(--banto-primary);outline-offset:-2px}
  .trace-write {padding:4px 10px;background:var(--banto-primary-tint);font:12px ui-monospace,monospace}
  h4 {font-size:12px;color:var(--banto-text-muted);margin:0;padding:3px 10px;font-weight:650;
    background:var(--banto-surface-subtle);border-bottom:1px solid var(--scan-grid)}
  p {margin:4px 0;overflow-wrap:anywhere;white-space:pre-wrap}
  .rung > p {padding-inline:10px}
  .error {color:var(--banto-danger-tint-text)}
  .call-scroll {overflow:auto}
  .call {position:relative;display:grid;grid-template-columns:minmax(150px,max-content) minmax(195px,max-content) minmax(150px,max-content);width:max-content;max-width:none;background:var(--banto-surface-subtle);border-radius:6px}
  .call-name,.terminals {grid-column:2;background:var(--banto-surface);border-inline:1px solid var(--banto-primary);padding:7px 8px}
  .call-name {border-top:1px solid var(--banto-primary);text-align:center;border-radius:5px 5px 0 0;overflow-wrap:anywhere}
  .open-call {position:absolute;grid-column:2;inset:0;min-height:0;border:2px solid transparent;background:transparent;cursor:pointer}
  .open-call:hover {border-color:var(--banto-primary)}
  .terminals {align-self:stretch;display:flex;justify-content:space-between;align-items:center;gap:16px;font-size:12px}
  .terminals:has(+ .output-port:last-of-type) {border-bottom:1px solid var(--banto-primary);border-radius:0 0 5px 5px}
  .port {align-self:center;max-width:none;min-width:0}
  .input-port {grid-column:1;text-align:right}
  .output-port {grid-column:3}
  .actual {padding:0 12px;font:12px ui-monospace,monospace;white-space:nowrap}
</style>
