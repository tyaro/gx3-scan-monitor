<script>
  import ActionButton from './ActionButton.svelte';
  import Fbd from './Fbd.svelte';
  import LadderSheet from './LadderSheet.svelte';
  import { draftTargets, isDraftContact, ldContactKey } from './draft.js';

  let { sheet, history, busy, notice, error, onapply, onundo, onredo, onsave, onload, onview } = $props();
  const values = new Map();
  const payload = $derived(history.entries[history.cursor]);
  const targets = $derived(draftTargets(sheet));
  let selectedId = $state('');
  let composing = $state(false);
  let sourceScroll = $state(0);
  let fileInput = $state();
  let fieldError = $state('');
  const currentTarget = $derived(targets.get(selectedId) ?? targets.values().next().value);
  const source = $derived(payload.st ?? sheet.text ?? '');
  const lineHeight = 21;
  const lineCount = $derived.by(() => {
    let count = 1;
    for (let i = 0; i < source.length; i++) {
      if (source[i] === '\n' || (source[i] === '\r' && source[i + 1] !== '\n')) count++;
    }
    return count;
  });
  const firstLine = $derived(Math.min(lineCount - 1, Math.floor(sourceScroll / lineHeight)));
  const visibleLineCount = $derived(Math.min(lineCount - firstLine, 26));
  const preview = $derived.by(() => {
    if (sheet.language === 'LD') {
      return { ...sheet, rungs: sheet.rungs.map(rung => {
        if (rung.kind !== 'grid') return rung;
        return { ...rung, edges: rung.edges.map(edge => {
          if (!isDraftContact(edge)) return edge;
          const key = ldContactKey(rung, edge);
          const changed = payload.ld[key];
          return changed ? { ...edge, operation: changed.operation, operands: [changed.operand], devices: [changed.operand] } : edge;
        }) };
      }) };
    }
    if (sheet.language === 'FBD') {
      return { ...sheet, nodes: sheet.nodes.map(node => {
        const changed = payload.fbd[node.local_id];
        return changed ? { ...node, expression: changed.expression, device: null } : node;
      }) };
    }
    return sheet;
  });

  function select(id) {
    selectedId = id;
    fieldError = '';
  }

  function applyGraph(event) {
    event.preventDefault();
    const target = currentTarget;
    if (!target) return;
    const fields = new FormData(event.currentTarget);
    const operand = fields.get('operand').trim();
    if (!operand || operand.length > 256 || /[\r\n]/.test(operand)) {
      fieldError = 'オペランドを1行、256文字以内で入力してください。';
      return;
    }
    const language = sheet.language.toLowerCase();
    const changes = { ...payload[language] };
    if (language === 'ld') {
      const operation = fields.get('operation');
      if (operand === target.operand && operation === target.operation) delete changes[target.id];
      else changes[target.id] = { operand, operation };
    } else if (operand === target.expression) {
      delete changes[target.id];
    } else {
      changes[target.id] = { expression: operand };
    }
    fieldError = '';
    onapply({ ...payload, [language]: changes });
  }

  function applyText(event) {
    if (composing || event.isComposing) return;
    const newline = /\r\n|\r|\n/.exec(sheet.text)?.[0] ?? '\n';
    const text = event.currentTarget.value.replaceAll('\n', newline);
    if (!onapply({ ...payload, st: text === sheet.text ? null : text })) event.currentTarget.value = source;
  }

  function shortcut(event) {
    if (busy || composing || event.isComposing || event.keyCode === 229 || !(event.metaKey || event.ctrlKey) || event.altKey) return;
    const key = event.key.toLowerCase();
    if (key === 'z' || key === 'y') {
      if (event.target instanceof HTMLInputElement && !event.target.readOnly) return;
      event.preventDefault();
      if (key === 'y' || event.shiftKey) onredo();
      else onundo();
    }
    if (key === 's') {
      event.preventDefault();
      if (!busy) onsave();
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions (Editor shortcuts bubble from the focused control.) -->
<section class="draft-editor" aria-label="下書きエディタ" onkeydown={shortcut}>
  <div class="draft-toolbar" role="group" aria-label="下書き操作">
    <strong>下書き・未変換</strong>
    <ActionButton action="undo" label="元に戻す" disabled={busy || composing || history.cursor === 0} onclick={onundo}/>
    <ActionButton action="redo" label="やり直す" disabled={busy || composing || history.cursor >= history.entries.length - 1} onclick={onredo}/>
    <ActionButton action="save" label="下書きを保存" disabled={busy || composing} onclick={onsave}/>
    <ActionButton action="open" label="下書きを開く" disabled={busy || composing} onclick={() => fileInput.click()}/>
    <ActionButton action="view" label="原本を見る" disabled={busy || composing} onclick={onview}/>
    <input bind:this={fileInput} type="file" hidden accept=".json,application/json" onchange={event => {
      const file = event.currentTarget.files[0];
      event.currentTarget.value = '';
      if (file) onload(file);
    }}/>
  </div>
  {#if error}<p role="alert">{error}</p>{/if}
  {#if notice}<p role="status">{notice}</p>{/if}

  {#if sheet.language === 'ST'}
    <div class="st-draft">
      <div class="st-gutter" aria-hidden="true" style:min-width={(String(lineCount).length + 2) + 'ch'}>
        <div style:transform={'translateY(' + (firstLine * lineHeight - sourceScroll) + 'px)'}>
          {#each Array(visibleLineCount) as _, i}<span>{firstLine + i + 1}</span>{/each}
        </div>
      </div>
      <textarea aria-label="ST下書き本文" wrap="off" spellcheck="false" readonly={busy} value={source}
        oninput={applyText} oncompositionstart={() => composing = true}
        oncompositionend={event => { composing = false; applyText(event); }}
        onscroll={event => sourceScroll = event.currentTarget.scrollTop}></textarea>
    </div>
  {:else}
    {#if currentTarget}
      {@const target = currentTarget}
      {@const patch = payload[sheet.language.toLowerCase()][target.id]}
      <form class="draft-fields" onsubmit={applyGraph}>
        <label>編集対象
          <select aria-label="編集対象" value={target.id} onchange={event => select(event.currentTarget.value)}>
            {#each targets.values() as item (item.id)}<option value={item.id}>{item.label}</option>{/each}
          </select>
        </label>
        {#key target.id}
          {#if sheet.language === 'LD'}
            <label>接点種別<select aria-label="接点種別" name="operation" value={patch?.operation ?? target.operation}>
              <option value="A">a接点</option><option value="B">b接点</option>
            </select></label>
          {/if}
          <label>{sheet.language === 'LD' ? 'オペランド' : '出力先'}
            <input name="operand" required maxlength="256" disabled={busy} value={patch?.operand ?? patch?.expression ?? target.operand ?? target.expression}/>
          </label>
        {/key}
        <button type="submit" disabled={busy}>変更を適用</button>
      </form>
      {#if fieldError}<p role="alert">{fieldError}</p>{/if}
    {:else}
      <p>このシートに編集できる接点・出力変数がありません。</p>
    {/if}
    <div class="draft-graph">
      {#if sheet.language === 'LD'}
        <LadderSheet sheet={preview} points={values} draftSelection={currentTarget?.id} onselect={select}/>
      {:else}
        <Fbd sheet={preview} points={values} draftSelection={currentTarget?.id} onselect={select}/>
      {/if}
    </div>
  {/if}
</section>

<style>
  .draft-editor {padding:0;border:0;background:transparent}
  .draft-toolbar,.draft-fields {display:flex;align-items:center;gap:6px 8px;flex-wrap:wrap}
  .draft-toolbar {padding:2px 0 4px;border-bottom:1px solid var(--banto-border);margin-bottom:6px}
  .draft-fields button {min-height:30px;padding:3px 8px;font-size:12px}
  .draft-toolbar strong {font-size:12px;color:var(--banto-text-muted)}
  .draft-fields {align-items:end;margin-block:6px 12px}
  .draft-fields label {margin:0;font-size:12px}
  .draft-fields input,.draft-fields select {padding:3px 6px;min-height:30px}
  .st-draft {display:grid;grid-template-columns:auto minmax(0,1fr);height:clamp(14rem,50vh,32rem);
    border:1px solid var(--banto-border);border-radius:4px;overflow:hidden;background:var(--scan-canvas)}
  .st-gutter,textarea {font:13px/21px ui-monospace,monospace;padding-block:8px;tab-size:4}
  .st-gutter {overflow:hidden;min-width:4ch;padding-inline:8px;text-align:right;border-right:1px solid var(--banto-border);
    background:var(--banto-surface-subtle);color:var(--banto-text-muted);user-select:none}
  .st-gutter span {display:block}
  textarea {resize:none;width:100%;height:100%;border:0;padding-inline:10px;background:transparent;color:inherit}
  textarea:focus-visible {outline:2px solid var(--banto-primary);outline-offset:-2px}
</style>
