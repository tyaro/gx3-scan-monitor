export const MAX_DRAFT_BYTES = 8 * 1024 * 1024;
const MAX_ENTRIES = 100;
const encoder = new TextEncoder();
const snapshotBytes = new WeakMap();

export function draftIdentity(sheet) {
  return JSON.stringify([sheet.project_sha256, sheet.id]);
}

export function isDraftContact(edge) {
  return edge.kind === 'contact' && ['A', 'B'].includes(edge.operation.toUpperCase()) &&
    edge.operands.length === 1;
}

export function ldContactKey(rung, edge) {
  return JSON.stringify([rung.row_id, edge.cell]);
}

export function draftTargets(sheet) {
  const targets = new Map();
  if (sheet.language === 'LD') {
    for (const rung of sheet.rungs ?? []) {
      if (rung.kind !== 'grid') continue;
      for (const edge of rung.edges) {
        if (!isDraftContact(edge)) continue;
        const operation = edge.operation.toUpperCase();
        const id = ldContactKey(rung, edge);
        const operand = edge.operands[0];
        targets.set(id, {id, operation, operand, label: `${rung.title} · (${edge.cell}) · ${operand}`});
      }
    }
  }
  if (sheet.language === 'FBD') {
    const nodes = new Map((sheet.nodes ?? []).map(node => [node.local_id, node]));
    const sources = new Map();
    for (const wire of sheet.wires ?? []) {
      const node = nodes.get(wire.source_id);
      const name = node?.instance_name || node?.expression || node?.type_name || wire.source_id;
      const pin = [name, wire.source_formal].filter(Boolean).join('.');
      const pins = sources.get(wire.target_id) ?? [];
      pins.push(pin);
      sources.set(wire.target_id, pins);
    }
    for (const [id, node] of nodes) {
      if (node.node_kind !== 'outVariable') continue;
      const source = sources.get(id)?.join(', ');
      const label = `${source ? source + ' → ' : ''}${node.expression} · ID ${id}`;
      targets.set(id, {id, label, expression: node.expression});
    }
  }
  return targets;
}

function isRecord(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function hasFields(value, fields) {
  return isRecord(value) && Object.keys(value).length === fields.length &&
    fields.every(field => Object.hasOwn(value, field));
}

function isOperand(value) {
  return typeof value === 'string' && value.length <= 256 && value.trim() === value &&
    value.length > 0 && !/[\r\n]/.test(value);
}

function copyEdits(edits, language, targets) {
  if (!isRecord(edits)) throw new Error('下書きの編集項目を読み取れません。');
  const result = Object.create(null);
  for (const id of Object.keys(edits).sort()) {
    if (targets && !targets.has(id)) throw new Error(`原本シートに編集対象 ${id} が見つかりません。`);
    const edit = edits[id];
    if (language === 'LD') {
      if (!hasFields(edit, ['operation', 'operand']) || !['A', 'B'].includes(edit.operation) ||
          !isOperand(edit.operand)) throw new Error('LD接点の編集内容を読み取れません。');
      result[id] = Object.freeze({operation: edit.operation, operand: edit.operand});
    } else {
      if (!hasFields(edit, ['expression']) || !isOperand(edit.expression)) {
        throw new Error('FBD出力先の編集内容を読み取れません。');
      }
      result[id] = Object.freeze({expression: edit.expression});
    }
  }
  return Object.freeze(result);
}

function copySnapshot(value, sheet, targets) {
  if (!hasFields(value, ['ld', 'fbd', 'st']) || !(value.st === null || typeof value.st === 'string')) {
    throw new Error('下書きの履歴に読み取れない編集内容があります。');
  }
  const ld = copyEdits(value.ld, 'LD', targets);
  const fbd = copyEdits(value.fbd, 'FBD', targets);
  if (sheet && ((sheet.language !== 'LD' && Object.keys(ld).length) ||
      (sheet.language !== 'FBD' && Object.keys(fbd).length) || (sheet.language !== 'ST' && value.st !== null))) {
    throw new Error('下書きの編集内容とシートの言語が一致しません。');
  }
  return Object.freeze({ld, fbd, st: value.st});
}

function makeHistory(entries, cursor) {
  return Object.freeze({entries: Object.freeze(entries), cursor});
}

export function createDraft() {
  return makeHistory([copySnapshot({ld: {}, fbd: {}, st: null})], 0);
}

function entrySize(entry) {
  if (!snapshotBytes.has(entry)) snapshotBytes.set(entry, encoder.encode(JSON.stringify(entry)).length);
  return snapshotBytes.get(entry);
}

export function pushDraft(history, nextPayload) {
  const next = copySnapshot(nextPayload);
  if (JSON.stringify(next) === JSON.stringify(history.entries[history.cursor])) return history;
  // Leave space for the file header and the separators between snapshots.
  const budget = MAX_DRAFT_BYTES - 4096;
  let size = entrySize(next);
  if (size > budget) throw new Error('1回の編集内容が下書きの保存上限（8 MiB）を超えています。');
  let start = history.cursor + 1;
  while (start > 0 && history.cursor + 2 - start < MAX_ENTRIES) {
    size += entrySize(history.entries[start - 1]);
    if (size > budget) break;
    start--;
  }
  const entries = [...history.entries.slice(start, history.cursor + 1), next];
  return makeHistory(entries, entries.length - 1);
}

export function moveDraft(history, offset) {
  if (!Number.isInteger(offset)) return history;
  const cursor = Math.min(history.entries.length - 1, Math.max(0, history.cursor + offset));
  return cursor === history.cursor ? history : makeHistory(history.entries, cursor);
}

function checkSize(text) {
  if (typeof text !== 'string') throw new Error('下書きファイルをテキストとして読み取れません。');
  if (text.length > MAX_DRAFT_BYTES || encoder.encode(text).length > MAX_DRAFT_BYTES) {
    throw new Error('下書きファイルの上限は8 MiBです。');
  }
}

export function serializeDraft(sheet, history) {
  const text = JSON.stringify({
    format: 'gx3draft', version: 1, source_sha256: sheet.project_sha256,
    sheet_id: sheet.id, language: sheet.language, history,
  });
  checkSize(text);
  return text;
}

export function parseDraft(text, sheet) {
  checkSize(text);
  let file;
  try {
    file = JSON.parse(text);
  } catch {
    throw new Error('下書きのJSONを読み取れません。');
  }
  if (!hasFields(file, ['format', 'version', 'source_sha256', 'sheet_id', 'language', 'history']) ||
      file.format !== 'gx3draft' || file.version !== 1) throw new Error('対応する形式・版の下書きを選んでください。');
  if (file.source_sha256 !== sheet.project_sha256 || file.sheet_id !== sheet.id || file.language !== sheet.language) {
    throw new Error(`下書きの原本・シート・言語が「${sheet.title ?? sheet.id}」と一致しません。`);
  }
  if (!hasFields(file.history, ['cursor', 'entries'])) throw new Error('下書きの履歴を読み取れません。');
  const {entries, cursor} = file.history;
  if (!Array.isArray(entries) || !entries.length || entries.length > MAX_ENTRIES ||
      !Number.isInteger(cursor) || cursor < 0 || cursor >= entries.length) {
    throw new Error('下書きの履歴件数または現在位置が正しくありません。');
  }
  const targets = draftTargets(sheet);
  return makeHistory(entries.map(entry => copySnapshot(entry, sheet, targets)), cursor);
}
