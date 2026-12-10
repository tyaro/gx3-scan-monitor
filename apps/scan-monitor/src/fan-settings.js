export const fanRoles = [
  ['command', '運転指令'],
  ['feedback', '運転アンサー'],
  ['running', 'PLC取込値（任意）']
];

export const fanAnalogRoles = [
  ['speed_command', '周波数指令（Hz）'],
  ['frequency', '実周波数（Hz）'],
  ['current', '電流（A）']
];

function realAddress(name) {
  const match = /^(?:D(\d+)|W([0-9A-F]+)):E$/.exec(name);
  if (!match) return null;
  const area = match[1] ? 'D' : 'W';
  const radix = area === 'D' ? 10 : 16;
  const address = Number.parseInt(match[1] ?? match[2], radix);
  return address < 0xffffffff ? {area, address, name:area + address.toString(radix).toUpperCase() + ':E'} : null;
}

export function fanDevice(role, raw) {
  const name = raw?.trim().toUpperCase();
  if (fanAnalogRoles.some(([field]) => field === role)) return realAddress(name)?.name ?? null;
  const match = role === 'feedback' ? /^X([0-9A-F]+)$/.exec(name) :
    /^(?:([YB])([0-9A-F]+)|([ML])(\d+))$/.exec(name);
  if (!match) return null;
  const area = role === 'feedback' ? 'X' : match[1] ?? match[3];
  const radix = area === 'M' || area === 'L' ? 10 : 16;
  const address = Number.parseInt(role === 'feedback' ? match[1] : match[2] ?? match[4], radix);
  return address <= 0xffffffff ? area + address.toString(radix).toUpperCase() : null;
}

export function fanDefinition(draft) {
  const command = fanDevice('command', draft.command);
  const feedback = fanDevice('feedback', draft.feedback);
  const running = fanDevice('running', draft.running);
  if (!command) throw new Error('運転指令はY・M・B・Lのビット番地を指定してください。');
  if (!feedback) throw new Error('運転アンサーはXのビット番地を指定してください。');
  if (draft.running?.trim() && !running) throw new Error('PLC取込値はY・M・B・Lのビット番地を指定してください。');
  if (running === command) throw new Error('運転指令とPLC取込値は別の番地を指定してください。');
  if (!Number.isInteger(draft.delay_ms) || draft.delay_ms < 0 || draft.delay_ms > 60_000) {
    throw new Error('始動遅れは0〜60000 msの整数で指定してください。');
  }
  const definition = { version: 1, command, feedback, ...(running ? { running } : {}), delay_ms: draft.delay_ms };
  if (draft.module_analog) definition.module_analog = draft.module_analog;
  // 複数の運転アンサーは編集画面では変えず、読み込んだ定義のまま保存し直す。
  if (draft.answers?.length) definition.answers = draft.answers;
  if (draft.analog_enabled) {
    const bindings = fanAnalogRoles.map(([role, label]) => {
      const name = fanDevice(role, draft[role]);
      if (!name) throw new Error(label + 'はD・WのREAL番地を指定してください。例 D100:E');
      return [role, realAddress(name)];
    });
    if (bindings.some(([, a], i) => bindings.slice(i + 1).some(([, b]) =>
      a.area === b.area && Math.abs(a.address - b.address) < 2))) {
      throw new Error('周波数指令・実周波数・電流のREAL範囲が重複しています。');
    }
    const {rated_hz, rated_amps, ramp_hz_per_sec} = draft;
    if ([rated_hz, rated_amps, ramp_hz_per_sec].some(value => !Number.isFinite(Math.fround(value)) ||
        !(Math.fround(value) > 0))) throw new Error('定格値と追従速度には正の有限値を指定してください。');
    definition.analog = {
      ...Object.fromEntries(bindings.map(([role, binding]) => [role, binding.name])),
      rated_hz, rated_amps, ramp_hz_per_sec
    };
  }
  return definition;
}
