<script>
  import { untrack } from 'svelte';
  import ActionButton from './ActionButton.svelte';
  import { downloadFile } from './desktop.js';

  let { projectKey, seed = [], endpoint, cursor, writable = {}, canWrite, onwrite } = $props();
  const types = [
    ['auto', '自動'], ['word', '16ビット符号なし'], ['signed_word', '16ビット符号あり'],
    ['dword', '32ビット符号なし'], ['signed_dword', '32ビット符号あり'], ['real', 'REAL'],
  ];
  const formats = [['decimal', '10進'], ['hex', '16進'], ['binary', '2進'], ['truth', 'TRUE / FALSE']];
  const typeLabels = {
    bool: 'ビット', u16: '16ビット符号なし', i16: '16ビット符号あり', u32: '32ビット符号なし',
    i32: '32ビット符号あり', f32: 'REAL', f64: 'LREAL',
  };
  const empty = () => [[], [], [], []];
  const newRow = name => ({ name, kind: 'auto', format: 'decimal' });
  const remembered = new Map();
  let currentProject = null;
  let lists = $state(empty()), selected = $state(0), name = $state('');
  let result = $state(null), problem = $state(''), fileError = $state('');
  let edit = $state(null), editValue = $state(''), filePicker = $state();
  const rows = $derived(lists[selected]);
  const query = $derived(JSON.stringify(rows.map(({ name, kind }) => ({ name, kind }))));

  $effect(() => {
    const key = projectKey;
    const initial = seed;
    if (currentProject === key) return;
    currentProject = key;
    lists = key ? (remembered.get(key) ?? [[...new Set(initial)].slice(0, 128).map(newRow), [], [], []]) : empty();
    selected = 0;
    name = fileError = '';
    edit = null;
  });

  function saveLists(next) {
    lists = next;
    if (projectKey) remembered.set(projectKey, $state.snapshot(lists));
  }

  function replaceRows(next) {
    edit = null;
    saveLists(lists.map((list, index) => index === selected ? next : list));
  }

  function add(event) {
    event.preventDefault();
    const value = name.trim();
    if (!value || new TextEncoder().encode(value).length > 256 || rows.length >= 128) return;
    replaceRows([...rows, newRow(value)]);
    name = '';
  }

  function update(index, changes) {
    replaceRows(rows.map((row, position) => position === index ? { ...row, ...changes } : row));
  }

  $effect(() => {
    const path = endpoint;
    const body = query;
    result = null;
    problem = '';
    if (!path || body === '[]') return;
    const request = new AbortController();
    let pending = false;
    let last = null;
    async function refresh() {
      const current = cursor;
      if (current == null || pending || current === last) return;
      pending = true;
      last = current;
      try {
        const response = await fetch(path, {
          method: 'POST', headers: { 'Content-Type': 'application/json' },
          body, signal: request.signal,
        });
        const data = await response.json();
        if (!response.ok) throw new Error(data.error ?? '監視値を取得できません。');
        if (!request.signal.aborted) {
          result = data;
          problem = '';
        }
      } catch (error) {
        if (!request.signal.aborted) problem = error.message;
      } finally { pending = false; }
    }
    untrack(refresh);
    const timer = setInterval(refresh, 150);
    return () => { clearInterval(timer); request.abort(); };
  });

  function reading(point, format) {
    if (point?.reason || point?.value == null) return '—';
    const { value, type } = point;
    if (typeof value === 'boolean') return format === 'truth' ? String(value).toUpperCase() : value ? 'ON' : 'OFF';
    if (!type?.endsWith('16') && !type?.endsWith('32') || type.startsWith('f')) return String(value);
    const width = type.endsWith('16') ? 16 : 32;
    const bits = width === 16 ? value & 0xffff : value >>> 0;
    if (format === 'hex') return '0x' + bits.toString(16).toUpperCase().padStart(width / 4, '0');
    if (format === 'binary') return bits.toString(2).padStart(width, '0');
    return String(value);
  }

  function reserve(event, point) {
    event.preventDefault();
    if (!canWrite || !writable[point.name] || point.label) return;
    const value = point.type === 'bool' ? editValue === 'true' : Number(editValue);
    if (editValue !== '' && (typeof value === 'boolean' || Number.isFinite(value))) {
      onwrite(point.name, value);
      edit = null;
    }
  }

  async function exportLists() {
    fileError = '';
    try {
      await downloadFile(new Blob([JSON.stringify({ version: 1, lists }, null, 2) + '\n'],
        { type: 'application/json' }), 'watch-list.json');
    } catch (error) { fileError = error.message; }
  }

  async function importLists(event) {
    const field = event.currentTarget;
    const file = field.files?.[0];
    field.value = '';
    if (!file) return;
    const key = projectKey;
    fileError = '';
    try {
      if (file.size > 256 * 1024) throw new Error('ウォッチリストのサイズが上限を超えています。');
      const data = JSON.parse(await file.text());
      if (data.version !== 1 || !Array.isArray(data.lists) || data.lists.length !== 4 ||
          !data.lists.every(list => Array.isArray(list) && list.length <= 128 && list.every(row =>
            row && typeof row.name === 'string' && row.name.trim() && new TextEncoder().encode(row.name).length <= 256 &&
            types.some(([id]) => id === row.kind) && formats.some(([id]) => id === row.format)))) {
        throw new Error('ウォッチリストの形式が不正です。');
      }
      if (projectKey === key) {
        edit = null;
        saveLists(data.lists);
      }
    } catch (error) { if (projectKey === key) fileError = error.message; }
  }
</script>

<div class="watch-list">
  <div class="watch-controls">
    <select aria-label="ウォッチリスト番号" bind:value={selected} onchange={() => edit = null}>
      {#each lists as _, i}<option value={i}>ウォッチ {i + 1}</option>{/each}
    </select>
    <form onsubmit={add}>
      <input aria-label="登録するデバイス・ラベル" bind:value={name} placeholder="デバイスまたはラベル" maxlength="256">
      <button disabled={!projectKey || !name.trim() || rows.length >= 128}>登録</button>
    </form>
    <input type="file" hidden accept=".json" bind:this={filePicker} onchange={importLists}>
    <ActionButton action="open" label="ウォッチリストを開く" disabled={!projectKey} onclick={() => filePicker.click()}/>
    <ActionButton action="save" label="ウォッチリストを保存" disabled={!projectKey} onclick={exportLists}/>
  </div>
  {#if problem || fileError}<p role="alert">{problem || fileError}</p>{/if}
  <table>
    <thead><tr><th>デバイス・ラベル</th><th>現在値</th><th>表示形式</th><th>データ型</th><th aria-label="登録操作"></th></tr></thead>
    <tbody>
      {#each rows as row, index}
        {@const point = result?.points[index]}
        {@const availableFormats = !point?.type ? formats : point.type === 'bool'
          ? [['decimal', 'ON / OFF'], formats[3]]
          : point.type.startsWith('f') ? formats.slice(0, 1) : formats.slice(0, 3)}
        {@const format = availableFormats.some(([id]) => id === row.format) ? row.format : 'decimal'}
        <tr>
          <td><input aria-label={'登録名 ' + (index + 1)} value={row.name} maxlength="256" onchange={event => {
            const value = event.currentTarget.value.trim();
            if (value && new TextEncoder().encode(value).length <= 256) update(index, { name:value });
            else event.currentTarget.value = row.name;
          }}></td>
          <td class="reading">
            {#if point?.reason}<span title={point.reason} aria-label={point.reason}>—</span>
            {:else if edit === index && point && writable[point.name] && canWrite && !point.label}
              <form onsubmit={event => reserve(event, point)}>
                {#if point.type === 'bool'}
                  <select aria-label={'予約する値 ' + row.name} bind:value={editValue}>
                    <option value="false">OFF</option><option value="true">ON</option>
                  </select>
                {:else}<input aria-label={'予約する値 ' + row.name} type="number" step="any" required value={editValue}
                  oninput={event => editValue = event.currentTarget.value}>{/if}
                <button>予約</button><button type="button" onclick={() => edit = null}>取消</button>
              </form>
            {:else if point && writable[point.name] && canWrite && !point.label}
              <button type="button" title="次スキャンの入力を予約" aria-label={'入力を予約 ' + row.name}
                onclick={() => { edit = index; editValue = String(point.value); }}>{reading(point, format)}</button>
            {:else}{reading(point, format)}{/if}
          </td>
          <td><select aria-label={'表示形式 ' + row.name} value={format}
            onchange={event => update(index, { format: event.currentTarget.value })}>
            {#each availableFormats as [id, label]}<option value={id}>{label}</option>{/each}
          </select></td>
          <td><select aria-label={'データ型 ' + row.name} value={row.kind} onchange={event => update(index, { kind: event.currentTarget.value })}>
            {#each types as [id, label]}<option value={id}>{id === 'auto' && point?.type ? typeLabels[point.type] + '（自動）' : label}</option>{/each}
          </select></td>
          <td><button type="button" aria-label={row.name + ' の登録を外す'} onclick={() => replaceRows(rows.filter((_, i) => i !== index))}>×</button></td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .watch-list {font-size:12px;min-width:0;overflow:auto}
  .watch-controls,form {display:flex;align-items:center;gap:4px}
  .watch-controls {padding:4px 8px;flex-wrap:wrap;border-bottom:1px solid var(--banto-border)}
  :is(input,select,button) {min-height:24px;width:auto;padding:2px 5px;font-size:12px}
  .watch-controls input {min-width:12ch}
  td,th {padding:2px 5px;white-space:nowrap}
  td input {width:100%;min-width:10ch}
  td.reading {font-family:ui-monospace,monospace}
  td.reading input {width:9ch}
  p {margin:4px 8px}
</style>
