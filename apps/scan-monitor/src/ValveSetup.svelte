<script>
  import { downloadFile } from './desktop.js';

  let { model, onclose } = $props();
  let command = $state(''), opening = $state(''), measurement = $state('');
  let travel_ms = $state(2000), measurement_min = $state(0), measurement_max = $state(100);
  let saving = $state(false), saved = $state(false), error = $state('');

  $effect(() => {
    command = model?.command ?? '';
    opening = model?.opening ?? '';
    measurement = model?.measurement ?? '';
    travel_ms = model?.travel_ms ?? 2000;
    measurement_min = model?.measurement_min ?? 0;
    measurement_max = model?.measurement_max ?? 100;
  });

  async function save(event) {
    event.preventDefault();
    error = '';
    saved = false;
    const addresses = [command, opening, measurement].map(name => name.trim().toUpperCase());
    const spans = addresses.map(name => {
      const match = /^(D)(\d+):E$|^(W)([0-9A-F]+):E$/.exec(name);
      return match && [match[1] ?? match[3], Number.parseInt(match[2] ?? match[4], match[1] ? 10 : 16)];
    });
    if (spans.some(span => !span || !Number.isSafeInteger(span[1]) || span[1] >= 0xffffffff)) {
      error = '開度指令・実開度・計測値はDまたはWのREAL番地で指定してください。';
      return;
    }
    if (spans.some(([area, start], i) => spans.slice(0, i).some(([other, offset]) => area === other && Math.abs(start - offset) < 2))) {
      error = '開度指令・実開度・計測値の番地が重複しています。';
      return;
    }
    if (![measurement_min, measurement_max].every(Number.isFinite) || measurement_min > measurement_max) {
      error = '計測値の下限・上限を昇順で指定してください。';
      return;
    }
    saving = true;
    try {
      const [command, opening, measurement] = addresses;
      const settings = { version: 1, command, opening, measurement, travel_ms, measurement_min, measurement_max };
      saved = await downloadFile(new Blob([JSON.stringify(settings, null, 2) + '\n'], { type: 'application/json' }), 'valve.json');
    } catch (reason) {
      error = reason.message;
    } finally {
      saving = false;
    }
  }
</script>

<section aria-label="バルブの割付">
  <header><strong>バルブの割付</strong><button onclick={onclose}>閉じる</button></header>
  <form onsubmit={save} oninput={() => { saved = false; error = ''; }}>
    <div class="fields">
      <label>開度指令（%）<input bind:value={command} required placeholder="D100:E" spellcheck="false"></label>
      <label>実開度（%）<input bind:value={opening} required placeholder="D102:E" spellcheck="false"></label>
      <label>計測値<input bind:value={measurement} required placeholder="D104:E" spellcheck="false"></label>
      <label>全開時間（ms）<input type="number" min="1" max="600000" step="1" required bind:value={travel_ms}></label>
      <label>計測値の下限<input type="number" step="any" required bind:value={measurement_min}></label>
      <label>計測値の上限<input type="number" step="any" required bind:value={measurement_max}></label>
    </div>
    <button class="primary" disabled={saving}>バルブ設定を保存</button>
    {#if error}<p role="alert">{error}</p>{/if}
    {#if saved}<p role="status">原本を開く画面の「設備シミュレーション」で保存した設定を選んでください。</p>{/if}
  </form>
</section>

<style>
  section {flex:none;max-height:55%;overflow:auto;padding:8px 12px;border-bottom:1px solid var(--banto-border);background:var(--banto-surface)}
  header {display:flex;align-items:center;justify-content:space-between}
  .fields {display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%, 178px),1fr));gap:6px 10px}
  label {display:block}
  form {margin:4px 0}
  p {font-size:12px}
</style>
