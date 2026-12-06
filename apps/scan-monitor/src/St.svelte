<script>
  let { sheet, points, end, highlight = [] } = $props();
  const keywords = new Set(('AND ARRAY AT BY CASE DO ELSE ELSIF END_CASE END_FOR END_IF END_REPEAT END_STRUCT ' +
    'END_VAR END_WHILE EXIT FALSE FOR IF MOD NOT OF OR REPEAT RETURN STRUCT THEN TO TRUE UNTIL VAR ' +
    'VAR_IN_OUT VAR_INPUT VAR_OUTPUT WHILE XOR').split(' '));

  function makeSyntaxHighlighter() {
    let comments = 0;
    const codeToken = /\(\*|\/\/.*|'(?:\$[^\r\n]|''|[^'$])*'|"(?:(?:\$[^\r\n])|""|[^"$])*"|\b\d+(?:\.\d+)?(?:[Ee][+-]?\d+)?\b|\b[A-Za-z_]\w*\b/g;
    const commentToken = /\(\*|\*\)/g;
    return text => {
      const segments = [];
      let offset = 0;
      while (offset < text.length) {
        const pattern = comments ? commentToken : codeToken;
        pattern.lastIndex = offset;
        const match = pattern.exec(text);
        if (!match) {
          segments.push({ text: text.slice(offset), syntax: comments ? 'comment' : null });
          break;
        }
        if (match.index > offset) {
          segments.push({ text: text.slice(offset, match.index), syntax: comments ? 'comment' : null });
        }
        const word = match[0];
        let syntax = null;
        if (comments || word === '(*' || word.startsWith('//')) syntax = 'comment';
        else if (word[0] === "'" || word[0] === '"') syntax = 'string';
        else if (keywords.has(word.toUpperCase())) syntax = 'keyword';
        else if (/^\d/.test(word)) syntax = 'number';
        segments.push({ text: word, syntax });
        if (word === '(*') comments++;
        if (comments && word === '*)') comments--;
        offset = pattern.lastIndex;
      }
      return segments;
    };
  }

  const lines = $derived.by(() => {
    const parts = sheet.text.split(/(\r\n|\r|\n)/);
    const refs = [...(sheet.references ?? [])].sort((a, b) => a.start - b.start || b.end - a.end);
    let offset = 0;
    let next = 0;
    const rows = [];
    const highlight = makeSyntaxHighlighter();
    for (let i = 0; i < parts.length; i += 2) {
      const chars = Array.from(parts[i]);
      const last = offset + chars.length;
      const segments = [];
      const devices = new Map();
      let cursor = offset;
      while (next < refs.length && refs[next].start < last) {
        const ref = refs[next++];
        if (ref.start < cursor || ref.end <= ref.start || ref.end > last) continue;
        if (ref.start > cursor) segments.push(...highlight(chars.slice(cursor - offset, ref.start - offset).join('')));
        const text = chars.slice(ref.start - offset, ref.end - offset).join('');
        segments.push({ text, ref });
        if (!devices.has(ref.device)) devices.set(ref.device, { text, ref });
        cursor = ref.end;
      }
      if (cursor < last) segments.push(...highlight(chars.slice(cursor - offset).join('')));
      rows.push({ segments, devices: [...devices.values()] });
      offset = last + (parts[i + 1]?.length ?? 0);
    }
    return rows;
  });
  const format = new Intl.NumberFormat('ja-JP', {maximumSignificantDigits: 9, useGrouping: false});

  function reading(point) {
    if (point?.value === true) return 'ON';
    if (point?.value === false) return 'OFF';
    if (typeof point?.value === 'number') return format.format(point.value);
    return '—';
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex (The scrollable source must be reachable by keyboard.) -->
<div class="source-view" aria-label={sheet.title + 'の保存本文'} role="region" tabindex="0">
  <table>
    <tbody>
      {#each lines as line, i}
        <tr data-line={i + 1}>
          <th scope="row">{i + 1}</th>
          <td class="source-line"><code>{#each line.segments as segment}{#if segment.ref}<span class="reference" class:matched={highlight.includes(segment.ref.device)}
            data-route-reference={highlight.includes(segment.ref.device) ? '' : undefined}
            title={segment.ref.device}>{segment.text}</span>{:else if segment.syntax}<span
            class:keyword={segment.syntax === 'keyword'} class:comment={segment.syntax === 'comment'}
            class:string={segment.syntax === 'string'} class:number={segment.syntax === 'number'}>{segment.text}</span>{:else}{segment.text}{/if}{/each}</code></td>
          <td class="values">
            {#each line.devices as {text, ref} (ref.device)}
              {@const point = points.get(ref.device)}
              <span class:on={point?.value === true} data-device={ref.device}
                title={point?.reason ?? (point ? `${ref.device} · スキャン ${end}` : `${ref.device} · 値なし`)}>
                {text} <b>{reading(point)}</b>
              </span>
            {/each}
          </td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .source-view {overflow:auto;max-height:560px;border:1px solid var(--banto-border);border-radius:6px;background:var(--scan-canvas);margin-bottom:16px}
  table {width:100%;border-collapse:collapse;font:13px/1.5 ui-monospace,monospace}
  th,td {border:0;vertical-align:top;padding:3px 8px}
  th {position:sticky;left:0;background:var(--banto-surface-subtle);border-right:1px solid var(--banto-border);text-align:right;font-size:11px;font-weight:400;color:var(--banto-text-muted);user-select:none;white-space:nowrap;overflow-wrap:normal;min-width:3ch}
  .source-line {white-space:pre;tab-size:4;width:100%}
  code {display:inline;margin:0;color:var(--banto-text);font:inherit;overflow-wrap:normal}
  .reference {color:var(--banto-primary);text-decoration:underline dotted;text-underline-offset:3px}
  .reference.matched {background:var(--banto-primary-tint);font-weight:700}
  .values {white-space:nowrap;user-select:none}
  .values span {display:inline-block;margin-right:4px;padding:0 5px;border:1px solid var(--banto-border);border-radius:4px;background:var(--banto-surface);font-size:11px;color:var(--banto-text-muted)}
  .values b {color:var(--banto-text)}
  .values .on {background:var(--scan-live-fill)}
  .values .on b {color:var(--scan-live)}
  .keyword {color:var(--scan-st-keyword);font-weight:600}
  .comment {color:var(--scan-st-comment)}
  .string {color:var(--scan-st-string)}
  .number {color:var(--scan-st-number)}
</style>
