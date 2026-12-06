<script>
  import { untrack } from 'svelte';
  import { desktop, desktopInvoke, downloadFile } from './desktop.js';
  let { preview, restoredScans, busy, links, onstage, onstageDesktop, onactivate } = $props();
  let files = $state([]);
  let trees = $state([]);
  let inputs = $state([]);
  let period = $state(10);
  let cycle = $state(10);
  let initial = $state('zero');
  let resume = $state(null);
  let changed = $state(false);
  let expanded = $state(untrack(() => !preview));
  let fileWorking = $state(false);
  let errors = $state([]);
  let notice = $state('');
  let presetInput = $state();
  const locked = $derived(busy || fileWorking);
  const validCount = $derived(files.length >= 2 && files.length <= 16);
  const nameOf = file => desktop ? file.path.split('/').at(-1) : file.name;

  function selectFiles(event) {
    files = Array.from(event.currentTarget.files);
    trees = [];
    inputs = [];
    changed = true;
  }

  function setup() {
    return { version: 1, scan_ms: period, cycle_ms: cycle, initial,
      stations: files.map((project, index) => ({ project, tree: trees[index] ?? null, inputs: inputs[index] ?? null }))
    };
  }

  async function fileAction(action) {
    if (locked) return;
    fileWorking = true;
    notice = '';
    try { await action(); }
    catch (error) { errors = [error.message]; }
    finally { fileWorking = false; }
  }

  async function choose(kind, index) {
    await fileAction(async () => {
      const selected = await desktopInvoke('pick_multi_files', { kind });
      if (!selected.length) return;
      if (kind === 'projects') {
        files = selected;
        trees = [];
        inputs = [];
        errors = [];
      } else if (kind === 'checkpoint') resume = selected[0];
      else {
        const targets = kind === 'project' ? files : kind === 'tree' ? trees : inputs;
        targets[index] = selected[0];
        if (errors.length && validCount) errors = await desktopInvoke('validate_multi_setup', { setup: setup() });
      }
      changed = true;
    });
  }

  async function loadPreset(event) {
    const file = event.currentTarget.files[0];
    event.currentTarget.value = '';
    if (!file) return;
    await fileAction(async () => {
      if (file.size > 128 * 1024) throw new Error('試走構成のファイルサイズは128 KiBまでです。');
      let data;
      try { data = JSON.parse(await file.text()); }
      catch { throw new Error('試走構成をJSONとして読み取れません。'); }
      if (data?.version !== 1) throw new Error('この試走構成のバージョンには対応していません。');
      notice = '試走構成に登録されたファイルを確認しています。';
      const issues = await desktopInvoke('validate_multi_setup', { setup: data });
      files = data.stations.map(station => station.project);
      trees = data.stations.map(station => station.tree);
      inputs = data.stations.map(station => station.inputs);
      period = data.scan_ms;
      cycle = data.cycle_ms;
      initial = data.initial;
      errors = issues;
      changed = expanded = true;
      notice = issues.length ? '' : '試走構成を読み込みました。';
    });
  }

  async function savePreset() {
    await fileAction(async () => {
      const data = setup();
      errors = await desktopInvoke('validate_multi_setup', { setup: data });
      if (errors.length) return;
      const blob = new Blob([JSON.stringify(data, null, 2) + '\n'], { type:'application/json' });
      if (await downloadFile(blob, 'scan-monitor-multi.gx3cfg.json')) notice = '試走構成を保存しました。';
    });
  }

  async function removeSource(target, index) {
    target[index] = null;
    changed = true;
    if (errors.length && validCount) await fileAction(async () => {
      errors = await desktopInvoke('validate_multi_setup', { setup: setup() });
    });
  }

  async function submit(event) {
    event.preventDefault();
    if (locked || !validCount) return;
    if (desktop) {
      errors = [];
      if (await onstageDesktop(setup(), resume)) {
        changed = false;
        expanded = false;
      }
      return;
    }
    const form = new FormData();
    form.append('scan_ms', String(period));
    form.append('cycle_ms', String(cycle));
    form.append('initial', initial);
    if (resume) form.append('checkpoint', resume);
    files.forEach((file, index) => {
      form.append('project', file);
      if (trees[index]) form.append('tree', trees[index]);
      if (inputs[index]) form.append('inputs', inputs[index]);
    });
    if (await onstage(form)) {
      changed = false;
      expanded = false;
    }
  }
</script>

<section class="multi-source" aria-label="複数GX3の読込み">
  <div class="setup-bar">
    <strong>{preview ? 'リンク構成の確認' : '複数GX3を開く'}</strong>
    {#if desktop}
      <button type="button" disabled={locked} onclick={() => presetInput.click()}>試走構成を開く</button>
      <input type="file" hidden bind:this={presetInput} accept=".json" onchange={loadPreset}/>
      <button type="button" disabled={locked || !validCount} onclick={savePreset}>試走構成を保存</button>
    {/if}
    {#if preview}
      <span>{links ? `自動復元した経路 ${links} 件` : '自動復元したリンク経路なし'}</span>
      {#if restoredScans !== null}<span>全局の完了スキャン {restoredScans} から再開</span>{/if}
      <button class="primary" disabled={locked || changed} onclick={() => onactivate(preview)}>
        {links ? 'この構成で試走を準備' : 'リンクなしで試走を準備'}
      </button>
    {/if}
  </div>
  {#if errors.length}
    <ul class="file-errors" role="alert">{#each errors as error}<li>{error}</li>{/each}</ul>
  {:else if notice}<p role="status">{notice}</p>{/if}
  <details bind:open={expanded}>
    <summary>{preview ? '原本と試走設定を選び直す' : '原本と試走設定'}</summary>
    <form onsubmit={submit} oninput={() => changed = true}>
      {#if desktop}
        <button type="button" disabled={locked} onclick={() => choose('projects')}>標準GX3を2〜16局分選択</button>
      {:else}
        <label>標準GX3を2〜16局分選択
          <input type="file" accept=".gx3" multiple required disabled={locked} onchange={selectFiles}/>
        </label>
      {/if}
      {#if files.length && (files.length < 2 || files.length > 16)}
        <p role="alert">標準GX3を2〜16ファイル選択してください。</p>
      {:else if files.length}
        <ul class="source-selection">
          {#each files as file, index}
            <li><strong>{nameOf(file)}</strong>
              {#if desktop}
                <div class="source-actions">
                  <button type="button" disabled={locked} aria-label={'標準GX3 · ' + nameOf(file)} onclick={() => choose('project', index)}>原本を選び直す</button>
                  <button type="button" disabled={locked} aria-label={'圧縮GX3 · ' + nameOf(file)} onclick={() => choose('tree', index)}>{trees[index] ? nameOf(trees[index]) : '圧縮GX3（任意）'}</button>
                  {#if trees[index]}<button type="button" disabled={locked} aria-label={'圧縮GX3を外す · ' + nameOf(file)}
                    onclick={() => removeSource(trees, index)}>×</button>{/if}
                  <button type="button" disabled={locked} aria-label={'試走入力 · ' + nameOf(file)} onclick={() => choose('inputs', index)}>{inputs[index] ? nameOf(inputs[index]) : '試走入力（任意）'}</button>
                  {#if inputs[index]}<button type="button" disabled={locked} aria-label={'試走入力を外す · ' + nameOf(file)}
                    onclick={() => removeSource(inputs, index)}>×</button>{/if}
                </div>
              {:else}
                <label>圧縮GX3（任意）
                  <input type="file" aria-label={'圧縮GX3 · ' + file.name} accept=".gx3" disabled={locked}
                    onchange={event => trees[index] = event.currentTarget.files[0]}/>
                </label>
                <label>試走入力 .txt（任意）
                  <input type="file" aria-label={'試走入力 · ' + file.name} accept=".txt" disabled={locked}
                    onchange={event => inputs[index] = event.currentTarget.files[0]}/>
                </label>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
      <div class="setup-settings">
        <label>各局のスキャン周期（ms）<input type="number" min="0.000001" step="any" required disabled={locked} bind:value={period}></label>
        <label>リンク周期（ms）<input type="number" min="1" step="1" required disabled={locked} bind:value={cycle}></label>
        <label>初期化方式
          <select aria-label="初期化方式" bind:value={initial} disabled={locked}>
            <option value="zero">ゼロ初期化</option><option value="dm">保存メモリ</option>
            <option value="dm+labels">保存メモリ＋ラベル</option><option value="latch">ラッチ</option>
            <option value="latch+labels">ラッチ＋ラベル</option>
          </select>
        </label>
        {#if desktop}
          <div class="source-actions">
            <button type="button" disabled={locked} aria-label="全局の状態ファイル（任意）" onclick={() => choose('checkpoint')}>{resume ? nameOf(resume) : '全局の状態ファイル（任意）'}</button>
            {#if resume}<button type="button" disabled={locked} aria-label="状態ファイルを外す"
              onclick={() => { resume = null; changed = true; }}>×</button>{/if}
          </div>
        {:else}
          <label>全局の状態ファイル（任意）
            <input type="file" accept=".gx3state" disabled={locked}
              onchange={event => resume = event.currentTarget.files[0] ?? null}/>
          </label>
        {/if}
      </div>
      <button class="primary" disabled={locked || !validCount}>
        {busy ? '原本を確認中…' : 'リンク構成を確認'}
      </button>
    </form>
  </details>
</section>

<style>
  .multi-source {padding:8px 12px}
  .setup-bar,.setup-settings {display:flex;align-items:center;gap:8px 14px;flex-wrap:wrap}
  .setup-bar button.primary {margin-inline-start:auto}
  details {margin-block:6px 0}
  form {margin-block:8px;max-width:62rem}
  .source-selection {margin:0 0 8px;padding:0;list-style:none;display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,18rem),1fr));gap:3px 12px}
  .source-selection label {margin:0;font-size:12px;overflow-wrap:anywhere}
  .source-actions {display:flex;align-items:center;flex-wrap:wrap;gap:3px}
  .source-actions button,.setup-bar button:not(.primary) {min-height:28px;padding:2px 7px;font-size:12px}
  .file-errors {color:var(--banto-danger,#a51d28);overflow-wrap:anywhere}
</style>
