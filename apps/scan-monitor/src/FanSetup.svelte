<script>
  import { downloadFile } from './desktop.js';
  import { fanAnalogRoles, fanDefinition, fanRoles } from './fan-settings.js';
  let { draft = $bindable(), pickRole = $bindable(), onclose } = $props();
  let saving = $state(false), status = $state(''), error = $state('');
  const selected = $derived([...fanRoles, ...fanAnalogRoles].find(([role]) => role === pickRole)?.[1]);

  async function save(event) {
    event.preventDefault();
    if (saving) return;
    status = error = '';
    try {
      const text = JSON.stringify(fanDefinition(draft), null, 2) + '\n';
      saving = true;
      if (await downloadFile(new Blob([text], {type: 'application/json'}), 'fan.json')) {
        status = 'fan.json を保存しました。原本を開く画面の「設備シミュレーション」で選んでください。';
      }
    } catch (reason) {
      error = reason.message;
    } finally {
      saving = false;
    }
  }
</script>

<section class="fan-setup" aria-label="送風機の割付">
  <header><strong>送風機の割付</strong><button type="button" onclick={onclose}>閉じる</button></header>
  <form onsubmit={save} oninput={() => { error = status = ''; }}>
    {#snippet binding(role, label, placeholder)}
      <div>
        <label for={'fan-' + role}>{label}</label>
        <div class="field">
          <input id={'fan-' + role} bind:value={draft[role]} spellcheck="false" autocomplete="off" {placeholder}>
          <button type="button" aria-label={label + 'を回路から選択'} aria-pressed={pickRole === role}
            onclick={() => { pickRole = pickRole === role ? null : role; error = status = ''; }}>回路から選択</button>
        </div>
      </div>
    {/snippet}
    <div class="bindings">
      {#each fanRoles as [role, label] (role)}
        {@render binding(role, label, role === 'feedback' ? 'X0' : 'M0')}
      {/each}
      <div>
        <label for="fan-delay">始動遅れ（ms）</label>
        <input id="fan-delay" type="number" min="0" max="60000" step="1" required bind:value={draft.delay_ms}>
      </div>
    </div>
    {#if draft.module_analog}
      <p>入力ユニットを使うアナログ割付は設定ファイルで編集します。</p>
    {:else}
      <label class="toggle"><input type="checkbox" bind:checked={draft.analog_enabled}
        onchange={() => { if (!draft.analog_enabled && fanAnalogRoles.some(([role]) => role === pickRole)) pickRole = null; }}>
        周波数と電流を模擬する</label>
    {/if}
    {#if draft.analog_enabled}
      <div class="bindings">
        {#each fanAnalogRoles as [role, label] (role)}
          {@render binding(role, label, 'D100:E')}
        {/each}
        <div><label for="fan-rated-hz">定格周波数（Hz）</label>
          <input id="fan-rated-hz" type="number" min="0" step="any" required bind:value={draft.rated_hz}></div>
        <div><label for="fan-rated-amps">定格電流（A）</label>
          <input id="fan-rated-amps" type="number" min="0" step="any" required bind:value={draft.rated_amps}></div>
        <div><label for="fan-ramp">周波数の追従速度（Hz/s）</label>
          <input id="fan-ramp" type="number" min="0" step="any" required bind:value={draft.ramp_hz_per_sec}></div>
      </div>
    {/if}
    {#if selected}<p role="status">{selected}に使う信号をラダーまたはFBDで選んでください。</p>{/if}
    <button class="primary" disabled={saving}>設定ファイルを保存</button>
    {#if error}<p role="alert">{error}</p>{/if}
    {#if status}<p role="status">{status}</p>{/if}
  </form>
</section>

<style>
  .fan-setup {flex:none;max-height:55%;overflow:auto;padding:8px 12px;border-bottom:1px solid var(--banto-border);background:var(--banto-surface)}
  header {display:flex;align-items:center;justify-content:space-between}
  .bindings {display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%, 178px),1fr));gap:6px 10px}
  .field {display:flex;align-items:center;gap:4px}
  .field input {width:0;flex:1;min-width:0}
  form {display:block;margin:4px 0}
  label,p {display:block;margin:3px 0}
  label.toggle {display:flex;align-items:center;gap:6px;margin:7px 0}
  p {font-size:12px}
  button {margin-top:3px;white-space:nowrap}
  button[aria-pressed=true] {border-color:var(--banto-primary);color:var(--banto-primary)}
</style>
