<script>
  let { projectId } = $props();

  const categories = {
    summary: ['概要', { archive_type:'原本の形式コード', unit:'ユニット', unit_id:'ユニットID', sha256:'原本 SHA-256', tree_sha256:'補助ツリー SHA-256', member_count:'収録件数' }],
    hardware: ['ユニット構成', { model:'型式', head_io:'先頭I/O（16進）', control_system:'プロセスCPU' }],
    unit_parameters: ['ユニット設定', { model:'型式', head_io:'先頭I/O（16進）', group:'設定の表', name:'設定番号', index:'チャンネル等', sub_index:'副番号', address:'保存された番地', value:'設定値', default:'既定値', changed:'既定から変更', allowed:'選べる値', problem:'読取りの問題', source:'内部ファイル' }],
    timers: ['タイマ時限', { low_speed_ms:'低速（ms）', high_speed_ms:'高速（ms）', long_ms:'長時間（ms）', offset:'CPU.PRM オフセット' }],
    latch: ['ラッチ範囲', { area:'デバイス', start:'先頭（10進）', points:'点数' }],
    device_limits: ['デバイス割付点数', { area:'デバイス', points:'点数' }],
    execution: ['実行順', { order:'順番', name:'プログラム', mode:'実行タイプ', code:'設定コード' }],
    network: ['CC-Link IE Control', { network:'ネットワーク', station:'局番', redundant_station:'他系局番', master:'管理局', source:'保存データ', allocations:'リンク割付', refresh:'リフレッシュ' }],
    pous: ['プログラム部品', { name:'名前', kind:'種類', id:'識別子', table:'ラベル表' }],
    labels: ['ラベル宣言', { name:'名前', scope:'スコープ', class:'クラス', data_type:'データ型', type_id:'型ID', target_table:'参照型の表', array:'配列', dimensions:'配列の開始添字・要素数', device_area:'照合済みデバイス', device_address:'割付番地（10進）', initial:'宣言初期値', id:'識別子' }],
    device_assignments: ['保存されたデバイス割付', { name:'ラベル', device:'保存された割付', use_bit:'ビット指定コード', initial:'個別初期値', table:'割付元の表', row:'行ID', member_table:'参照先の表', member_row:'参照先の行ID' }],
    tree: ['補助ツリー', { name:'プログラム', folder:'実行フォルダ', file_id:'ファイルID', app_version:'GX Works3版', blocks:'ブロックとシート', unresolved_order:'順序未解決' }],
    members: ['収録データ', { name:'内部ファイル・フォルダ', size:'サイズ（B）', crc32:'CRC-32', directory:'フォルダ', index:'収録順' }],
  };
  const names = { standby:'待機', scan:'スキャン', fixed_scan:'定周期', event:'イベント',
    global:'グローバル', structure:'構造体', program:'プログラムローカル', pou:'POUローカル',
    Fb:'ユーザーFB', LibraryFb:'ライブラリFB', Function:'FC', Program:'プログラム' };

  let category = $state('summary');
  let query = $state('');
  let filter = $state('');
  let page = $state(0);
  let load = $state(null);
  let error = $state('');
  let retry = $state(0);
  const pageSize = 100;
  const columns = $derived(Object.entries(categories[category][1]));
  const visible = $derived(load?.rows ?? []);

  $effect(() => {
    const id = projectId;
    const selected = category;
    const offset = page * pageSize;
    const search = filter;
    void retry;
    const request = new AbortController();
    load = null;
    error = '';
    const options = offset || search ? {
      method:'POST', headers:{ 'Content-Type':'application/json' },
      body:JSON.stringify({ offset, filter:search }),
    } : {};
    fetch('/api/v1/projects/' + id + '/original/' + selected, { ...options, signal:request.signal, cache:'no-store' })
      .then(async response => {
        const result = await response.json();
        if (!response.ok) throw new Error(result.error ?? 'HTTP ' + response.status);
        if (!request.signal.aborted) load = result;
      })
      .catch(reason => { if (!request.signal.aborted) error = reason.message; });
    return () => request.abort();
  });

  function text(value) {
    if (value == null) return '—';
    if (typeof value === 'boolean') return value ? 'はい' : 'いいえ';
    return Object.hasOwn(names, value) ? names[value] : String(value);
  }
</script>

<div class="original-info">
  <div class="original-controls">
    <label>表示項目
      <select value={category} onchange={event => { category = event.currentTarget.value; query = ''; filter = ''; page = 0; }}>
        {#each Object.entries(categories) as [key, [title]]}<option value={key}>{title}</option>{/each}
      </select>
    </label>
    {#if category !== 'summary'}
      <form onsubmit={event => { event.preventDefault(); filter = query.trim(); page = 0; }}>
        <label>絞り込み<input type="search" bind:value={query} maxlength="80"></label>
        <button>検索</button>
      </form>
      {#if (load?.total ?? 0) > pageSize}
        <div class="pages" aria-label="表示範囲">
          <button disabled={page === 0} onclick={() => page--}>前へ</button>
          <span>{load.offset + 1}–{load.offset + visible.length} / {load.total}</span>
          <button disabled={load.offset + visible.length >= load.total} onclick={() => page++}>次へ</button>
        </div>
      {/if}
    {/if}
  </div>
  {#if error}<p role="alert">{error} <button onclick={() => retry++}>再試行</button></p>
  {:else if !load}<p role="status">原本情報を読み込み中…</p>
  {:else if load.diagnostic}<p role="status">{load.diagnostic}</p>
  {:else if !visible.length}<p>{filter ? '一致する項目がありません。' : 'この原本から取得できる項目はありません。'}</p>
  {:else}
    {#if category === 'members'}<p>標準GX3に収録された項目を表示します。未解析のファイルも一覧に含まれます。</p>{/if}
    {#if category === 'unit_parameters'}<p>既定値が保存されている設定を、既定から変えたものを先にして表示します。設定番号の意味は、保存された番地（G500 はバッファメモリの500番地）からユニットのマニュアルで確かめてください。通信ユニットの設定は含みません。</p>{/if}
    {#if category === 'summary'}
      <table aria-label="原本の概要"><tbody>
        {#each columns as [key, label]}<tr><th scope="row">{label}</th><td>{text(visible[0][key])}</td></tr>{/each}
      </tbody></table>
    {:else}
      <table aria-label={categories[category][0]}>
        <thead><tr>{#each columns as [, label]}<th scope="col">{label}</th>{/each}</tr></thead>
        <tbody>{#each visible as row}
          <tr>{#each columns as [key]}
            <td>
              {#if Array.isArray(row[key]) && row[key].length}
                <details><summary>{row[key].length} 件</summary><pre>{JSON.stringify(row[key], null, 2)}</pre></details>
              {:else if Array.isArray(row[key])}—{:else}{text(row[key])}{/if}
            </td>
          {/each}</tr>
        {/each}</tbody>
      </table>
    {/if}
  {/if}
</div>

<style>
  .original-info {font-size:12px}
  .original-controls {display:flex;align-items:end;gap:6px 12px;flex-wrap:wrap;padding:4px 0 7px}
  .original-controls form {display:flex;align-items:end;gap:4px}
  .original-controls label {margin:0;min-width:12ch}
  .original-controls :is(input,select,button),p button {padding:2px 6px;min-height:25px}
  .pages {display:flex;align-items:center;gap:6px;font-variant-numeric:tabular-nums}
  th,td {padding:3px 6px;vertical-align:top;overflow-wrap:anywhere}
  th {text-align:start;background:var(--banto-surface-raised);white-space:nowrap}
  table {min-width:max-content}
  tr:nth-child(even) {background:var(--banto-surface-subtle)}
  p {margin:5px 0}
  details {margin:0;min-width:7ch}
  pre {max-height:22rem;overflow:auto}
</style>
