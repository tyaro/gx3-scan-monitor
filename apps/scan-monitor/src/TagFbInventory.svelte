<script>
  import { untrack } from 'svelte';

  let { tags, endpoint, cursor } = $props();
  let query = $state(''), selected = $state(null);
  let result = $state(null), failure = $state(null);
  const visible = $derived(tags.filter(tag => {
    const needle = query.trim().toUpperCase();
    return [tag.number, tag.name, tag.start, tag.structure, tag.comment]
      .some(value => String(value ?? '').toUpperCase().includes(needle));
  }));
  const active = $derived(visible.find(tag => tag.number === selected) ?? visible[0]);
  const wordCount = $derived(Math.max(0, ...(active?.members ?? [])
    .map(member => member.offset + (member.kind === 'REAL' ? 2 : 1))));
  const url = $derived(endpoint && active?.start && wordCount > 0 && wordCount <= 128
    ? endpoint + '/' + encodeURIComponent(active.start) + '/' + wordCount + '/u16' : null);
  const sample = $derived(result?.url === url ? result.sample : null);
  const problem = $derived(failure?.url === url ? failure.message : '');
  const readings = $derived(new Map((active?.members ?? [])
    .map(member => [member.name, decode(member, sample?.points)])));
  const modeLabels = { MAN: '手動', AUT: '自動', CAS: 'カスケード', CMV: 'コンピュータMV',
    CSV: 'コンピュータSV', CASDR: 'カスケード直接' };
  const modes = $derived(Object.entries(modeLabels)
    .filter(([name]) => readings.get(name) === true)
    .map(([, label]) => label));

  $effect(() => {
    const path = url;
    if (!path) return;
    const controller = new AbortController();
    let lastCursor, pending = false;
    async function refresh() {
      const current = cursor;
      if (current == null || current === lastCursor || pending || controller.signal.aborted) return;
      pending = true;
      try {
        const response = await fetch(path, { cache: 'no-store', signal: controller.signal });
        const data = await response.json();
        if (!response.ok) throw new Error(data.error ?? 'タグの値を取得できませんでした。');
        if (!controller.signal.aborted) {
          result = { url: path, sample: data };
          failure = null;
          lastCursor = data.cursor;
        }
      } catch (error) {
        if (!controller.signal.aborted) failure = { url: path, message: error.message };
      } finally {
        pending = false;
      }
    }
    untrack(refresh);
    const timer = setInterval(refresh, 250);
    return () => { clearInterval(timer); controller.abort(); };
  });

  function decode(member, words) {
    const low = words?.[member.offset]?.value;
    if (!Number.isInteger(low)) return null;
    if (member.kind === 'BOOL') {
      const bit = Number.parseInt(member.device.split('.')[1], 16);
      return Boolean(low & (1 << bit));
    }
    if (member.kind === 'INT') return (low << 16) >> 16;
    if (member.kind !== 'REAL') return low;
    const high = words[member.offset + 1]?.value;
    if (!Number.isInteger(high)) return null;
    const value = new DataView(new ArrayBuffer(4));
    value.setUint16(0, low, true);
    value.setUint16(2, high, true);
    const real = value.getFloat32(0, true);
    return Number.isFinite(real) ? real : null;
  }
</script>

<section class="inventory" aria-label="タグFB割付一覧">
  <div class="tag-list">
    <label>タグを検索 <input type="search" bind:value={query} placeholder="タグ名・先頭番地・構造体"></label>
    <p class="count">{visible.length} / {tags.length} 件</p>
    {#if visible.length}
      <div class="tag-scroll">
        <table>
          <thead><tr><th>No.</th><th>タグ</th><th>開始番地</th></tr></thead>
          <tbody>
            {#each visible as tag (tag.number)}
              <tr>
                <td>{tag.number}</td>
                <td><button type="button" aria-pressed={active?.number === tag.number}
                  onclick={() => selected = tag.number}>{tag.name}</button></td>
                <td><code>{tag.start ?? '未確認'}</code></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {:else}
      <p>一致するタグがありません。</p>
    {/if}
  </div>
  {#if active}
    <section aria-label={active.name + ' の割付'}>
      <h3>{active.name}</h3>
      {#if active.comment}<p>{active.comment}</p>{/if}
      <p><code>{active.fb_type}</code> · <code>{active.structure}</code></p>
      {#if active.start}
        {#if sample}
          <p class="snapshot">最新確定スキャン <strong>{sample.end}</strong> · {sample.virtual_time_ns / 1e6} ms
            {#if modes.length} · {modes.join(' / ')}{/if}</p>
        {/if}
        {#if problem}<p role="alert">{problem}</p>{/if}
        <table>
          <thead><tr><th>メンバー</th><th>番地</th><th>相対ワード</th><th>型</th><th>現在値</th></tr></thead>
          <tbody>
            {#each active.members as member (member.name)}
              {@const value = readings.get(member.name)}
              <tr>
                <td>{member.name}</td><td><code>{member.device}</code></td>
                <td>+{member.offset}</td><td>{member.kind}</td>
                <td class="value" class:on={value === true}>
                  {value == null ? '—' : typeof value === 'boolean' ? value ? 'ON' : 'OFF' : value}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      {:else}
        <p>原本の割付から開始番地を一意に確認できません。</p>
      {/if}
    </section>
  {/if}
</section>

<style>
  .inventory { display: grid; grid-template-columns: minmax(15rem, 1fr) minmax(17rem, 1fr); gap: 1rem; }
  label { display: grid; gap: .35rem; }
  .count { font-size: .875rem; margin-block: .5rem; }
  .tag-scroll { max-height: 55vh; overflow: auto; }
  h3 { margin-top: 0; }
  td, th { text-align: left; white-space: nowrap; }
  .snapshot { font-size: .875rem; }
  .value { text-align: right; font-family: ui-monospace, monospace; }
  .on { color: var(--scan-live); background: var(--scan-live-fill); font-weight: 700; }
  button[aria-pressed="true"] { font-weight: 700; text-decoration: underline; }
  @media (max-width: 1000px) {
    .inventory { grid-template-columns: 1fr; }
    .tag-scroll { max-height: 26vh; }
  }
</style>
