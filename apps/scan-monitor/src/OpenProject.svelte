<script>
  let { disabled, uploading, idle, onopen } = $props();
  let projectFiles = $state(), treeFiles = $state(), fanFiles = $state(), valveFiles = $state();
  let period = $state(10), initial = $state('zero'), watch = $state('');
  let expanded = $state(false);

  $effect(() => { if (idle) expanded = true; });

  function submit(event) {
    event.preventDefault();
    if (disabled || !projectFiles?.length || !(period > 0)) return;
    const data = new FormData();
    data.append('project', projectFiles[0]);
    if (treeFiles?.length) data.append('tree', treeFiles[0]);
    if (fanFiles?.length) data.append('fan_model', fanFiles[0]);
    if (valveFiles?.length) data.append('valve_model', valveFiles[0]);
    data.append('scan_ms', String(period));
    data.append('initial', initial);
    const devices = watch.trim().split(/[,\s]+/).filter(Boolean);
    if (devices.length) data.append('watch', [...new Set(devices)].join(','));
    onopen(data);
  }
</script>

<details bind:open={expanded}>
  <summary>原本を開く</summary>
  <form onsubmit={submit}>
    <label>標準 GX3<input type="file" accept=".gx3" bind:files={projectFiles} required></label>
    <label>対応する圧縮 GX3（任意）<input type="file" accept=".gx3" bind:files={treeFiles}></label>
    <label>送風機の設定ファイル（任意）<input type="file" accept=".json" bind:files={fanFiles}></label>
    <label>バルブの設定ファイル（任意）<input type="file" accept=".json" bind:files={valveFiles}></label>
    <label>スキャン周期（ms）<input type="number" min="0" step="any" required bind:value={period}></label>
    <label>初期化方式
      <select aria-label="初期化方式" bind:value={initial}>
        <option value="zero">ゼロ初期化</option><option value="dm">保存メモリ</option>
        <option value="dm+labels">保存メモリ＋ラベル</option><option value="latch">ラッチ</option>
        <option value="latch+labels">ラッチ＋ラベル</option>
      </select>
    </label>
    <label>監視点（任意）<input bind:value={watch} placeholder="X58, X59, Y71" aria-describedby="watch-hint"></label>
    <small id="watch-hint">複数の番地はカンマまたは空白で区切ります。</small>
    <button class="primary" disabled={disabled || !projectFiles?.length || !(period > 0)}>{uploading ? '送信中…' : 'この原本を開く'}</button>
  </form>
</details>

<style>
  form {margin:14px 0}
  small {margin:-5px 0 12px}
  input[type=file] {font-size:12px}
</style>
