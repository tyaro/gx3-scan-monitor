<script>
  import { targetName } from './fc-replay.js';
  let { definition, sourceText, rungs, trace, frame, disabled, onstep,
    onlocate, onselectcall, onclear, onreturn, callPins, callOrder, replaying = false,
    selectedEvent, selected = $bindable(0) } = $props();
  const kind = $derived(definition.kind ?? 'FC');
  const labels = {Ass: 'STRING', Abl: 'BOOL', A16: 'WORD', A16s: 'INT', A16u: 'UINT', A32: 'DWORD',
    A32s: 'DINT', A32u: 'UDINT', Ar32: 'REAL', Ar64: 'LREAL'};
  const capture = $derived(trace?.pou === definition.pou && frame ? trace : null);
  const index = $derived(Math.min(selected, (capture?.calls.length ?? 1) - 1));
  const call = $derived(capture?.calls[index]);
  const before = $derived(new Map(call?.inputs.map(value => [value.row, value])));
  const source = $derived.by(() => {
    const chars = Array.from(sourceText ?? '');
    const starts = [0];
    for (let i = 0; i < chars.length; i++) {
      if (chars[i] === '\n' || (chars[i] === '\r' && chars[i + 1] !== '\n')) starts.push(i + 1);
    }
    return { chars, starts };
  });
  const outcomes = { taken: '通過', false: '不成立', true: '成立', else: 'ELSEへ',
    no_match: '該当なし', enter: 'ループ本体へ', end: 'ループ終了', exit: 'EXITで終了' };

  function location(span) {
    if (!span || span[0] < 0 || span[0] >= source.chars.length) return null;
    const [start, end] = span;
    const line = source.starts.findLastIndex(offset => offset <= start);
    const stop = Math.min(end, source.starts[line + 1] ?? source.chars.length, start + 100);
    return { line: line + 1, snippet: source.chars.slice(start, stop).join('').trim() };
  }

  function branchName(event) {
    if (event.control === 'IF' && event.arm > 1) return 'ELSIF ' + (event.arm - 1);
    if (event.control === 'CASE' && event.arm) return 'CASE 選択肢 ' + event.arm;
    return event.control;
  }

  function text(reading) {
    if (!reading) return '—';
    if (reading.value === null) {
      if (reading.reason === 'temp_unwritten') return '未代入';
      if (reading.reason === 'array_or_structure_not_shown') return '構造体・配列（値は表示できません）';
      if (reading.reason?.includes('function_local_unset')) return '未代入';
      if (reading.reason?.includes('indeterminate_value_used')) return '未代入・不定';
      return '読取不可';
    }
    if (typeof reading.value === 'boolean') return reading.value ? 'ON' : 'OFF';
    if (['Ar32', 'Ar64'].includes(reading.code) && Number.isInteger(reading.value) && Math.abs(reading.value) < 1e21) {
      return reading.value.toFixed(1);
    }
    return String(reading.value);
  }
  const name = row => definition.names?.[row] ?? ({ '-1': '戻り値', '-2': 'EN', '-3': 'ENO' }[row] || '宣言行 ' + row);
  const guid = id => id?.replace(/^_guid\//i, '').toLowerCase();
  function circuitLabel(circuit) {
    if (circuit.language === 'FBD') return 'FBD ' + circuit.sheet + ' · MIL ' + circuit.position;
    const rung = rungs?.find(item => guid(item.row_id) === guid(circuit.row));
    const drawing = definition.sheets?.find(sheet => sheet.body_member === circuit.body);
    return (rung?.title ?? drawing?.title ?? 'LD') + (circuit.cell ? ' · ' + circuit.cell : '');
  }
  function writeTarget(event) {
    const circuit = event.circuit;
    if (circuit?.language === 'LD' && circuit.operation === 'コイル' && event.target?.startsWith('I{')) {
      const rung = rungs?.find(item => guid(item.row_id) === guid(circuit.row));
      const edge = rung?.edges?.find(item => item.cell === circuit.cell && item.operands?.length === 1);
      if (edge) return edge.operands[0];
    }
    return targetName(event.target, definition.table, name);
  }
</script>

<section class="fc-check" aria-label={kind + 'の検算'}>
  <header>
    <strong>{kind}の検算</strong>
    {#if onreturn}
      <button onclick={onreturn}>呼出し元へ戻る</button>
    {:else if definition.can_step !== false}
      <button onclick={() => { selected = 0; onstep(); }} {disabled}>検算して1回送り</button>
    {/if}
    {#if replaying}<button onclick={onclear}>現在値に戻る</button>{/if}
  </header>
  {#if capture}
    <p>スキャン {frame.end} · 仮想時刻 {frame.virtual_time_ns / 1e6} ms</p>
    {#if call}
      {#if onreturn}
        <p>{call.site}の呼出し</p>
        {#if callOrder}<p>呼出し元の実行順 {callOrder}</p>{/if}
        {#if callPins?.length}
          <p class="call-pins">{#each callPins as pin}<span>{pin.direction === 'In' ? '入力' : '出力'} {pin.name} = {text(pin.reading)}</span>{/each}</p>
        {/if}
      {:else}<label>呼出し
        <select bind:value={selected} onchange={onselectcall}>
          {#each capture.calls as entry, i}
            <option value={i}>{i + 1}回目 · {entry.site}</option>
          {/each}
        </select>
      </label>{/if}
      {#if call.exit.length}<div class="readings">
        <table>
          <thead><tr><th scope="col">変数</th><th scope="col">型</th><th scope="col">呼出し時</th><th scope="col">実行後</th></tr></thead>
          <tbody>
            {#each call.exit as value (value.row)}
              {@const initial = before.get(value.row)}
              <tr><th scope="row">{name(value.row)}</th><td>{labels[value.code] ?? '—'}</td>
                <td title={initial?.reason ?? undefined}>{text(initial)}</td>
                <td title={value.reason ?? undefined}>{text(value)}</td></tr>
            {/each}
          </tbody>
        </table>
      </div>{/if}
      {#if call.caller_result}
        <p>呼出し式の値 {text(call.caller_result)}（{labels[call.caller_result.code]}）</p>
      {/if}
      {#if call.omitted_rows}<p>表示上限を超えた変数 {call.omitted_rows}件</p>{/if}
      {#if call.events?.length}
        <h4>実行順</h4>
        <div class="readings">
          <table aria-label={kind + '内部の実行順'}>
            <thead><tr><th scope="col">順</th><th scope="col">実行位置</th><th scope="col">操作</th><th scope="col">結果</th></tr></thead>
            <tbody>
              {#each call.events as event, i}
                {@const site = location(event.source)}
                <tr class:selected-event={selectedEvent === i}>
                  <td>{i + 1}</td>
                  <td>
                    {#if event.circuit}
                      <button class="locate" aria-pressed={selectedEvent === i}
                        onclick={() => onlocate(event.circuit, writeTarget(event), index, i)}>{circuitLabel(event.circuit)}</button>
                    {:else if site}<small>{site.line}行</small> <code>{site.snippet}</code>
                    {:else}—{/if}
                  </td>
                  {#if event.kind === 'write'}
                    <td class="write" title={event.target}>書込み {writeTarget(event) ?? ''} {labels[event.after.code] ?? ''}</td>
                    <td><span title={event.before.reason ?? undefined}>{text(event.before)}</span>
                      → <strong title={event.after.reason ?? undefined}>{text(event.after)}</strong></td>
                  {:else if event.kind === 'invocation'}
                    <td>FB・FC呼出し</td><td>実行記録あり</td>
                  {:else if event.kind === 'circuit_step'}
                    <td>{event.circuit?.operation}</td>
                    <td>{event.status === 'error' ? '演算エラー' : '到達'}
                      {#if event.rail !== null} · 演算後条件 {event.rail ? 'ON' : 'OFF'}{/if}
                    </td>
                  {:else}
                    <td>{branchName(event)}</td>
                    <td>{outcomes[event.outcome]}{#if event.value !== null}（{event.value}）{/if}</td>
                  {/if}
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
      {#if call.omitted_events}<p>記録上限を超えた実行項目 {call.omitted_events}件</p>{/if}
    {:else}
      <p role="status">このスキャンで対象の呼出しは記録されませんでした。</p>
    {/if}
    {#if capture.omitted_calls}<p>記録上限を超えた呼出し {capture.omitted_calls}件</p>{/if}
  {:else}
    <p>一時停止中に1スキャン進め、この{kind}の値と実行順を記録します。</p>
  {/if}
</section>

<style>
  .fc-check {margin:0 0 1rem;padding:10px 14px}
  header {display:flex;align-items:center;gap:12px;flex-wrap:wrap}
  label {display:flex;align-items:center;gap:8px;white-space:nowrap}
  select {flex:1;min-width:0}
  .readings {overflow:auto;margin-top:8px}
  table {border-collapse:collapse;text-align:left;font-variant-numeric:tabular-nums}
  th,td {padding:4px 14px 4px 6px;border-bottom:1px solid var(--banto-border);white-space:nowrap}
  .locate {min-height:0;padding:2px 5px;border:0;background:transparent;color:var(--banto-primary);text-decoration:underline}
  .write {max-width:32ch;white-space:normal;overflow-wrap:anywhere}
  .selected-event {background:var(--banto-primary-tint)}
  .call-pins {display:flex;gap:4px 14px;flex-wrap:wrap}
</style>
