<script>
  import ActionButton from './ActionButton.svelte';
  let { index, selected, active, loading, indexError, detailError, liveInPane, onpick, onlive } = $props();
  const frames = $derived((index?.ends ?? []).slice().reverse());
  const time = ns => (ns / 1_000_000).toLocaleString('ja-JP', {maximumFractionDigits: 6}) + ' ms';
</script>

{#if selected}
  <div class="history-actions" class:available={liveInPane}>
    <ActionButton action="live" label="最新スキャンに戻る" onclick={onlive}/>
  </div>
{/if}
{#if indexError}<p role="alert">{indexError}</p>{/if}
{#if detailError}<p role="alert">{detailError}</p>{/if}
{#if loading}<p role="status">スキャン履歴を読み込み中…</p>{/if}

{#if frames.length}
  <small>保持 {frames.length} / {index.capacity} 件</small>
  <ol aria-label="スキャン履歴">
    {#each frames as entry (entry.cursor)}
      <li><button type="button" aria-label={'スキャン ' + entry.end}
        aria-current={selected?.cursor === entry.cursor ? 'true' : undefined}
        disabled={!active} onclick={() => onpick(entry)}>
        <span>スキャン {entry.end}</span><span>{time(entry.virtual_time_ns)}</span>
      </button></li>
    {/each}
  </ol>
{:else if !indexError}
  <p>スキャン履歴はまだありません。</p>
{/if}

<style>
  .history-actions {display:none}
  .history-actions.available {display:flex;justify-content:flex-end}
  @media (max-width:850px) { .history-actions {display:flex;justify-content:flex-end} }
  ol {list-style:none;padding:0;margin:4px 0}
  li + li {margin-top:3px}
  li button {display:flex;justify-content:space-between;align-items:center;width:100%;font-variant-numeric:tabular-nums;font-size:12px;padding:3px 8px;min-height:30px}
  li button span:last-child {color:var(--banto-text-muted);font-weight:400}
  li button[aria-current="true"] {border-color:var(--banto-primary);background:var(--banto-primary-tint,var(--banto-surface-subtle));color:var(--banto-primary)}
  p {margin:8px 0;font-size:12px}
</style>
