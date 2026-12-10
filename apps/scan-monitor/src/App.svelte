<script>
  import { onMount, tick } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { ConfirmHost, createConfirmStore, StatusBadge, Tabs } from '@banto/ui';
  import ActionButton from './ActionButton.svelte';
  import DockWorkspace from './DockWorkspace.svelte';
  import DeviceMonitor from './DeviceMonitor.svelte';
  import WatchList from './WatchList.svelte';
  import { desktop, downloadFile } from './desktop.js';
  import DraftEditor from './DraftEditor.svelte';
  import EndHistory from './EndHistory.svelte';
  import FanSetup from './FanSetup.svelte';
  import ValveSetup from './ValveSetup.svelte';
  import { fanDevice } from './fan-settings.js';
  import Fbd from './Fbd.svelte';
  import FcTrace from './FcTrace.svelte';
  import { guid, replayAt } from './fc-replay.js';
  import Ladder from './Ladder.svelte';
  import LadderSheet from './LadderSheet.svelte';
  import St from './St.svelte';
  import StFbTransfer from './StFbTransfer.svelte';
  import TagFbInventory from './TagFbInventory.svelte';
  import OriginalInfo from './OriginalInfo.svelte';

  import OpenProject from './OpenProject.svelte';
  import { createDraft, draftIdentity, MAX_DRAFT_BYTES, moveDraft, parseDraft, pushDraft, serializeDraft } from './draft.js';

  const projectUrl = '/api/v1/projects/current';
  const confirmations = createConfirmStore();
  function confirmAction(title, message, confirmLabel, danger = false) {
    return desktop ? confirmations.confirm({ title, message, confirmLabel, danger }) : window.confirm(message);
  }
  const linkedDevice = new URLSearchParams(location.search).get('device');
  const runUrl = '/api/v1/runs/1';
  const ladderOverview = 'ladder-overview';
  const tagFbInventory = 'tag-fb-inventory';
  const originalDocument = 'original-info';
  const deviceDocument = 'device-monitor';
  const labels = { idle: '原本未選択', viewable: '閲覧可能', loading: '読込中', unavailable: '試走不可', paused: '一時停止', running: '連続運転', failed: 'エラー停止' };
  let project = $state(null), layout = $state(null), run = $state(null);
  let fanPanel = $state(false), fanDraft = $state(null), fanPick = $state(null);
  let valvePanel = $state(false);
  const fanPicker = $derived(fanPanel && fanPick ? canPickFanDevice : undefined);
  let connected = $state(false), busy = $state(false), stopped = $state(false);
  let notice = $state(''), loadError = $state(''), drafts = $state({});
  let activeId = $state(null), uploading = $state(false), uploadError = $state('');
  let sheet = $state(null), selectedSheet = $state(null), sheetLoading = $state(false), sheetError = $state('');
  let selectedFcCall = $state(0), fcLocation = $state(null);
  let addressLocation = $state(null);
  const addressRung = $derived(addressLocation && addressLocation.sheetId === sheet?.id &&
    addressLocation.projectId === activeId && addressLocation.generation === run?.generation &&
    addressLocation.cursor === run?.cursor && run?.address_trace && !historyPick &&
    !currentDraft?.editing && addressLocation.body === sheet?.source?.body_member &&
    sheet.rungs?.some(rung => guid(rung.row_id) === guid(addressLocation.row)) ? addressLocation : null);
  let openedInvocation = $state(null), liveCircuit = $state(null);
  const invocation = $derived.by(() => {
    if (historyPick || openedInvocation?.cursor !== run?.cursor ||
        openedInvocation?.generation !== run?.generation || !run?.fc_trace) return null;
    for (let item = openedInvocation; item; item = item.parent) {
      if (item.call.pou === sheet?.fc_trace?.pou) return item;
    }
    return null;
  });
  const sheetTrace = $derived(invocation
    ? {pou:invocation.call.pou, calls:[invocation.call], omitted_calls:0}
    : (sheet?.fc_trace?.pou === run?.fc_trace?.pou ? run?.fc_trace : null));
  const highlightedFcLocation = $derived(fcLocation?.id === sheet?.id &&
    fcLocation?.cursor === run?.cursor && fcLocation?.generation === run?.generation &&
    !historyPick && sheetTrace && fcLocation.pou === sheetTrace.pou ? fcLocation.circuit : null);
  const fcReplay = $derived.by(() => {
    if (!sheetTrace || historyPick) return null;
    const call = sheetTrace.calls[highlightedFcLocation ? fcLocation.call : Math.min(selectedFcCall, sheetTrace.calls.length - 1)];
    if (!call) return null;
    if (highlightedFcLocation) {
      return replayAt(call, fcLocation.index, sheet.fc_trace, highlightedFcLocation, sheet.trace_aliases);
    }
    if (sheet.language !== 'FBD' || (!invocation && !sheet.trace_logic?.some(block => block.invocation)) ||
        (liveCircuit?.id === sheet.id && liveCircuit.cursor === run.cursor && liveCircuit.generation === run.generation)) return null;
    const drawing = sheet.fc_trace.sheets.find(item => item.id === sheet.id);
    const index = call.events.findLastIndex(event => event.circuit?.language === 'FBD' && event.circuit.sheet === drawing?.position);
    if (index < 0) return null;
    return replayAt(call, index, sheet.fc_trace, call.events[index].circuit, sheet.trace_aliases);
  });
  let documents = $state([]), activeDocument = $state(deviceDocument), documentPane = $state();
  let dock = $state(), projectPickerOpen = $state(false), stateMenuOpen = $state(false);
  let documentsInitialized = false;
  const loadedSheets = new Map();
  const documentScroll = new Map();
  const sheetDrafts = new SvelteMap();
  const currentDraft = $derived(sheet ? sheetDrafts.get(draftIdentity(sheet)) : null);
  const dirtyDraft = record => record && record.saved !== JSON.stringify(record.history.entries[record.history.cursor]);
  const hasUnsavedDrafts = () => [...sheetDrafts.values()].some(dirtyDraft);
  let sheetFrame = $state(null), watchError = $state('');
  let historyIndex = $state(null), historyPick = $state(null), historyFrame = $state(null);
  let historyIndexError = $state(''), historyError = $state(''), historyLoading = $state(false);
  let events, projectRequest = 0, sheetRequest = 0, revision = 0, connection = 0;
  const paused = $derived(run?.state === 'paused');
  const locked = $derived(!connected || busy || stopped || uploading || !project || project.id !== run?.project_id || project.readiness !== 'ready');
  const currentSheetFrame = $derived(sheetFrame?.sheet_id === sheet?.id && sheetFrame?.project_id === activeId &&
    sheetFrame?.generation === run?.generation && sheetFrame?.cursor === run?.cursor ? sheetFrame : null);
  const historyStamp = $derived(connected && !stopped && project?.readiness === 'ready' && run?.project_id === activeId
    ? [activeId, run.generation, run.state === 'running' ? 'running' : (run.cursor ?? '')].join('/') : null);
  const historyExpired = $derived(Boolean(historyPick && historyIndex && !historyIndex.ends.some(item => item.cursor === historyPick.cursor)));
  const displayedHistory = $derived(historyPick && !historyExpired && !sheetLoading && !sheetError &&
    historyFrame?.project_id === activeId && historyFrame?.generation === run?.generation &&
    historyFrame?.sheet_id === (sheet?.id ?? null) && historyFrame?.cursor === historyPick.cursor ? historyFrame : null);
  const displayEnd = $derived(historyPick ? (displayedHistory?.end ?? null) : (run?.end ?? null));
  const points = $derived(new Map((historyPick ? displayedHistory?.points ?? []
    : [...(run?.frame?.points ?? []), ...(currentSheetFrame?.points ?? [])]).map(point => [point.name, point])));
  const deviceEndpoint = $derived(activeId != null && run?.generation != null && run.project_id === activeId
    ? '/api/v1/projects/' + activeId + '/devices/' + run.generation : undefined);
  const watchEndpoint = $derived(connected && !stopped && deviceEndpoint
    ? '/api/v1/projects/' + activeId + '/watch/' + run.generation : undefined);
  const inputs = $derived((run?.manual_inputs ?? []).filter(name => name !== project?.equipment_fan?.control));
  const canReserveInputs = $derived(paused || run?.state === 'running' && Boolean(project?.equipment_fan?.control));
  const blocks = $derived(Map.groupBy(project?.blocks ?? [], block => block.program_position));
  const traceBlocks = $derived(new Map((project?.blocks ?? []).map(block =>
    [[block.program_position, block.block_position].join(':'), block])));
  const traceLadderSheets = $derived(Map.groupBy((project?.blocks ?? [])
    .flatMap(block => block.sheets ?? [])
    .filter(item => item.language === 'LD' && item.body_member && !item.read_error),
    item => item.body_member));
  const documentLabels = $derived(new Map((project?.blocks ?? []).flatMap(block =>
    (block.sheets ?? []).map(item => [item.id, { short: `${block.block_name ?? '本文'} · ${item.language} ${item.position}`,
      full: item.title }]))));
  const tabs = $derived([...documents.map(document => ({
    id: document.id,
    label: documents.some(other => other.id !== document.id && other.label === document.label)
      ? document.title : document.label,
    closable: true,
    dirty: Boolean(dirtyDraft(sheetDrafts.get(documentDraftKey(document.id))))
  })), { id:deviceDocument, label:'デバイスモニタ', closable:false }]);
  const limits = { u16: [0, 65535], i16: [-32768, 32767], i32: [-2147483648, 2147483647] };
  const reading = value => value === true ? 'ON' : value === false ? 'OFF' : value ?? '—';
  const analogFormat = new Intl.NumberFormat('ja-JP', {maximumFractionDigits: 3});
  const analogReading = (value, unit) => Number.isFinite(value) ? analogFormat.format(value) + ' ' + unit : '—';
  const faultLabel = fault => fault === 'stuck_off' ? 'OFF固着' : fault === 'stuck_on' ? 'ON固着' : '正常';

  async function responseBody(response) {
    const text = await response.text();
    let body;
    try { body = JSON.parse(text); } catch { /* Some HTTP limits return plain text. */ }
    if (!response.ok) {
      const error = new Error(body?.error ?? (text.slice(0, 300) || 'HTTP ' + response.status));
      error.run = body?.run;
      throw error;
    }
    if (!body) throw new Error('ホストの応答を読み取れませんでした。');
    return body;
  }

  async function json(url) {
    return responseBody(await fetch(url, { cache: 'no-store' }));
  }

  $effect(() => {
    const target = sheet?.id;
    const id = activeId;
    const version = run?.generation;
    const cursor = run?.cursor;
    if (historyPick || !target || run?.project_id !== id || cursor == null || !sheet.devices?.length || !connected || stopped) return;
    const request = new AbortController();
    watchError = '';
    fetch('/api/v1/projects/' + id + '/sheets/' + encodeURIComponent(target) + '/values',
      { cache: 'no-store', signal: request.signal }).then(responseBody).then(frame => {
      if (!request.signal.aborted && frame.project_id === id && frame.sheet_id === target &&
          frame.generation === version && frame.cursor === cursor) sheetFrame = frame;
    }).catch(error => { if (!request.signal.aborted) watchError = error.message; });
    return () => request.abort();
  });

  $effect(() => {
    const stamp = historyStamp;
    if (!stamp) return;
    const [id, generation, phase] = stamp.split('/');
    const query = new URLSearchParams({ project_id: id, generation });
    const request = new AbortController();
    let pending = false;
    async function refresh() {
      if (pending) return;
      pending = true;
      try {
        const response = await fetch(runUrl + '/history?' + query, { cache: 'no-store', signal: request.signal });
        const next = await responseBody(response);
        if (!request.signal.aborted && next.project_id === Number(id) && next.generation === Number(generation)) {
          historyIndex = next;
          historyIndexError = '';
        }
      } catch (error) {
        if (!request.signal.aborted) historyIndexError = error.message;
      } finally { pending = false; }
    }
    refresh();
    const timer = phase === 'running' ? setInterval(refresh, 250) : null;
    return () => { request.abort(); if (timer !== null) clearInterval(timer); };
  });

  $effect(() => {
    const chosen = historyPick;
    const target = sheet?.id ?? null;
    if (!chosen || historyExpired || sheetLoading || sheetError || !connected || stopped) {
      historyLoading = false;
      return;
    }
    const query = new URLSearchParams({ project_id: chosen.projectId, generation: chosen.generation });
    if (target) query.set('sheet_id', target);
    const request = new AbortController();
    historyLoading = true;
    historyError = '';
    fetch(runUrl + '/history/' + chosen.cursor + '?' + query, { cache: 'no-store', signal: request.signal })
      .then(responseBody).then(frame => {
        if (request.signal.aborted) return;
        if (frame.project_id !== chosen.projectId || frame.generation !== chosen.generation ||
            frame.cursor !== chosen.cursor || frame.sheet_id !== target) throw new Error('選択した履歴と応答が一致しません。');
        historyFrame = frame;
      }).catch(error => { if (!request.signal.aborted) historyError = error.message; })
      .finally(() => { if (!request.signal.aborted) historyLoading = false; });
    return () => request.abort();
  });

  function followLive() {
    historyPick = historyFrame = null;
    historyError = '';
  }

  function resetHistoryDisplay() {
    followLive();
    historyIndex = null;
    historyIndexError = '';
  }

  function chooseHistory(entry) {
    if (!historyIndex || historyIndex.project_id !== activeId || historyIndex.generation !== run?.generation) return;
    historyFrame = null;
    historyPick = { cursor: entry.cursor, end: entry.end, projectId: activeId, generation: run.generation };
  }

  function selectProject(id) {
    if (id === activeId) return true;
    if (activeId !== null && id < activeId) return false;
    activeId = id;
    fanPanel = false;
    valvePanel = false;
    fanDraft = fanPick = null;
    projectRequest++;
    sheetRequest++;
    project = layout = run = null;
    sheet = selectedSheet = null;
    documents = [];
    activeDocument = deviceDocument;
    documentsInitialized = false;
    loadedSheets.clear();
    documentScroll.clear();
    sheetFrame = null;
    resetHistoryDisplay();
    watchError = '';
    sheetLoading = false;
    sheetError = '';
    drafts = {};
    notice = loadError = '';
    return true;
  }

  function accept(next) {
    if (!selectProject(next.project_id)) return;
    if (run && (next.generation < run.generation ||
        (next.generation === run.generation && (next.cursor ?? -1) < (run.cursor ?? -1)))) return;
    const changed = next.state !== run?.state;
    if (next.generation !== run?.generation) {
      drafts = {};
      resetHistoryDisplay();
    }
    run = next;
    revision++;
    if (changed && (!project || project.readiness === 'loading' || next.state === 'unavailable')) readProject();
  }

  async function readProject() {
    let request = ++projectRequest;
    try {
      const next = await json(projectUrl);
      if (request !== projectRequest || !selectProject(next.id)) return;
      request = projectRequest;
      project = next;
      if (next.readiness === 'ready' || next.readiness === 'viewable') {
        const response = await fetch('/api/v1/projects/' + next.id + '/layout', { cache: 'no-store' });
        const drawing = response.status === 404 ? null : await responseBody(response);
        if (request === projectRequest && next.id === activeId &&
            (!drawing || drawing.project_sha256 === next.sha256)) {
          layout = drawing;
          const linkedSheet = linkedDevice && next.watch_sheets &&
            Object.hasOwn(next.watch_sheets, linkedDevice) ? next.watch_sheets[linkedDevice] : null;
          if (!documentsInitialized) {
            documentsInitialized = true;
            if (next.readiness === 'ready') projectPickerOpen = false;
            if (linkedSheet) openSheet(linkedSheet);
            else if (next.default_sheet) openSheet(next.default_sheet);
            else if (layout?.rungs?.length) openLadder();
          }
        }
      }
    } catch (error) { if (request === projectRequest) loadError = error.message; }
  }

  function openLadder() {
    openDocument({ id: ladderOverview, label: '監視回路一覧 · LD', title: '監視回路一覧 · LD' });
  }

  function openSheet(id) {
    const labels = documentLabels.get(id);
    if (labels) openDocument({ id, label: labels.short, title: labels.full });
  }

  function openAddressSource(item, row) {
    addressLocation = row ? { sheetId: item.id, body: row[0], row: row[1], projectId: activeId,
      generation: run.generation, cursor: run.cursor } : null;
    openSheet(item.id);
    dock?.showPane('circuit');
  }

  $effect(() => {
    const target = addressRung;
    if (!target) return;
    tick().then(() => {
      if (addressRung !== target) return;
      const rung = document.querySelector('.document-viewport .address-trace-selected');
      rung?.focus({ preventScroll: true });
      rung?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    });
  });

  function openFbdCall(id, callId, pins) {
    const call = run?.fc_trace?.nested?.find(entry => entry.id === callId);
    if (call && fcReplay) {
      const parentCall = sheetTrace.calls[highlightedFcLocation ? fcLocation.call : Math.min(selectedFcCall, sheetTrace.calls.length - 1)];
      const parentOrder = parentCall?.events.findIndex(event => event.kind === 'invocation' && event.call === callId);
      openedInvocation = { call, pins, parent: invocation, parentSheet: sheet.id, parentIndex: selectedFcCall,
        parentLocation: fcLocation, parentOrder: parentOrder >= 0 ? parentOrder + 1 : null,
        cursor: run.cursor, generation: run.generation };
      selectedFcCall = 0;
      fcLocation = null;
      liveCircuit = null;
    } else {
      openedInvocation = null;
    }
    openSheet(id);
  }

  function returnToCaller() {
    if (!invocation) return;
    const {parent, parentSheet, parentIndex, parentLocation} = invocation;
    openedInvocation = parent;
    selectedFcCall = parentIndex;
    fcLocation = parentLocation;
    liveCircuit = null;
    openSheet(parentSheet);
  }

  function locateFcCircuit(circuit, targetName, call, index) {
    const target = sheet?.fc_trace?.sheets?.find(drawing => circuit.language === 'LD'
      ? drawing.language === 'LD' && drawing.body_member === circuit.body
      : drawing.language === 'FBD' && drawing.position === circuit.sheet);
    if (!target) return;
    liveCircuit = null;
    fcLocation = { id: target.id, circuit: { ...circuit, targetName }, cursor: run.cursor,
      generation: run.generation, pou: sheet.fc_trace.pou, call, index };
    openSheet(target.id);
  }

  $effect(() => {
    const circuit = highlightedFcLocation;
    if (!circuit) return;
    tick().then(() => {
      if (highlightedFcLocation !== circuit) return;
      (document.querySelector('.fc-circuit-selected .fc-cell-selected') ??
        document.querySelector('.fc-circuit-selected'))
        ?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    });
  });

  function openDocument(document) {
    if (!documents.some(item => item.id === document.id)) documents = [...documents, document];
    selectDocument(document.id);
  }

  function documentDraftKey(id) {
    return draftIdentity({ project_sha256: project?.sha256, id });
  }

  function confirmDocumentClose(id) {
    const draft = sheetDrafts.get(documentDraftKey(id));
    return !dirtyDraft(draft) || confirmAction('文書を閉じる', '未保存の下書きを破棄して文書を閉じますか？', '破棄して閉じる', true);
  }

  function closeDocument(id) {
    sheetDrafts.delete(documentDraftKey(id));
    documentScroll.delete(id);
    loadedSheets.delete(id);
    documents = documents.filter(item => item.id !== id);
    if (activeDocument === id) selectDocument(documents.at(-1)?.id ?? deviceDocument);
  }

  function restoreScroll(node, id) {
    const projectId = activeId;
    const position = documentScroll.get(id);
    if (position) node.scrollTo(position.left, position.top);
    function remember() {
      if (activeId === projectId && activeDocument === id) {
        documentScroll.set(id, { left: node.scrollLeft, top: node.scrollTop });
      }
    }
    node.addEventListener('scroll', remember);
    return { destroy: () => node.removeEventListener('scroll', remember) };
  }

  async function selectDocument(id) {
    const owner = project;
    if ((!owner && id !== deviceDocument) || (activeDocument === id && !sheetError)) return;
    const request = ++sheetRequest;
    activeDocument = id;
    selectedSheet = documentLabels.has(id) ? id : null;
    sheet = loadedSheets.get(id) ?? null;
    sheetError = '';
    watchError = '';
    sheetLoading = Boolean(selectedSheet && !sheet);
    if (!sheetLoading) return;
    try {
      const result = await json('/api/v1/projects/' + owner.id + '/sheets/' + encodeURIComponent(id));
      if (request !== sheetRequest || owner.id !== activeId) return;
      if (result.id !== id || result.project_sha256 !== owner.sha256) throw new Error('選択したシートと原本の版が一致しません。');
      loadedSheets.set(id, result);
      sheet = result;
    } catch (error) {
      if (request === sheetRequest) sheetError = error.message;
    } finally {
      if (request === sheetRequest) sheetLoading = false;
    }
  }

  function updateDraft(fields) {
    if (!sheet || !currentDraft) return;
    sheetDrafts.set(draftIdentity(sheet), { ...currentDraft, ...fields });
  }

  function editDraft() {
    if (!sheet || sheet.read_error) return;
    fanPick = null;
    if (currentDraft) {
      updateDraft({ editing: true });
    } else {
      const history = createDraft();
      sheetDrafts.set(draftIdentity(sheet), {
        history, saved: JSON.stringify(history.entries[history.cursor]), editing: true, busy: false, notice: '', error: ''
      });
    }
  }

  function toggleFanPanel() {
    if (!fanDraft) {
      const model = project?.equipment_fan;
      fanDraft = {
        command: model?.command ?? '', feedback: model?.feedback ?? '',
        running: model?.running ?? '', delay_ms: model?.delay_ms ?? 400,
        analog_enabled: Boolean(model?.analog),
        speed_command: model?.analog?.speed_command ?? '', frequency: model?.analog?.frequency ?? '',
        current: model?.analog?.current ?? '', rated_hz: model?.analog?.rated_hz ?? 60,
        rated_amps: model?.analog?.rated_amps ?? 12, ramp_hz_per_sec: model?.analog?.ramp_hz_per_sec ?? 25,
        module_analog: model?.module_analog,
        answers: model?.answers
      };
    }
    fanPanel = !fanPanel;
    if (fanPanel) valvePanel = false;
    fanPick = null;
  }

  function canPickFanDevice(name) {
    return Boolean(fanPanel && fanPick && fanDevice(fanPick, name));
  }

  async function pickFanDevice(name) {
    if (!canPickFanDevice(name)) return;
    const role = fanPick;
    const id = activeId;
    fanDraft[role] = fanDevice(role, name);
    fanPick = null;
    await tick();
    if (id === activeId) document.getElementById('fan-' + role)?.focus();
  }

  function changeDraft(payload) {
    try {
      updateDraft({ history: pushDraft(currentDraft.history, payload), notice: '', error: '' });
      return true;
    } catch (error) {
      updateDraft({ notice: '', error: error.message });
      return false;
    }
  }

  function moveDraftCursor(offset) {
    updateDraft({ history: moveDraft(currentDraft.history, offset), notice: '', error: '' });
  }

  async function saveDraftFile() {
    const key = draftIdentity(sheet);
    const draft = currentDraft;
    const { history } = draft;
    updateDraft({ busy: true, notice: '', error: '' });
    const saving = sheetDrafts.get(key);
    try {
      const text = serializeDraft(sheet, history);
      const name = draft.filename ?? sheet.title.replace(/[\\/:*?"<>|]+/g, '-');
      const filename = name.endsWith('.gx3draft.json') ? name : name + '.gx3draft.json';
      if (await downloadFile(new Blob([text], { type: 'application/json' }), filename)
          && sheetDrafts.get(key) === saving) {
        sheetDrafts.set(key, { ...saving, busy: false, saved: JSON.stringify(history.entries[history.cursor]),
          notice: '下書きファイルを保存しました。' });
      }
    } catch (error) {
      if (sheetDrafts.get(key) === saving) sheetDrafts.set(key, { ...saving, busy: false, error: error.message });
    } finally {
      if (sheetDrafts.get(key) === saving) sheetDrafts.set(key, { ...saving, busy: false });
    }
  }

  async function loadDraftFile(file) {
    if (file.size > MAX_DRAFT_BYTES) {
      updateDraft({ notice: '', error: '下書きファイルのサイズが上限を超えています。' });
      return;
    }
    const target = sheet;
    const key = draftIdentity(target);
    const projectId = activeId;
    if (dirtyDraft(currentDraft) && !(await confirmAction('下書きを開く', '未保存の編集を開く下書きで置き換えますか？', '置き換える', true))) return;
    if (activeId !== projectId || sheet !== target) return;
    updateDraft({ busy: true, notice: '', error: '' });
    const loading = sheetDrafts.get(key);
    let result;
    try {
      const history = parseDraft(await file.text(), target);
      result = { history, saved: JSON.stringify(history.entries[history.cursor]),
        filename: file.name, notice: '下書きファイルを開きました。' };
    } catch (error) { result = { error: error.message }; }
    if (sheetDrafts.get(key) === loading) {
      const current = activeId === projectId && selectedSheet === target.id;
      sheetDrafts.set(key, { ...loading, ...(current ? result : {}), busy: false });
    }
  }

  async function openProject(data) {
    if (uploading || busy || stopped || run?.state === 'running') return;
    uploading = true;
    uploadError = notice = '';
    try {
      const response = await fetch('/api/v1/projects', {method:'POST', body:data});
      const next = await responseBody(response);
      if (selectProject(next.id)) {
        if (!project) project = next;
        await readProject();
        const before = revision;
        const state = await json(runUrl);
        if (revision === before) accept(state);
      }
    } catch (error) {
      uploadError = error.message;
      await readProject();
    } finally { uploading = false; }
  }

  onMount(() => {
    function keepUnsavedDraft(event) {
      if (!hasUnsavedDrafts()) return;
      event.preventDefault();
      event.returnValue = '';
    }
    window.addEventListener('beforeunload', keepUnsavedDraft);
    window.addEventListener('scan-monitor:close', shutdown);
    events = new EventSource(runUrl + '/events');
    events.onopen = async () => {
      const current = ++connection;
      const before = revision;
      try {
        const state = await json(runUrl);
        if (current !== connection) return;
        if (revision === before) accept(state);
        connected = true;
        loadError = '';
        await readProject();
      } catch (error) { if (current === connection) loadError = error.message; }
    };
    events.addEventListener('run', event => accept(JSON.parse(event.data)));
    events.onerror = () => { connection++; connected = false; };
    readProject();
    return () => {
      window.removeEventListener('beforeunload', keepUnsavedDraft);
      window.removeEventListener('scan-monitor:close', shutdown);
      connection++;
      events.close();
    };
  });

  const addressAccess = { read: '読取り', write: '書込み', resolve: '解決' };

  function traceOperand({ operand, word_bit, index_register }) {
    if (!operand || word_bit == null) return operand ?? '—';
    const bit = '.' + word_bit.toString(16).toUpperCase();
    const suffix = 'Z' + index_register;
    return index_register != null && operand.endsWith(suffix)
      ? operand.slice(0, -suffix.length) + bit + suffix
      : operand + bit;
  }

  function scheduledDrawing(block, key) {
    if (!key) return null;
    const matches = block?.sheets?.filter(item => !item.read_error &&
      item.execution_key?.[0] === key[0] && item.execution_key?.[1] === key[1]);
    return matches?.length === 1 ? matches[0] : null;
  }

  async function command(action, values, traceFc, traceAddresses, feedback) {
    if (locked) return;
    const before = revision;
    const selected = activeId;
    busy = true;
    notice = '';
    try {
      const response = await fetch(runUrl + '/commands', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ generation: run.generation, expected_cursor: run.cursor,
          op_id: crypto.randomUUID(), action, inputs: values ?? [], trace_fc: traceFc, trace_addresses: traceAddresses, feedback })
      });
      const next = await responseBody(response);
      if (selected !== activeId) return;
      if (before === revision || next.generation > run.generation ||
          (next.generation === run.generation && (next.cursor ?? -1) > (run.cursor ?? -1))) accept(next);
      if (action === 'reserve') { drafts = {}; notice = '次のスキャンへの入力を予約しました。'; }
      if (action === 'restart') notice = 'CPUを再起動しました。ラッチ値を引き継ぎ、1回送りまたは連続運転で開始できます。';
    } catch (error) {
      if (selected === activeId) {
        if (error.run && before === revision) accept(error.run);
        notice = error.message;
      }
    }
    finally { busy = false; }
  }

  function reserve() {
    try {
      const values = inputs.filter(name => drafts[name] != null && drafts[name] !== '').map(name => {
        const value = JSON.parse(drafts[name]);
        if (typeof value !== 'boolean' && !Number.isFinite(value)) throw new Error(name + ' の値を確認してください。');
        return { name, value };
      });
      if (values.length) command('reserve', values);
    } catch { notice = '入力値を確認してください。'; }
  }

  let statePicker;
  let pickerGeneration;
  function pickCheckpoint() {
    stateMenuOpen = false;
    pickerGeneration = run.generation;
    statePicker.click();
  }

  async function checkpoint(file, exitAfterSave = false) {
    stateMenuOpen = false;
    if (locked) return;
    if (file && pickerGeneration !== run.generation) {
      notice = '実行世代が変わりました。状態ファイルを選び直してください。';
      return;
    }
    const selected = activeId, before = revision, generation = run.generation, cursor = run.cursor;
    if (exitAfterSave && !(await confirmAction('状態を保存して終了', '最新スキャン時点の状態を保存してローカルホストを終了しますか？', '保存して終了'))) return;
    if (locked || activeId !== selected || run.generation !== generation || run.cursor !== cursor) return;
    busy = true;
    notice = '';
    try {
      const url = runUrl + '/checkpoint';
      if (file) {
        const response = await fetch(url + '?generation=' + generation, {
          method: 'PUT', headers: { 'Content-Type': 'application/octet-stream' }, body: file
        });
        const next = await responseBody(response);
        if (selected === activeId) {
          if (before === revision || next.generation > run.generation) accept(next);
          notice = '保存した状態を読み込みました。';
        }
      } else {
        const response = await fetch(url, {
          method: 'POST', headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ generation, expected_cursor: cursor, save_and_exit: exitAfterSave })
        });
        if (!response.ok) await responseBody(response);
        if (exitAfterSave) {
          stopped = true;
          connected = false;
          events.close();
        } else {
          const saved = await downloadFile(await response.blob(), 'scan-' + generation + '-' + cursor + '.gx3state');
          if (desktop && saved) notice = '状態ファイルを保存しました。';
        }
      }
    } catch (error) {
      if (selected === activeId) {
        if (error.run && before === revision) accept(error.run);
        notice = error.message;
      }
    } finally { busy = false; }
  }

  async function shutdown() {
    if (busy || uploading || stopped || confirmations.current) return;
    const unsaved = hasUnsavedDrafts() ? '未保存の下書きがあります。' : '';
    if (!(await confirmAction('SCAN-monitorを終了', unsaved + '共有中の試走を終了し、ローカルホストを停止しますか？', '終了', Boolean(unsaved)))) return;
    busy = true;
    try {
      const response = await fetch('/api/v1/shutdown', {method:'POST', headers:{'Content-Type':'application/json'}, body:'{}'});
      if (!response.ok) throw new Error('HTTP ' + response.status);
      stopped = true;
      connected = false;
      events.close();
    } catch (error) { notice = error.message; }
    finally { busy = false; }
  }

  function showProjectPicker() {
    dock?.showPane('project');
    projectPickerOpen = true;
  }
</script>

{#if desktop}<ConfirmHost store={confirmations}/>{/if}

<main class="workspace single-workspace">
  <header class="run-header">
    <section class="control compact-control" aria-label="スキャン操作">
      <div class="run-project">
        <ActionButton action="open" label="原本を開く" disabled={stopped || run?.state === 'running' || Boolean(project?.slmp_address)} onclick={showProjectPicker}/>
        <details class="command-menu" bind:open={stateMenuOpen}>
          <summary>状態ファイル</summary>
          <div>
            <button disabled={locked || !paused || !run?.checkpoint_available} onclick={() => checkpoint(null)}>保存</button>
            <button disabled={locked || (!paused && run?.state !== 'failed')} onclick={pickCheckpoint}>保存した状態から再開</button>
            {#if project?.checkpoint_destination}
              <button disabled={locked || !paused || !run?.checkpoint_available} onclick={() => checkpoint(null, true)}>保存して終了</button>
            {/if}
          </div>
        </details>
        <input type="file" hidden accept=".gx3state" bind:this={statePicker} onchange={event => {
          const file = event.currentTarget.files[0];
          event.currentTarget.value = '';
          if (file) checkpoint(file);
        }}>
        <ActionButton action="devices" label="デバイスモニタを表示" onclick={() => {
          selectDocument(deviceDocument);
          dock?.showPane('circuit');
        }}/>
        {#if project?.name}<span title={project.name}>{project.name}</span>{/if}
        <StatusBadge label={stopped ? '終了' : project?.readiness === 'viewable' ? '閲覧可能' : labels[run?.state] ?? '接続中'} variant={run?.state === 'running' ? 'success' : run?.diagnostic ? 'danger' : 'neutral'} />
      </div>
      {#if run?.scan_ms != null}<div class="metrics">
        <div><small title="最後に処理が完了したスキャン番号">最新スキャン</small><b>{run?.end ?? '—'}</b></div>
        <div><small>仮想時刻</small><b>{run?.frame ? run.frame.virtual_time_ns / 1000000 + ' ms' : '—'}</b></div>
        <div><small>スキャン周期</small><b>{run?.scan_ms != null ? run.scan_ms + ' ms' : '—'}</b></div>
        {#if project?.slmp_address}
          <div><small>SLMP接続先</small><b>{project.slmp_address}</b></div>
          <div><small>適用済み書込み番号</small><b>{run?.frame?.applied_through ?? '—'}</b></div>
        {/if}
      </div>{/if}
      <div class="actions" role="group" aria-label="試走操作">
        <ActionButton action="step" label="1回送り" primary disabled={locked || !paused} onclick={() => command('step')}/>
        {#if run?.state === 'running'}
          <ActionButton action="pause" label="一時停止" disabled={locked} onclick={() => command('pause')}/>
        {:else}<ActionButton action="play" label="連続運転" disabled={locked || !paused} onclick={() => command('run')}/>{/if}
        <ActionButton action="reset" label="リセット" disabled={locked || (!paused && run?.state !== 'failed')} onclick={() => command('reset')}/>
        {#if project?.cpu_restart_supported}
          <button type="button" disabled={locked || !paused || run?.cursor == null}
            title="ラッチ値を引き継ぎ、スキャンを最初から始めます"
            onclick={() => command('restart')}>CPU再起動</button>
        {/if}
        {#if !stopped}
          <details class="command-menu"><summary>ツール</summary><div><StFbTransfer/></div></details>
          {#if !desktop}<button type="button" onclick={shutdown} disabled={busy || uploading}>試走を終了</button>{/if}
        {/if}
      </div>
    </section>
    {#if stopped}<p role="status">アプリを終了しました。</p>{/if}
    {#if loadError}<p role="alert">{loadError} <button onclick={() => location.reload()}>再接続</button></p>{/if}
    {#if notice}<p role="status">{notice}</p>{/if}
    {#if run?.diagnostic}<p role="alert">{run.diagnostic}</p>{/if}
    {#if run?.latest_operation_warning}
      {@const warning = run.latest_operation_warning}
      <details class="operation-warning">
        <summary>警告 · スキャン {warning.end} で演算を {warning.count} 件スキップ</summary>
        <p>最初の発生箇所 {warning.first}</p>
      </details>
    {/if}
  </header>
  <DockWorkspace bind:this={dock} project={projectPane} circuit={circuitPane} monitor={watchPane} input={inputPane}
    history={historyPane} properties={propertiesPane} titles={{ circuit: '文書', monitor: 'ウォッチリスト', history: 'スキャン履歴' }}/>
</main>

{#snippet projectPane(revealDocument)}
  <section class="pane project-pane">
    {#if project?.slmp_address}
      <small>SLMP試走の原本を切り替えるにはホストを再起動してください。</small>
    {:else}
      <OpenProject disabled={!connected || uploading || busy || stopped || run?.state === 'running'}
        {uploading} idle={project?.readiness === 'idle'} bind:expanded={projectPickerOpen} onopen={openProject}/>
    {/if}
    {#if uploadError}<p role="alert">{uploadError}</p>{/if}
    {#if run?.state === 'running'}<small>原本を切り替えるには一時停止してください。</small>{/if}
    <nav aria-label="プロジェクトツリー">
      {#if project?.has_original_info}
        <button type="button" class="ladder-picker" aria-current={activeDocument === originalDocument ? 'true' : undefined}
          onclick={() => { openDocument({ id: originalDocument, label: '原本情報', title: '原本情報' }); revealDocument(); }}>原本情報</button>
      {/if}
      {#if project?.tag_fbs?.length}
        <button type="button" class="ladder-picker" aria-current={activeDocument === tagFbInventory ? 'true' : undefined}
          onclick={() => { openDocument({ id: tagFbInventory, label: 'タグFB割付', title: 'タグFB割付' }); revealDocument(); }}>タグFB割付</button>
      {/if}
      {#if layout?.rungs?.length}
        <button class="ladder-picker" aria-current={activeDocument === ladderOverview ? 'true' : undefined}
          onclick={() => { openLadder(); revealDocument(); }}>監視回路一覧 · LD</button>
      {/if}
      {#each blocks as [position, entries] (position)}
      <details class="tree" open={entries.some(block => block.sheets?.some(item => item.id === selectedSheet))}>
        <summary>{entries[0].program_name ?? 'プログラム ' + position}</summary>
        <ul>{#each entries as block (block.block_position)}
          <li class:single-block={entries.length === 1 && block.block_name === block.program_name}>
            {#if entries.length !== 1 || block.block_name !== block.program_name}{block.block_name ?? 'ブロック ' + block.block_position}{/if}
            {#if block.sheets?.length}<ul class="sheet-list">
              {#each block.sheets as item (item.id)}
                <li><button aria-current={item.id === selectedSheet ? 'true' : undefined}
                  aria-label={item.title} onclick={() => { openSheet(item.id); revealDocument(); }}>{item.language} {item.position}</button>
                  {#if item.read_error}<small>本文の読取に失敗</small>{/if}</li>
              {/each}
            </ul>{/if}
          </li>
        {/each}</ul>
      </details>
      {/each}
    </nav>
    {#if project?.sha256 && !project.has_original_info}
      <details><summary>原本情報</summary>
        <small>SHA-256</small><code>{project.sha256}</code>
        {#if project.tree_sha256}<small>補助ツリー SHA-256</small><code>{project.tree_sha256}</code>{/if}
      </details>
    {/if}
  </section>
{/snippet}

{#snippet circuitPane()}
  <div class="document-workspace" role="region" aria-label="プログラム文書" tabindex="-1" bind:this={documentPane}>
    <div class="document-tabs">
      {#if (historyPick && tabs.length && !currentDraft?.editing) || (sheet && !sheet.read_error && !currentDraft?.editing) ||
        activeDocument === ladderOverview && layout?.rungs?.length}
        <div class="document-actions" role="group" aria-label="文書操作">
          <details class="equipment-actions">
            <summary>設備シミュレーション</summary>
            <div>
              <button type="button" aria-expanded={fanPanel} onclick={toggleFanPanel}>送風機を割り付け</button>
              <button type="button" aria-expanded={valvePanel} onclick={() => { valvePanel = !valvePanel; fanPanel = false; fanPick = null; }}>バルブを割り付け</button>
            </div>
          </details>
          {#if historyPick && !currentDraft?.editing}
            <span class="historical-mode">スキャン {historyPick.end} を表示中</span>
            <ActionButton action="live" label="最新スキャンに戻る" onclick={followLive}/>
          {/if}
          {#if sheet && !sheet.read_error && !currentDraft?.editing}
            <ActionButton action="edit" label={currentDraft ? '下書きに戻る' : '下書きを編集'} onclick={editDraft}/>
          {/if}
        </div>
      {/if}
      <Tabs {tabs} label="開いている文書" value={activeDocument} onchange={selectDocument}
        activation="manual" keepMounted confirmClose={confirmDocumentClose} onclose={closeDocument}
        emptyFocus={() => documentPane}>
        {#snippet panel(id)}
          {#if id === deviceDocument}
            <DeviceMonitor active={id === activeDocument && connected && !stopped} endpoint={deviceEndpoint} end={run?.end}/>
          {:else if id === activeDocument}
            <div class="document-content">
              {#if fanPanel}<FanSetup bind:draft={fanDraft} bind:pickRole={fanPick} onclose={toggleFanPanel}/>{/if}
              {#if valvePanel}<ValveSetup model={project?.equipment_valve} onclose={() => valvePanel = false}/>{/if}
              {#if sheetLoading}
                <p class="pane" role="status">シートを読み込み中…</p>
              {:else if sheetError}
                <div class="pane"><p role="alert">{sheetError}</p><button onclick={() => selectDocument(id)}>再試行</button></div>
              {:else}
                <div class="document-viewport" use:restoreScroll={id}>
                  {@render circuitDocument()}
                </div>
              {/if}
            </div>
          {/if}
        {/snippet}
      </Tabs>
    </div>
  </div>
{/snippet}

{#snippet circuitDocument()}
  <section class="pane circuit-pane" aria-label={sheet?.title ?? (activeDocument === originalDocument ? '原本情報' : '監視回路一覧')}>
    {#if watchError && !historyPick}<p role="alert">{watchError}</p>{/if}
    {#if sheet}
      {#if sheet.read_error}
        <p role="alert">{sheet.read_error}</p>
      {:else if currentDraft?.editing}
        <DraftEditor {sheet} history={currentDraft.history} busy={currentDraft.busy}
          notice={currentDraft.notice} error={currentDraft.error} onapply={changeDraft}
          onundo={() => moveDraftCursor(-1)} onredo={() => moveDraftCursor(1)}
          onsave={saveDraftFile} onload={loadDraftFile} onview={() => updateDraft({ editing: false })}/>
      {:else}
        {#if sheet.fc_trace && run?.project_id === activeId && (sheet.fc_trace.can_step !== false || invocation)}
          <FcTrace definition={sheet.fc_trace} sourceText={sheet.text} rungs={sheet.rungs}
            trace={historyPick ? null : sheetTrace} frame={historyPick ? null : run.frame}
            bind:selected={selectedFcCall} onselectcall={() => { fcLocation = null; liveCircuit = null; }}
            selectedEvent={highlightedFcLocation ? fcReplay?.index : undefined}
            replaying={Boolean(fcReplay)} callPins={invocation?.pins} callOrder={invocation?.parentOrder}
            onreturn={invocation ? returnToCaller : undefined}
            onclear={() => { fcLocation = null; liveCircuit = {id:sheet.id,cursor:run.cursor,generation:run.generation}; }}
            disabled={locked || !paused || Boolean(historyPick)}
            onlocate={locateFcCircuit} onstep={() => command('step', undefined, sheet.fc_trace.pou)}/>
        {/if}
        {#if fcReplay}
          <p class="fc-replay-status" role="status">
            検算表示 · {(highlightedFcLocation ? fcLocation.call : selectedFcCall) + 1}回目 · 実行順 {fcReplay.index + 1}
            <small>その実行位置までに観測した値を表示。強調は記録と照合できた箇所。</small>
          </p>
        {/if}
        {#if sheet.language === 'ST'}
          <St {sheet} {points} end={displayEnd}/>
        {:else if sheet.language === 'LD'}
          <LadderSheet {sheet} points={fcReplay?.values ?? points} onopencall={openSheet}
            traceLocation={highlightedFcLocation} replay={fcReplay} addressRow={addressRung?.row}
            canPickDevice={fanPicker} onpickdevice={pickFanDevice}/>
        {:else}
          <div class:fc-circuit-selected={Boolean(highlightedFcLocation)}>
            <Fbd {sheet} points={fcReplay?.values ?? points} onopencall={openFbdCall} nestedCalls={run?.fc_trace?.nested}
              traceTarget={highlightedFcLocation?.targetName} replay={fcReplay}
              canPickDevice={fanPicker} onpickdevice={pickFanDevice}/>
          </div>
        {/if}
      {/if}
    {:else if activeDocument === originalDocument && project?.has_original_info}
      <OriginalInfo projectId={project.id}/>
    {:else if activeDocument === tagFbInventory && project?.tag_fbs?.length}
      <TagFbInventory tags={project.tag_fbs} endpoint={connected && !stopped ? deviceEndpoint : undefined}
        cursor={run?.frame?.cursor}/>
    {:else if activeDocument === ladderOverview && layout?.rungs?.length}
      <p class="legend">緑は閉じている接点と ON のコイルを示します。配線の色は固定です。</p>
      {#each layout.rungs as rung}
        <h3>{rung.title}</h3>
        <Ladder {rung} {points} canPickDevice={fanPicker} onpickdevice={pickFanDevice}/>
      {/each}
    {/if}
  </section>
{/snippet}

{#snippet propertiesPane()}
  <section class="pane">
    {#if sheet}
      {#if sheet.source}
        <details><summary>保存参照</summary>
          <small>{sheet.language}本文</small><code>{sheet.source.body_member}</code>
          {#if sheet.source.row_id}<small>先頭の行ID</small><code>{sheet.source.row_id}</code>{/if}
          {#if sheet.source.mil_member}<small>MIL</small><code>{sheet.source.mil_member}</code>{/if}
          {#if sheet.execution}<small>実行IR参照</small><code>{sheet.execution.key.join(' / ')}</code>{/if}
        </details>
      {/if}
      {#if sheet.diagnostics?.length}
        <details><summary>シートの読取診断（{sheet.diagnostics.length}）</summary>
          <ul>{#each sheet.diagnostics as diagnostic}<li>{diagnostic}</li>{/each}</ul>
        </details>
      {/if}
    {/if}
  </section>
{/snippet}

{#snippet watchPane(_revealDocument, visible)}
  <WatchList projectKey={project?.sha256 ?? (project?.readiness === 'ready' ? String(activeId) : null)}
    seed={project?.watch ?? []} endpoint={visible ? watchEndpoint : undefined} cursor={run?.cursor}
    writable={run?.manual_input_types ?? {}} canWrite={!locked && paused && !historyPick}
    onwrite={(name, value) => command('reserve', [{ name, value }])}/>
{/snippet}

{#snippet inputPane()}
  <section class="pane input-pane">
    <h2>開始時入力</h2>
    {#if historyPick && inputs.length}<small>入力予約は試走中の次のスキャンに適用されます。</small>{/if}
    {#if project?.equipment_fan}
      {@const fan = project.equipment_fan}
      {@const analog = fan.analog ?? fan.module_analog}
      {@const live = run?.frame?.points ?? []}
      {@const stuckOff = Boolean(run?.fan_stuck_off)}
      {@const stuckOffAtEnd = Boolean(run?.frame?.fan_stuck_off)}
      {@const stuckOn = Boolean(run?.fan_stuck_on)}
      {@const stuckOnAtEnd = Boolean(run?.frame?.fan_stuck_on)}
      {@const frozen = Boolean(run?.fan_analog_frozen)}
      {@const frozenAtEnd = Boolean(run?.frame?.fan_analog_frozen)}
      <h3>送風機の設備応答</h3>
      <p>始動遅れ {fan.delay_ms} ms</p>
      {#if fan.control}
        <div class="actions" role="group" aria-label="送風機の試験操作">
          <button disabled={locked || (!paused && run?.state !== 'running')}
            onclick={() => command('reserve', [{name: fan.control, value: true}])}>起動</button>
          <button disabled={locked || (!paused && run?.state !== 'running')}
            onclick={() => command('reserve', [{name: fan.control, value: false}])}>停止</button>
        </div>
      {/if}
      <div class="actions" role="group" aria-label="送風機の故障試験">
        <button disabled={locked || (!paused && run?.state !== 'running') || stuckOff}
          onclick={() => command('fan_stuck_off')}>応答をOFFに固着</button>
        <button disabled={locked || (!paused && run?.state !== 'running') || stuckOn}
          onclick={() => command('fan_stuck_on')}>応答をONに固着</button>
        <button disabled={locked || (!paused && run?.state !== 'running') || !stuckOff && !stuckOn}
          onclick={() => command('fan_recover')}>固着を解除</button>
      </div>
      <p role="status">応答センサー {faultLabel(stuckOffAtEnd ? 'stuck_off' : stuckOnAtEnd ? 'stuck_on' : undefined)}
        {#if stuckOff !== stuckOffAtEnd || stuckOn !== stuckOnAtEnd} · 次のスキャンで{stuckOff || stuckOn ? '固着' : '復帰'}{/if}
      </p>
      <ul>
        <li>PLCの指令 {fan.command}　{reading(live.find(point => point.name === fan.command)?.value)}</li>
        <li>設備の運転アンサー {fan.feedback}　{reading(live.find(point => point.name === fan.feedback)?.value)}</li>
        {#each fan.answers ?? [] as answer (answer.feedback)}
          {@const fault = run?.fan_answer_faults?.[answer.feedback]}
          {@const faultAtEnd = run?.frame?.fan_answer_faults?.[answer.feedback]}
          <li>指令 {answer.command}　{reading(live.find(point => point.name === answer.command)?.value)}
            → アンサー {answer.feedback}　{reading(live.find(point => point.name === answer.feedback)?.value)}
            （始動遅れ {answer.delay_ms} ms・{faultLabel(faultAtEnd)}{#if fault !== faultAtEnd} · 次のスキャンで{fault ? '固着' : '復帰'}{/if}）
            <span class="actions" role="group" aria-label={`運転アンサー ${answer.feedback} の故障試験`}>
              <button disabled={locked || (!paused && run?.state !== 'running') || fault === 'stuck_off'}
                onclick={() => command('fan_stuck_off', undefined, undefined, undefined, answer.feedback)}>OFF固着</button>
              <button disabled={locked || (!paused && run?.state !== 'running') || fault === 'stuck_on'}
                onclick={() => command('fan_stuck_on', undefined, undefined, undefined, answer.feedback)}>ON固着</button>
              <button disabled={locked || (!paused && run?.state !== 'running') || !fault}
                onclick={() => command('fan_recover', undefined, undefined, undefined, answer.feedback)}>解除</button>
            </span>
          </li>
        {/each}
        {#if fan.running}
          <li>PLC取込値 {fan.running}　{reading(live.find(point => point.name === fan.running)?.value)}</li>
        {/if}
        {#if analog}
          <li>周波数指令 {analog.speed_command}　{analogReading(live.find(point => point.name === analog.speed_command)?.value, fan.module_analog ? 'raw' : 'Hz')}</li>
          <li>実周波数 {analog.frequency}　{analogReading(live.find(point => point.name === analog.frequency)?.value, 'Hz')}</li>
          <li>電流 {analog.current}　{analogReading(live.find(point => point.name === analog.current)?.value, 'A')}</li>
        {/if}
      </ul>
      {#if analog}
        <div class="actions" role="group" aria-label="アナログ計測の故障試験">
          <button disabled={locked || (!paused && run?.state !== 'running') || frozen}
            onclick={() => command('fan_freeze_analog')}>周波数・電流を固着</button>
          <button disabled={locked || (!paused && run?.state !== 'running') || !frozen}
            onclick={() => command('fan_recover_analog')}>アナログ固着を解除</button>
        </div>
        <p role="status">アナログ計測 {frozenAtEnd ? '固着' : '正常'}
          {#if frozen !== frozenAtEnd} · 次のスキャンで{frozen ? '固着' : '復帰'}{/if}
        </p>
      {/if}
    {/if}
    {#if project?.equipment_valve}
      {@const valve = project.equipment_valve}
      {@const live = run?.frame?.points ?? []}
      {@const frozen = Boolean(run?.fan_analog_frozen)}
      {@const frozenAtEnd = Boolean(run?.frame?.fan_analog_frozen)}
      <h3>バルブの設備応答</h3>
      <p>全開時間 {valve.travel_ms} ms</p>
      <ul>
        <li>開度指令 {valve.command}　{analogReading(live.find(point => point.name === valve.command)?.value, '%')}</li>
        <li>実開度 {valve.opening}　{analogReading(live.find(point => point.name === valve.opening)?.value, '%')}</li>
        <li>計測値 {valve.measurement}　{reading(live.find(point => point.name === valve.measurement)?.value)}</li>
      </ul>
      <div class="actions" role="group" aria-label="バルブの故障試験">
        <button disabled={locked || (!paused && run?.state !== 'running') || frozen}
          onclick={() => command('fan_freeze_analog')}>実開度を固着</button>
        <button disabled={locked || (!paused && run?.state !== 'running') || !frozen}
          onclick={() => command('fan_recover_analog')}>バルブの固着を解除</button>
      </div>
      <p role="status">実開度 {frozenAtEnd ? '固着' : '正常'}
        {#if frozen !== frozenAtEnd} · 次のスキャンで{frozen ? '固着' : '復帰'}{/if}
      </p>
    {/if}
    {#if inputs.length}
      <form onsubmit={event => {event.preventDefault(); reserve();}}>
        {#each inputs as name}
          {@const type = run.manual_input_types?.[name] ?? points.get(name)?.type}
          <label>{name}
            {#if type === 'bool'}
              <select aria-label={name} disabled={locked || !canReserveInputs} bind:value={drafts[name]}>
                <option value={undefined}>指定なし</option><option value="true">ON</option><option value="false">OFF</option>
              </select>
            {:else}
              <input aria-label={name} type={type ? 'number' : 'text'} step={limits[type] ? 1 : 'any'} min={limits[type]?.[0]} max={limits[type]?.[1]}
                disabled={locked || !canReserveInputs} placeholder={type ? '数値' : 'true / false / 数値'} value={drafts[name] ?? ''} oninput={event => drafts[name] = event.currentTarget.value}>
            {/if}
          </label>
        {/each}
        <button disabled={locked || !canReserveInputs || !Object.values(drafts).some(value => value != null && value !== '')}>入力を予約</button>
      </form>
    {:else if !project?.equipment_fan?.control}<p>手動入力の設定はありません。</p>{/if}
    {#if run?.pending_inputs?.length}
      <h3>次のスキャンに適用</h3><ul>{#each run.pending_inputs as input}<li>{input.name}　{reading(input.value)}</li>{/each}</ul>
    {/if}
    {#if project?.diagnostics?.length}<details><summary>読取診断（{project.diagnostics.length}）</summary>
      <ul>{#each project.diagnostics as diagnostic}<li>{diagnostic}</li>{/each}</ul>
    </details>{/if}
  </section>
{/snippet}

{#snippet historyPane()}
  <section class="pane history-pane">
    <button disabled={locked || !paused || Boolean(historyPick)}
      onclick={() => command('step', undefined, undefined, true)}>実効番地を記録して1回送り</button>
    {#if run?.address_trace && run.project_id === project?.id && !historyPick}
      {@const trace = run.address_trace}
      <p>{run.state === 'failed' ? '確定前に停止したスキャン' : 'END ' + run.end} · {trace.events.length} 件{trace.omitted ? `（ほか ${trace.omitted} 件は記録上限を超過）` : ''}</p>
      {#if trace.events.length}
        <!-- svelte-ignore a11y_no_noninteractive_tabindex (記録一覧をキーボードでスクロールするため) -->
        <div class="address-trace-scroll" tabindex="0" role="region" aria-label="実効番地の記録">
          <table class="address-trace">
            <thead>
              <tr><th scope="col">操作</th><th scope="col">オペランド</th><th scope="col">実効番地</th>
                <th scope="col">インデックス</th><th scope="col">実行ブロック</th></tr>
            </thead>
            <tbody>
              {#each trace.events as event}
                {@const source = event.scheduled_block}
                {@const block = source && traceBlocks.get(source.join(':'))}
                {@const row = event.ld_row}
                {@const drawings = row && traceLadderSheets.get(row[0])}
                {@const direct = drawings?.length === 1 ? drawings[0] : null}
                {@const scheduled = scheduledDrawing(block, event.scheduled_sheet)}
                <tr>
                  <td>{addressAccess[event.access]}</td>
                  <td>{traceOperand(event)}</td>
                  <td>{event.effective_address ?? '未解決'}{event.error ? '（' + event.error + '）' : ''}</td>
                  <td>{event.index_register != null ? 'Z' + event.index_register + ' = ' + (event.index_value ?? '—') : '—'}</td>
                  <td>
                    {#if source}
                      {block?.program_name ?? 'プログラム ' + source[0]}
                      {#if block?.block_name !== block?.program_name || !block?.block_name}
                        / {block?.block_name ?? 'ブロック ' + (source[1] + 1)}
                      {/if}
                    {:else if !direct}
                      —
                    {/if}
                    {#if direct}
                      <button class="trace-sheet-link" title={direct.title + ' の記録段へ'}
                        aria-label={direct.title + ' の記録段へ'}
                        onclick={() => openAddressSource(direct, row)}>記録段へ</button>
                    {:else if scheduled}
                      <button class="trace-sheet-link" title={scheduled.title} aria-label={scheduled.title + ' を開く'}
                        onclick={() => openAddressSource(scheduled, null)}>{scheduled.language} {scheduled.position}</button>
                    {:else}
                      {#each block?.sheets ?? [] as item (item.id)}
                        {#if !item.read_error}
                          {@const matchingRow = item.language === 'LD' && item.body_member === row?.[0] ? row : null}
                          <button class="trace-sheet-link" title={item.title} aria-label={item.title + ' を開く'}
                            onclick={() => openAddressSource(item, matchingRow)}>{item.language} {item.position}</button>
                        {/if}
                      {/each}
                    {/if}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {:else}
        <p>インデックス修飾またはポインタによるアクセスはありません。</p>
      {/if}
    {/if}
    <EndHistory index={historyIndex} selected={historyPick} active={Boolean(historyStamp)} loading={historyLoading}
      liveInPane={!activeDocument || currentDraft?.editing}
      indexError={historyIndexError} detailError={historyExpired ? '選択したスキャンは履歴の保持範囲外です。' : historyError}
      onpick={chooseHistory} onlive={followLive}/>
  </section>
{/snippet}
