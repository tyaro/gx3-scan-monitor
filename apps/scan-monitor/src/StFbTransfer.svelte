<script>
  import { downloadFile } from './desktop.js';

  const api = '/api/v1/st-fb';
  const verdicts = { passed: '合格', failed: '不合格', rejected: '読戻し不可', error: '試走中断' };
  const actions = { generate: '生成中…', readback: '読戻し中…', test: '8ケースを実行中…' };
  let dialog = $state();
  let available = $state(null), busy = $state(''), problem = $state('');
  let saved = $state(false);
  let generated = $state(null), checked = $state(null), result = $state(null);
  let standard = $state(null), compressed = $state(null);
  const canRun = $derived(available === true && !!standard && !!compressed && !busy);

  async function response(url, options) {
    const reply = await fetch(url, { cache: 'no-store', ...options });
    if (!reply.ok) {
      const error = await reply.json().catch(() => null);
      throw new Error(error?.error || `HTTP ${reply.status}`);
    }
    return reply;
  }

  async function show() {
    dialog.showModal();
    if (available !== true) {
      try {
        available = (await (await response(`${api}/status`)).json()).available;
      } catch (error) {
        problem = error.message;
        available = false;
      }
    }
  }

  function select(kind, event) {
    const file = event.currentTarget.files[0] ?? null;
    if (kind === 'standard') standard = file;
    else compressed = file;
    checked = null;
    result = null;
    problem = '';
  }

  async function run(operation) {
    if (busy || (operation !== 'generate' && !canRun)) return;
    busy = actions[operation];
    problem = '';
    saved = false;
    try {
      let body;
      if (operation !== 'generate') {
        checked = null;
        result = null;
        body = new FormData();
        body.append('standard', standard);
        body.append('compressed', compressed);
      } else {
        generated = null;
      }
      const data = await (await response(`${api}/${operation}`, { method: 'POST', body })).json();
      if (operation === 'generate') generated = data;
      else if (operation === 'readback') checked = data;
      else {
        result = data;
        checked = data.readback;
      }
    } catch (error) {
      problem = error.message;
    } finally {
      busy = '';
    }
  }

  async function save(file) {
    if (busy) return;
    busy = 'ファイル取得中…';
    problem = '';
    saved = false;
    try {
      const reply = await response(file.url);
      saved = await downloadFile(await reply.blob(), file.file.split('/').at(-1));
    } catch (error) {
      problem = error.message;
    } finally {
      busy = '';
    }
  }
</script>

<button type="button" onclick={show}>ST FB移植試験</button>

<dialog bind:this={dialog} aria-labelledby="st-fb-transfer-title">
  <header>
    <div>
      <h2 id="st-fb-transfer-title">ST FB移植試験</h2>
      <p>R08ENCPU · <code>FB_AddOne</code></p>
    </div>
    <button type="button" onclick={() => dialog.close()}>閉じる</button>
  </header>

  {#if available === null}<p role="status">実行環境を確認中…</p>{/if}
  {#if available === false}
    <p role="alert">部品試験を使うには、新しいSCAN-MONITORとRustホストで起動してください。</p>
  {/if}
  {#if busy}<p class="feedback" role="status">{busy}</p>{/if}
  {#if saved}<p class="feedback" role="status">ファイルを保存しました。</p>{/if}
  {#if problem}<p class="feedback problem" role="alert">{problem}</p>{/if}

  <section aria-labelledby="st-fb-generate-title">
    <h3 id="st-fb-generate-title">FBを生成</h3>
    <div class="actions">
      <button type="button" disabled={!available || !!busy} onclick={() => run('generate')}>生成する</button>
      {#if generated}
        <button type="button" disabled={!!busy} onclick={() => save(generated.artifacts.project)}>生成元GX3を保存</button>
        <button type="button" disabled={!!busy} onclick={() => save(generated.artifacts.body)}>FBのST本文を保存</button>
        <button type="button" disabled={!!busy} onclick={() => save(generated.artifacts.harness)}>試験用STを保存</button>
      {/if}
    </div>
    {#if generated}<p role="status">生成済み。GX Works3で移植できます。</p>{/if}
  </section>

  <section aria-labelledby="st-fb-rebuild-title">
    <h3 id="st-fb-rebuild-title">GX Works3でコピー・全変換</h3>
    <p>別のR08ENCPUプロジェクトにFBをコピーします。スキャン実行のSTプログラムに、型 <code>FB_AddOne</code>、クラス <code>VAR</code> の <code>TransferProbe</code> を宣言し、試験用STを追加して全変換します。同じプロジェクトを標準と圧縮で保存してください。</p>
    <div class="files">
      <label>変換後の標準GX3<input type="file" accept=".gx3" disabled={!available || !!busy} onchange={event => select('standard', event)}></label>
      <label>変換後の圧縮GX3<input type="file" accept=".gx3" disabled={!available || !!busy} onchange={event => select('compressed', event)}></label>
    </div>
    <div class="actions">
      <button type="button" disabled={!canRun} onclick={() => run('readback')}>GX3を読み戻す</button>
      <button type="button" class="primary" disabled={!canRun} onclick={() => run('test')}>8ケースを実行</button>
    </div>
    {#if checked}
      <details>
        <summary>読戻し済み · {checked.cpu} · GX Works3 {checked.gx_works3_version ?? '版不明'}</summary>
        <p>FBのMIL {checked.mil_rows} 件／呼出し元のMIL {checked.caller_mil_rows} 件</p>
        <pre>{checked.fb_st}</pre>
        <pre>{checked.caller_st}</pre>
      </details>
    {/if}
  </section>

  {#if result}
    <section aria-labelledby="st-fb-result-title">
      <h3 id="st-fb-result-title">試験結果</h3>
      <p role="status"><strong class:problem={result.status !== 'passed'}>{verdicts[result.status]}</strong>
        {#if result.cases.length} · {result.cases.filter(row => row.passed).length}/{result.cases.length} ケース{/if}
      </p>
      {#if result.error}<p class="problem">{result.error}</p>{/if}
      {#if result.cases.length}
        <div class="table-scroll">
          <table>
            <thead><tr><th scope="col">ケース</th><th scope="col">END</th><th scope="col">時刻（ms）</th><th scope="col">入力指定</th><th scope="col">入力実測</th><th scope="col">出力期待</th><th scope="col">出力実測</th><th scope="col">判定</th></tr></thead>
            <tbody>
              {#each result.cases as row (row.end)}
                <tr><th scope="row">{row.name}</th><td>{row.end}</td><td>{row.time_ms}</td><td>{row.input_expected}</td><td>{row.input_actual ?? '—'}</td><td>{row.output_expected}</td><td>{row.output_actual ?? '—'}</td><td class:problem={!row.passed}>{row.passed ? '合格' : '不合格'}</td></tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
      {#if result.artifacts.report}
        <button type="button" disabled={!!busy} onclick={() => save(result.artifacts.report)}>成績書を保存</button>
      {/if}
    </section>
  {/if}
</dialog>

<style>
  dialog { box-sizing:border-box; width:min(880px,calc(100% - 24px)); max-height:calc(100% - 24px); padding:18px; border:1px solid var(--banto-border); border-radius:10px; color:var(--banto-text,#1f2937); background:var(--banto-surface); }
  dialog::backdrop { background:#101c2b88 }
  header { display:flex; align-items:flex-start; justify-content:space-between; gap:12px }
  h2,h3 { margin:0 0 6px }
  p { margin:5px 0 10px; overflow-wrap:anywhere }
  section { padding:12px; margin-top:12px }
  .files { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(230px,100%),1fr)); gap:10px; margin-bottom:10px }
  label,input { display:block; max-width:100% }
  input { box-sizing:border-box; margin-top:3px; font-size:12px }
  details { margin-top:10px }
  pre { overflow:auto; background:var(--banto-surface-subtle); padding:8px }
  .feedback { padding:6px 10px; background:var(--banto-surface-subtle); border-radius:6px }
  .problem { color:var(--banto-danger,#b91c1c) }
  .table-scroll { overflow:auto; margin-bottom:10px }
  th,td { white-space:nowrap }
</style>
