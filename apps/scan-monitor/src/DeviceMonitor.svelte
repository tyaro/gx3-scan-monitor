<script>
  import { untrack } from 'svelte';
  import ActionButton from './ActionButton.svelte';

  let { active, endpoint, end, multi = false, stations = [], selectedStation = '' } = $props();
  const formats = [
    ['u16', '16ビット符号なし'], ['i16', '16ビット符号あり'],
    ['u32', '32ビット符号なし'], ['i32', '32ビット符号あり'], ['real', 'REAL'],
  ];
  const bits = Array.from({ length:16 }, (_, index) => 15 - index);
  const initialFirst = untrack(() => multi ? 'W0' : 'D0');
  let stationName = $state('');
  let first = $state(initialFirst), count = $state(16), format = $state('u16'), radix = $state('decimal');
  let range = $state(null), monitoring = $state(false);
  let result = $state(null), failure = $state(null), loading = $state(false);
  const station = $derived(stations.find(item => item.name === stationName)
    ?? stations.find(item => item.name === selectedStation) ?? stations[0]);
  const scope = $derived(multi && station ? '/api/v1/multi/stations/' + encodeURIComponent(station.name) + '/devices' : endpoint);
  const scan = $derived(multi ? station?.end : end);
  const isBit = value => /^(?:DX|DY|SB|SM|X|Y|B|M|L|F|V)[0-9A-F]+$/i.test(value.trim());
  const isHexArea = area => ['X','Y','B','W','SB','SW','DX','DY'].includes(area);
  const bitDevice = $derived(isBit(first));
  const address = $derived(range && /^(DX|DY|SB|SW|SD|SM|ZR|[A-Z])([0-9A-F]+)$/.exec(range.first));
  const stride = $derived(range && ['u32', 'i32', 'real'].includes(range.format) ? 2 : 1);
  const pageSize = $derived((range?.count ?? 0) * stride);
  const offset = $derived(address ? Number.parseInt(address[2], isHexArea(address[1]) ? 16 : 10) : 0);
  const url = $derived(scope && range ? scope + '/' + encodeURIComponent(range.first) + '/' + range.count + '/' + range.format : null);
  const sample = $derived(result?.url === url ? result?.sample : null);
  const problem = $derived(failure?.url === url ? failure?.message : '');
  const showBits = $derived(range && ['u16', 'i16'].includes(range.format));
  const hasDiagnostics = $derived(sample?.points.some(point => point.reason));

  function editFirst(event) {
    first = event.currentTarget.value;
    if (isBit(first) && format !== 'bit') {
      format = 'bit';
      radix = 'decimal';
    } else if (!isBit(first) && format === 'bit') {
      format = 'u16';
      radix = 'decimal';
    }
  }

  function start(event) {
    event.preventDefault();
    range = { first: first.trim().toUpperCase(), count, format };
    monitoring = true;
  }

  function changeFormat(event) {
    format = event.currentTarget.value;
    if (monitoring && range?.first === first.trim().toUpperCase()) range = { ...range, format };
  }

  function movePage(direction) {
    const base = address[1];
    const next = Math.max(0, offset + pageSize * direction);
    first = base + next.toString(isHexArea(base) ? 16 : 10).toUpperCase();
    count = range.count;
    format = range.format;
    range = { first, count, format };
  }

  $effect(() => {
    const path = url;
    const selected = range;
    loading = false;
    if (!active || !monitoring || !path || !selected) return;
    failure = null;
    const request = new AbortController();
    let requestedEnd = null;
    let pending = false;
    async function refresh() {
      const currentEnd = scan;
      if (currentEnd == null || pending || currentEnd === requestedEnd) return;
      requestedEnd = currentEnd;
      pending = true;
      loading = true;
      try {
        const response = await fetch(path, { cache:'no-store', signal:request.signal });
        const data = await response.json();
        if (!response.ok) throw new Error(data.error ?? '取得に失敗しました。');
        if (!request.signal.aborted) {
          result = { url:path, sample:data };
          failure = null;
        }
      } catch (error) {
        if (!request.signal.aborted) failure = { url:path, message:error.message };
      } finally {
        if (!request.signal.aborted) loading = false;
        pending = false;
      }
    }
    untrack(refresh);
    const timer = setInterval(refresh, 250);
    return () => { clearInterval(timer); request.abort(); };
  });

  function display(point) {
    if (point.reason) return '—';
    if (typeof point.value === 'boolean') return radix === 'truth' ? String(point.value).toUpperCase() : point.value ? 'ON' : 'OFF';
    if (range.format !== 'real' && radix !== 'decimal' && radix !== 'truth') {
      const width = stride * 16;
      const bits = width === 16 ? point.value & 0xffff : point.value >>> 0;
      return radix === 'hex' ? '0x' + bits.toString(16).toUpperCase().padStart(width / 4, '0')
        : bits.toString(2).padStart(width, '0');
    }
    return String(point.value);
  }
</script>

<section class="device-monitor" aria-label="連続デバイスモニタ">
  <form onsubmit={start}>
    {#if multi}
      <label>監視局
        <select aria-label="監視局" value={station?.name ?? ''} onchange={event => stationName = event.currentTarget.value}>
          {#each stations as item (item.name)}<option value={item.name}>{item.name}</option>{/each}
        </select>
      </label>
    {/if}
    <label>先頭デバイス<input required maxlength="12" value={first} oninput={editFirst} placeholder="D0・M0・W1200・ZR0"></label>
    <label>データ型
      <select aria-label="データ型" value={format} onchange={changeFormat}>
        {#if bitDevice}<option value="bit">ビット</option>
        {:else}{#each formats as [id, label] (id)}<option value={id}>{label}</option>{/each}{/if}
      </select>
    </label>
    <label>表示形式
      <select aria-label="表示形式" bind:value={radix} disabled={format === 'real'}>
        <option value="decimal">{bitDevice ? 'ON / OFF' : '10進'}</option>
        {#if bitDevice}<option value="truth">TRUE / FALSE</option>
        {:else}<option value="hex">16進</option><option value="binary">2進</option>{/if}
      </select>
    </label>
    <label class="count">行数<input type="number" min="1" max="128" step="1" required bind:value={count}></label>
    <div class="commands">
      <button type="submit" class="primary" disabled={!scope}>{monitoring ? '範囲を更新' : 'モニタ開始'}</button>
      <button type="button" disabled={!monitoring} onclick={() => monitoring = false}>モニタ停止</button>
    </div>
  </form>
  <div class="monitor-status">
    <div class="pager">
      <ActionButton action="previous" label="前の範囲" disabled={!monitoring || !sample || !address || offset === 0} onclick={() => movePage(-1)}/>
      <ActionButton action="next" label="次の範囲"
        disabled={!monitoring || !sample || !address || offset + pageSize + stride > (sample.allocation ?? 0x100000000)}
        onclick={() => movePage(1)}/>
    </div>
    <span class:running={monitoring}>{monitoring ? 'モニタ中' : '停止中'}</span>
    {#if sample}<small>スキャン {sample.end} · {sample.virtual_time_ns / 1e6} ms
      {#if sample.allocation == null} · CPU割付上限は未確認{/if}</small>{/if}
  </div>
  <div class="monitor-grid">
    {#if problem}<p role="alert">{problem}</p>{/if}
    {#if sample}
      <table>
        <thead><tr><th scope="col" class="device-address">デバイス</th>
          {#if showBits}{#each bits as bit (bit)}
            <th scope="col" class="bit" title={'ビット ' + bit}>{bit.toString(16).toUpperCase()}</th>
          {/each}{/if}
          <th scope="col">現在値</th>
          {#if hasDiagnostics}<th scope="col" class="diagnostic">状態</th>{/if}
        </tr></thead>
        <tbody>
          {#each sample.points as point (point.name)}
            <tr>
              <th scope="row" class="device-address">{point.name.split(':')[0]}</th>
              {#if showBits}{#each bits as bit (bit)}
                {@const set = point.value !== undefined && ((point.value >>> bit) & 1) === 1}
                <td class="bit" class:on={set}>{point.reason ? '–' : set ? '1' : '0'}</td>
              {/each}{/if}
              <td class:on={point.value === true} class="reading">{display(point)}</td>
              {#if hasDiagnostics}<td>{point.reason ?? ''}</td>{/if}
            </tr>
          {/each}
        </tbody>
      </table>
    {:else if !problem}
      {#if monitoring}<p role="status">{loading ? 'デバイスを読み込み中…' : 'スキャンの完了を待っています。'}</p>
      {:else}<p>先頭デバイスを指定してモニタを開始してください。</p>{/if}
    {/if}
  </div>
</section>

<style>
  .device-monitor {display:grid;grid-template-rows:auto auto minmax(0,1fr);height:100%;min-height:0;padding:0;border:0;border-radius:0}
  form {display:flex;align-items:end;gap:4px 8px;flex-wrap:wrap;padding:5px 8px;border-bottom:1px solid var(--banto-border)}
  form label {margin:0;font-size:11px}
  form :is(input,select,button) {min-height:24px;padding:2px 6px;font-size:12px}
  input:not([type=number]) {width:9ch}
  input[type=number] {width:6ch}
  .commands,.pager,.monitor-status {display:flex;align-items:center;gap:4px}
  .monitor-status {min-width:0;flex-wrap:wrap;gap:4px 8px;padding:1px 6px;background:var(--banto-surface-subtle)}
  .monitor-status span {font-size:12px;font-weight:650}
  .monitor-status .running {color:var(--scan-live)}
  .pager :global(button) {width:24px;height:24px}
  .monitor-grid {min-height:0;overflow:auto}
  .monitor-grid p {margin:5px 8px;font-size:12px}
  table {width:100%;border-collapse:separate;border-spacing:0;font-size:12px;white-space:nowrap}
  td,th {padding:2px 6px;border-bottom:1px solid var(--scan-grid)}
  thead th {position:sticky;top:0;z-index:1;background:var(--banto-surface-raised)}
  .device-address {position:sticky;left:0;text-align:left;min-width:7ch;color:var(--banto-text)}
  thead .device-address {z-index:2}
  tbody .device-address {font-weight:600;background:var(--banto-surface-subtle)}
  .bit {padding-inline:2px;min-width:16px;text-align:center;border-right:1px solid var(--scan-grid)}
  .reading {text-align:right;font-family:ui-monospace,monospace}
  .diagnostic {min-width:6ch}
  .on {color:var(--scan-live);font-weight:700;background:var(--scan-live-fill)}
</style>
