<script>
  let { disabled, uploading, idle, onopen, expanded = $bindable(false) } = $props();
  let projectFiles = $state(), treeFiles = $state(), equipmentFiles = $state();
  let period = $state(10), initial = $state('zero'), watch = $state(''), manual = $state('');

  $effect(() => { if (idle) expanded = true; });

  function submit(event) {
    event.preventDefault();
    if (disabled || !projectFiles?.length || !(period > 0)) return;
    const data = new FormData();
    data.append('project', projectFiles[0]);
    if (treeFiles?.length) data.append('tree', treeFiles[0]);
    if (equipmentFiles?.length) data.append('equipment_model', equipmentFiles[0]);
    data.append('scan_ms', String(period));
    data.append('initial', initial);
    const devices = watch.trim().split(/[,\s]+/).filter(Boolean);
    if (devices.length) data.append('watch', [...new Set(devices)].join(','));
    if (manual.trim()) data.append('manual', manual.trim());
    onopen(data);
  }
</script>

<details bind:open={expanded}>
  <summary>原本を開く</summary>
  <form onsubmit={submit}>
    <label>標準 GX3<input type="file" accept=".gx3" bind:files={projectFiles} required></label>
    <label>対応する圧縮 GX3（任意）<input type="file" accept=".gx3" bind:files={treeFiles}></label>
    <label>スキャン周期（ms）<input type="number" min="0" step="any" required bind:value={period}></label>
    <label>初期化方式
      <select aria-label="初期化方式" bind:value={initial}>
        <option value="zero">ゼロ初期化</option><option value="dm">保存メモリ</option>
        <option value="dm+labels">保存メモリ＋ラベル</option><option value="latch">ラッチ</option>
        <option value="latch+labels">ラッチ＋ラベル</option>
      </select>
    </label>
    <details class="equipment-settings">
      <summary>監視・手動入力（任意）</summary>
      <label>ウォッチの初期登録<input bind:value={watch} placeholder="X58, X59, Y71"></label>
      <label>手動入力を許可する番地<input bind:value={manual} placeholder="M0, D100:E"></label>
      <small>複数の番地はカンマまたは空白で区切ります。</small>
    </details>
    <details class="equipment-settings">
      <summary>設備シミュレーション（任意）</summary>
      <label>設備設定ファイル<input type="file" accept=".json" bind:files={equipmentFiles}></label>
      {#if equipmentFiles?.length}
        <button type="button" onclick={() => equipmentFiles = new DataTransfer().files}>選択を解除</button>
      {/if}
    </details>
    <button class="primary" disabled={disabled || !projectFiles?.length || !(period > 0)}>{uploading ? '送信中…' : 'この原本を開く'}</button>
  </form>
</details>

<style>
  form {margin:14px 0}
  small {margin:-5px 0 12px}
  .equipment-settings {margin:0 0 12px}
  input[type=file] {font-size:12px}
</style>
