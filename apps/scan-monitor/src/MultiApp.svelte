<script>
  import { onMount, tick } from 'svelte';
  import { ConfirmHost, createConfirmStore, Tabs } from '@banto/ui';
  import DeviceMonitor from './DeviceMonitor.svelte';
  import { desktop, desktopInvoke, downloadFile } from './desktop.js';
  import DockWorkspace from './DockWorkspace.svelte';
  import Fbd from './Fbd.svelte';
  import LadderSheet from './LadderSheet.svelte';
  import OpenMultiProjects from './OpenMultiProjects.svelte';
  import St from './St.svelte';

  const api = '/api/v1/multi';
  const confirmations = createConfirmStore();
  const titles = { project: '局', circuit: 'CC-Link IE 経路', monitor: '局の監視値', history: '転送履歴', input: '診断' };
  const states = { loading: '読込み中', idle: '原本未選択', preview: '構成確認中', paused: '一時停止', running: '運転中', completed: '試走完了', failed: '試走停止', closed: '終了' };
  let frame = $state({ state: 'loading', cursor: 0, stations: [], links: [] });
  let stationName = $state('');
  let routeKey = $state('');
  let busy = $state(false);
  let historyBusy = $state(false);
  let problem = $state('');
  let notice = $state('');
  let connection = $state('');
  let trace = $state(null);
  let references = $state(null), circuitProblem = $state(''), circuitBusy = $state(false);
  let documents = $state([]), view = $state('route');
  let searchSequence = 0, sheetSequence = 0;
  const emptyValues = new Map();
  const documentTabs = $derived([{ id:'route', label:'リンク経路' }, ...documents.map(doc => ({
    id:doc.id, label:`${doc.station} · ${doc.sheet.title}`, closable:true
  }))]);
  let stream;
  const configuring = $derived(frame.state === 'idle' || frame.state === 'preview');
  const projects = $derived(new Map((frame.projects ?? []).map(project => [project.name, project])));

  const key = (link) => [link.network, link.link, link.source.station ?? link.source].join(':');
  const scan = (number) => number == null ? 'スキャン未完了' : `スキャン ${number}`;
  const ms = (ns) => ns == null ? '—' : `${ns / 1e6} ms`;
  const value = (v) => v ?? '—';
  let stations = $derived(frame.stations ?? []);
  let links = $derived(frame.links ?? []);
  const linksByNetwork = $derived(Map.groupBy(links, link => link.network));
  let bindings = $derived(frame.input_traces ?? []);
  let route = $derived(links.find((link) => key(link) === routeKey)
    ?? links.find((link) => bindings.some((probe) => probe.station === link.source.station && probe.output === link.source.device))
    ?? links[0]);
  let station = $derived(stations.find((item) => item.name === stationName)
    ?? stations.find((item) => item.name === route?.source.station) ?? stations[0]);
  let probes = $derived(bindings.filter((probe) => probe.station === route?.source.station && probe.output === route?.source.device)
    .map((probe) => {
      const owner = stations.find((item) => item.name === probe.station);
      return { ...probe, end: owner?.end, point: owner?.points.find((p) => p.name === probe.input) };
    }));
  let sends = $derived(route && trace ? trace.ticks.flatMap((tick) => tick.transfers
    .filter((send) => key(send) === key(route)).map((send) => ({ ...send, time_ns: tick.time_ns, cursor: tick.cursor }))).reverse() : []);

  onMount(() => {
    stream = new EventSource(`${api}/events`);
    stream.addEventListener('multi', (event) => {
      frame = JSON.parse(event.data);
      connection = '';
    });
    stream.onerror = () => { connection = '多局試走への接続が切れました。再接続しています。'; };
    window.addEventListener('scan-monitor:close', close);
    return () => {
      window.removeEventListener('scan-monitor:close', close);
      stream.close();
    };
  });

  async function read(response) {
    if (!response.ok) {
      const body = await response.json().catch(() => ({}));
      throw new Error(body.error ?? `要求に失敗しました (${response.status})`);
    }
    return response.json();
  }

  async function configure(request) {
    if (busy) return false;
    busy = true;
    problem = '';
    try {
      await request();
      return true;
    } catch (error) {
      problem = error.message;
      return false;
    } finally {
      busy = false;
    }
  }

  async function postSetup(path, options) {
    await read(await fetch(api + path, { method: 'POST', ...options }));
  }

  function stationPath(name) {
    return api + '/stations/' + encodeURIComponent(name);
  }

  async function findCircuits(name, device = '') {
    const request = ++searchSequence;
    sheetSequence++;
    stationName = name;
    view = 'route';
    references = null;
    circuitProblem = '';
    circuitBusy = true;
    try {
      const suffix = device ? '/' + encodeURIComponent(device) : '';
      const found = await read(await fetch(stationPath(name) + '/references' + suffix, { cache:'no-store' }));
      if (request !== searchSequence) return;
      if (found.station !== name) throw new Error('局と回路の応答が一致しません。');
      references = { ...found, device };
      if (device && found.sheets.length === 1) await openCircuit(found.sheets[0], references);
    } catch (error) {
      if (request === searchSequence) circuitProblem = error.message;
    } finally {
      if (request === searchSequence) circuitBusy = false;
    }
  }

  async function openCircuit(match, found) {
    const request = ++sheetSequence;
    const id = JSON.stringify([found.station, found.sha256, match.id]);
    circuitProblem = '';
    const existing = documents.find(doc => doc.id === id);
    try {
      const sheet = existing?.sheet ?? await read(await fetch(stationPath(found.station) + '/sheets/' +
        encodeURIComponent(found.sha256) + '/' + encodeURIComponent(match.id), { cache:'no-store' }));
      if (request !== sheetSequence) return;
      if (sheet.id !== match.id || sheet.project_sha256 !== found.sha256) throw new Error('原本とシートの版が一致しません。');
      const document = { id, station: found.station, sheet, devices: match.devices ?? [] };
      documents = existing ? documents.map(doc => doc.id === id ? document : doc) : [...documents, document];
      view = id;
    } catch (error) {
      if (request === sheetSequence) circuitProblem = error.message;
    }
  }

  function closeCircuit(id) {
    documents = documents.filter(doc => doc.id !== id);
  }

  function scrollToReference(node, devices) {
    function reveal() {
      tick().then(() => node.querySelector('[data-route-reference]')?.scrollIntoView({ block:'nearest', inline:'nearest' }));
    }
    if (devices.length) reveal();
    return { update: next => { if (next.length) reveal(); } };
  }

  async function operate(action) {
    busy = true;
    problem = '';
    try {
      await read(await fetch(`${api}/commands`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ action, expected_cursor: frame.cursor })
      }));
    } catch (error) {
      problem = error.message;
    } finally {
      busy = false;
    }
  }

  async function loadHistory() {
    historyBusy = true;
    problem = '';
    try {
      trace = await read(await fetch(`${api}/trace`));
    } catch (error) {
      problem = error.message;
    } finally {
      historyBusy = false;
    }
  }

  function markClosed() {
    stream.close();
    connection = '';
    frame = { ...frame, state: 'closed' };
  }

  async function saveCheckpoint(saveAndExit = false) {
    if (busy || !frame.checkpoint_available) return;
    const cursor = frame.cursor;
    if (saveAndExit) {
      const message = '全局の確定状態を保存してローカルホストを終了しますか？';
      const confirmed = desktop ? await confirmations.confirm({
        title:'状態を保存して終了', message, confirmLabel:'保存して終了'
      }) : window.confirm(message);
      if (!confirmed || busy || !frame.checkpoint_available || frame.cursor !== cursor) return;
    }
    busy = true;
    problem = notice = '';
    try {
      const response = await fetch(`${api}/checkpoint`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ expected_cursor: cursor, save_and_exit: saveAndExit })
      });
      if (!response.ok) await read(response);
      if (saveAndExit) {
        markClosed();
      } else {
        const saved = await downloadFile(await response.blob(), `scan-multi-${cursor}.gx3state`);
        if (desktop && saved) notice = '全局の状態ファイルを保存しました。';
      }
    } catch (error) {
      problem = error.message;
    } finally {
      busy = false;
    }
  }

  async function close() {
    if (busy || frame.state === 'closed' || confirmations.current) return;
    if (desktop && !(await confirmations.confirm({
      title:'多局試走を終了', message:'このウィンドウの全局の試走を終了しますか？', confirmLabel:'終了'
    }))) return;
    busy = true;
    problem = '';
    try {
      const response = await fetch('/api/v1/shutdown', { method: 'POST' });
      if (!response.ok) await read(response);
      markClosed();
    } catch (error) {
      problem = error.message;
    } finally {
      busy = false;
    }
  }
</script>

{#if desktop}<ConfirmHost store={confirmations}/>{/if}

<header class="brand"><span>SCAN-monitor</span><span>多局試走</span></header>
<main class="workspace">
  <section class="toolbar" aria-label="多局試走の操作">
    <div class="controls">
      {#if !configuring}
      <button onclick={() => operate('step')} disabled={busy || frame.state !== 'paused'}>1回送り</button>
      <button onclick={() => operate('run')} disabled={busy || frame.state !== 'paused'}>連続運転</button>
      <button onclick={() => operate('pause')} disabled={busy || frame.state !== 'running'}>一時停止</button>
      <button onclick={() => saveCheckpoint()} disabled={busy || !frame.checkpoint_available || frame.state === 'closed'}>状態ファイルを保存</button>
      {#if frame.checkpoint_destination}
        <button onclick={() => saveCheckpoint(true)} disabled={busy || !frame.checkpoint_available || frame.state === 'closed'}>状態を保存して終了</button>
      {/if}
      {/if}
      {#if !desktop}<button onclick={close} disabled={busy || frame.state === 'closed'}>試走を終了</button>{/if}
    </div>
    <div class="status" aria-live="polite">
      <strong>{states[frame.state]}</strong>
      <span>{ms(frame.time_ns)}</span>
      <span data-stat="ends" title="各局で完了したスキャンの累計">完了スキャン（全局） <b>{frame.end_count ?? 0}</b></span>
      <span data-stat="sends">送信 <b>{frame.send_count ?? 0}</b></span>
    </div>
  </section>
  {#if configuring}
    <OpenMultiProjects preview={frame.preview_id} restoredScans={frame.cursor > 0 ? frame.end_count : null}
      {busy} links={links.length}
      onstage={form => configure(() => postSetup('/projects', { body: form }))}
      onstageDesktop={(setup, checkpoint) => configure(() => desktopInvoke('stage_multi_setup', { setup, checkpoint }))}
      onactivate={preview_id => configure(() => postSetup('/projects/activate', {
        headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ preview_id })
      }))}/>
  {/if}
  {#if problem || connection || frame.diagnostic}
    <p class="issue" role="alert">{problem || connection || frame.diagnostic}</p>
  {/if}
  {#if notice}<p class="pane" role="status">{notice}</p>{/if}

  {#if frame.state !== 'idle'}
    <DockWorkspace {titles} project={projectPane} circuit={routePane} monitor={stationWatch} devices={devicePane}
      history={historyPane} input={diagnosticsPane} />
  {/if}
</main>

{#snippet projectPane(_revealRoute, revealValues)}
  <div class="pane station-list">
    {#each stations as item (item.name)}
      {@const project = projects.get(item.name)}
      <button aria-pressed={station?.name === item.name} onclick={() => { stationName = item.name; revealValues(); }} data-station={item.name}>
        <strong>{item.name}</strong>{#if frame.state !== 'preview'}<small>{scan(item.end)}</small>{/if}
        {#if project}
          <small class="project-file">{project.file}</small>
          {#each project.networks as network}
            <small class="project-file">No.{network.network} · 局 {network.station}{network.redundant_station != null ? '／' + network.redundant_station : ''}{network.master ? '（管理局）' : ''}</small>
          {/each}
        {/if}
      </button>
    {/each}
  </div>
{/snippet}

{#snippet routePane(revealValues)}
  <Tabs tabs={documentTabs} label="リンク経路と局の回路" value={view} onchange={id => view = id}
    activation="manual" onclose={closeCircuit} hideSingleTab>
    {#snippet panel(id)}
      {#if id === 'route'}
        {@render linkDetails(revealValues)}
      {:else}
        {@const doc = documents.find(item => item.id === id)}
        {#if doc}
          <section class="pane" aria-label={doc.station + ' ' + doc.sheet.title} use:scrollToReference={doc.devices}>
            {#if doc.devices.length}<small>{doc.devices.join('、')}</small>{/if}
            {#if doc.sheet.read_error}<p role="alert">{doc.sheet.read_error}</p>
            {:else if doc.sheet.language === 'LD'}<LadderSheet sheet={doc.sheet} points={emptyValues} highlight={doc.devices}
              onopencall={id => openCircuit({id}, {station: doc.station, sha256: doc.sheet.project_sha256})}/>
            {:else if doc.sheet.language === 'FBD'}<Fbd sheet={doc.sheet} points={emptyValues} highlight={doc.devices}
              onopencall={id => openCircuit({id}, {station: doc.station, sha256: doc.sheet.project_sha256})}/>
            {:else if doc.sheet.language === 'ST'}<St sheet={doc.sheet} points={emptyValues} highlight={doc.devices}/>{/if}
          </section>
        {/if}
      {/if}
    {/snippet}
  </Tabs>
{/snippet}

{#snippet circuitDevice(name, device)}
  {#if configuring || frame.state === 'loading' || frame.state === 'closed'}
    <strong>{device}</strong>
  {:else}
    <button class="device-link" type="button" title={name + 'の回路を探す'}
      aria-label={name + ' ' + device + ' の回路を探す'} onclick={() => findCircuits(name, device)}>{device}</button>
  {/if}
{/snippet}

{#snippet linkDetails(revealValues)}
  <div class="pane route-pane">
    {#if route}
      <label for="multi-route">自動復元した経路 <small>{links.length}件</small></label>
      <select id="multi-route" value={key(route)} onchange={(event) => routeKey = event.currentTarget.value}>
        {#each linksByNetwork as [network, routes] (network)}
          <optgroup label={'ネットワーク No.' + network}>
            {#each routes as link (key(link))}
              <option value={key(link)}>{link.source.station} {link.source.device} → {link.link}</option>
            {/each}
          </optgroup>
        {/each}
      </select>

      <ol class="path" aria-label="選択した経路">
        {#each probes as probe (probe.input)}
          <li data-hop="input">
            <small>入力 · {probe.station}</small>
            {@render circuitDevice(probe.station, probe.input)}
            <b>{value(probe.point?.value)}</b>
            <small>{probe.point?.reason ?? scan(probe.end)}</small>
          </li>
        {/each}
        <li data-hop="source">
          <small>送信元 · {route.source.station}</small>
          {@render circuitDevice(route.source.station, route.source.device)}
          <b>{value(route.source.value)}</b>
          <small>{scan(route.source.end)}</small>
        </li>
        <li data-hop="link">
          <small>ネットワーク No.{route.network}</small>
          <strong>{route.link}</strong>
          <b>{value(route.value)}</b>
          <small>{ms(route.time_ns)} · {route.points}点</small>
        </li>
      </ol>
      <h2>受信局への反映</h2>
      <ul class="receivers">
        {#each route.receivers as receiver (receiver.station + ':' + receiver.device)}
          <li data-receiver={receiver.station}>
            <button class="receiver-name" onclick={() => { stationName = receiver.station; revealValues(); }}>{receiver.station}</button>
            {@render circuitDevice(receiver.station, receiver.device)}
            <b>{value(receiver.value)}</b>
            <small>{scan(receiver.end)}</small>
            <small>{receiver.reason ?? (receiver.send_time_ns == null ? '受信待ち' : `反映した送信 · ${route.source.station} ${scan(receiver.source_end)} · ${ms(receiver.send_time_ns)}`)}</small>
          </li>
        {/each}
      </ul>
    {:else if frame.state !== 'loading'}
      <p>復元されたリンク経路はありません。</p>
    {/if}
    {#if circuitBusy}<p role="status">局の回路を調べています…</p>{/if}
    {#if circuitProblem}<p role="alert">{circuitProblem}</p>{/if}
    {#if references}
      <h2>{references.station} · {references.device || '回路一覧'}</h2>
      <ul>
        {#each references.sheets as item (item.id)}
          <li><button class="device-link" onclick={() => openCircuit(item, references)}>{item.title}</button></li>
        {:else}
          <li>この番地を直接参照する保存回路は見つかりませんでした。</li>
        {/each}
      </ul>
      {#if references.diagnostics.length}
        <details><summary>回路の読取診断（{references.diagnostics.length}）</summary>
          <ul>{#each references.diagnostics as note}<li>{note}</li>{/each}</ul>
        </details>
      {/if}
    {/if}
  </div>
{/snippet}

{#snippet devicePane(visible)}
  <DeviceMonitor multi active={visible && !configuring && frame.state !== 'closed'}
    {stations} selectedStation={station?.name}/>
{/snippet}

{#snippet stationWatch(revealCircuit)}
  <div class="pane" data-selected-station={station?.name}>
    {#if station}
      <h2>{station.name} · {scan(station.end)}</h2>
      <p>完了時刻 {ms(station.time_ns)}</p>
      {#if !configuring && frame.state !== 'closed'}
        <button onclick={() => { revealCircuit(); findCircuits(station.name); }}>局の回路一覧</button>
      {/if}
      {#if station.latest_operation_warning}
        {@const warning = station.latest_operation_warning}
        <details class="operation-warning">
          <summary>警告 · スキャン {warning.end} で演算を {warning.count} 件スキップ</summary>
          <p>最初の発生箇所 {warning.first}</p>
        </details>
      {/if}
      <dl class="watch">
        {#each station.points as point (point.name)}
          <dt>{point.name}</dt><dd>{point.reason ?? value(point.value)}</dd>
        {/each}
        {#each links.filter((link) => link.source.station === station.name) as link (key(link))}
          <dt>{link.source.device} 送信</dt><dd>{value(link.source.value)}</dd>
        {/each}
        {#each links.flatMap((link) => link.receivers.filter((rx) => rx.station === station.name)
          .map((rx) => ({ ...rx, key: key(link) + ':' + rx.device }))) as rx (rx.key)}
          <dt>{rx.device} 受信</dt><dd>{rx.reason ?? value(rx.value)}</dd>
        {/each}
      </dl>
    {/if}
  </div>
{/snippet}

{#snippet historyPane()}
  <div class="pane">
    <button onclick={loadHistory} disabled={historyBusy || !frame.cursor || frame.state === 'closed'}>直近の転送を取得</button>
    {#if trace}
      <p><strong>{route?.link}</strong> · 取得時点の全局送信 {trace.send_count ?? 0}件</p>
      <ol class="send-history">
        {#each sends as send (send.cursor)}
          <li><span>{ms(send.time_ns)}</span><span>{send.source} {scan(send.source_end)}</span><b>{value(send.values[0])}</b></li>
        {:else}
          <li>この経路の送信はありません。</li>
        {/each}
      </ol>
    {/if}
  </div>
{/snippet}

{#snippet diagnosticsPane()}
  <div class="pane">
    {#if frame.diagnostics?.length}
      <ul class="diagnostics">{#each frame.diagnostics as note}<li>{note}</li>{/each}</ul>
    {:else if frame.state !== 'loading'}
      <p>経路復元の診断はありません。</p>
    {/if}
  </div>
{/snippet}

<style>
  .toolbar, .controls, .status { display:flex; align-items:center; flex-wrap:wrap; gap:8px }
  .toolbar { justify-content:space-between; padding:8px 12px; margin-top:8px }
  .status { gap:15px;font-variant-numeric:tabular-nums }
  .issue { margin:0;color:var(--banto-text);border-left:3px solid #cc7025;padding-left:8px }
  h2 { font-size:1rem;margin:12px 0 7px }
  p { margin:8px 0 }
  .station-list { display:grid;gap:8px }
  .station-list button { display:flex;align-items:center;justify-content:space-between;text-align:left;gap:5px;flex-wrap:wrap }
  .station-list button[aria-pressed="true"] { outline:2px solid var(--banto-primary);outline-offset:-2px }
  .project-file {flex-basis:100%;overflow-wrap:anywhere}
  .device-link {width:fit-content;min-height:24px;padding:0 3px;border-color:transparent;background:transparent;
    color:var(--banto-primary);text-decoration:underline;text-underline-offset:3px;text-align:left}
  .route-pane label { display:block;font-weight:650;margin-bottom:7px }
  .route-pane select { width:100%;max-width:35rem }
  .path, .receivers, .send-history { list-style:none;padding:0;margin:12px 0 }
  .path { display:flex;align-items:stretch;flex-wrap:wrap;gap:12px }
  .path li { flex:1 1 128px;display:grid;gap:4px;position:relative;padding:10px;border:1px solid var(--banto-border);border-radius:5px }
  .path li + li::before { content:'→';position:absolute;left:-12px;top:40%;font-size:12px;background:var(--banto-surface) }
  .path b { font-size:1.4rem;font-variant-numeric:tabular-nums }
  .receivers { display:grid;gap:8px }
  .receivers li { display:grid;grid-template-columns:minmax(4rem, 1fr) repeat(3, minmax(3rem, 1fr));gap:5px;align-items:center;padding:8px;border:1px solid var(--banto-border);border-radius:5px }
  .receivers li > small:last-child { grid-column:1 / -1 }
  .receiver-name { justify-self:start }
  .watch { display:grid;grid-template-columns:1fr auto;gap:6px;margin:10px 0 }
  .watch dd { margin:0;text-align:right }
  .send-history li { display:flex;gap:5px;justify-content:space-between;border-bottom:1px solid var(--banto-border);padding:4px 0;font-variant-numeric:tabular-nums }
  .diagnostics { margin:0;padding-left:1.1em }
</style>
