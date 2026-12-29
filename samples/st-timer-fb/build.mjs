// タイマの FB（TP・TON・TOF、その _E の形、TIMER_…_FB_M）の途中の値を残す見本。node samples/st-timer-fb/build.mjs <出力.xml>
// SM410（0.1 秒クロック）の立上りで vnT を進めて入力を替え、立下りの後の SM409 の 3 回目の立上り（約 75ms 後）に控える。
// 控えは 1 種類 45 点ずつ：gRecQ（M3000～）は出力、gRecF（M4000～）は経過時間が今の設定と同じか、gRecO（M5000～）は ENO、
// gRecE（D4000～）は 0.1 秒単位に切り捨てた経過時間、gRecR（D5000～）は経過時間そのもの、gRecI（D3000～）は vnT。
import { writeProject } from '../st-import-xml.mjs';

const W = 45;
const L = [['vnT', 'INT'], ['vbT', 'BOOL'], ['vbP', 'BOOL'], ['vbRec', 'BOOL'], ['vbHalf', 'BOOL'], ['vnK', 'INT'], ['vbC', 'BOOL'], ['vbCp', 'BOOL'], ['vbIn', 'BOOL'], ['vbInC', 'BOOL'], ['vbEn', 'BOOL'], ['vtPt', 'TIME'], ['vdPt', 'DINT'], ['vnP3', 'INT'], ['vnP32', 'INT']];
const calls = [], recs = [], rows = [];
const add = (type, args, out, cur, preset, div) => {
  const i = rows.length;
  const [fb, q, eno] = [`Fb${i}x`, `vbQ${i}x`, `vbO${i}x`];
  const isTime = cur === 'ET';
  const e = `${isTime ? 'vt' : 'vn'}E${i}x`;
  const enabled = type.endsWith('_E');
  L.push([fb, type], [q, 'BOOL'], [e, isTime ? 'TIME' : 'INT']);
  if (enabled) L.push([eno, 'BOOL']);
  calls.push(`${fb}(${enabled ? `EN := vbEn, ENO => ${eno}, ` : ''}${args}, ${out} => ${q}, ${cur} => ${e});`);
  const at = `[${i * W} + vnT]`;
  recs.push(`gRecQ${at} := ${q};`, `vdRaw := ${isTime ? 'TIME_TO_DINT' : 'INT_TO_DINT'}(${e});`,
    `gRecE${at} := DINT_TO_INT(vdRaw / ${div});`, `gRecR${at} := DINT_TO_INT(vdRaw);`,
    `gRecF${at} := vdRaw = ${preset.startsWith('vn') ? `INT_TO_DINT(${preset})` : preset};`);
  if (enabled) recs.push(`gRecO${at} := ${eno};`);
  rows.push(type);
};
for (const t of ['TP', 'TON', 'TOF', 'TP_E', 'TON_E', 'TOF_E']) add(t, 'IN := vbIn, PT := vtPt', 'Q', 'ET', 'vdPt', 100);
for (const [t, p, d] of [['TIMER_10_FB_M', 'vnP32', 10], ['TIMER_100_FB_M', 'vnP3', 1], ['TIMER_LOW_FB_M', 'vnP3', 1], ['TIMER_HIGH_FB_M', 'vnP32', 10]]) add(t, `Coil := vbIn, Preset := ${p}, ValueIn := 0`, 'Status', 'ValueOut', p, d);
add('TIMER_CONT_FB_M', 'Coil := vbInC, Preset := 13, ValueIn := 0', 'Status', 'ValueOut', '13', 1); add('TIMER_CONTHFB_M', 'Coil := vbInC, Preset := 130, ValueIn := 0', 'Status', 'ValueOut', '130', 10);
add('TIMER_100_FB_M', 'Coil := vbIn, Preset := vnP3, ValueIn := 1', 'Status', 'ValueOut', 'vnP3', 1);
L.push(['vdRaw', 'DINT']);
const text = `vbT := SM410;
vbRec := FALSE;
vbHalf := FALSE;
IF vbT AND NOT vbP THEN
IF vnT < 44 THEN
vnT := vnT + 1;
END_IF;
END_IF;
IF vbP AND NOT vbT THEN
vbHalf := TRUE;
vnK := 0;
END_IF;
vbP := vbT;
vbC := SM409;
IF vbC AND NOT vbCp THEN
vnK := vnK + 1;
IF (vnK = 3) AND NOT vbT THEN
vbRec := (vnT > 0) AND (vnT < 42);
END_IF;
END_IF;
vbCp := vbC;
vbIn := ((vnT >= 2) AND (vnT < 4)) OR ((vnT >= 5) AND (vnT < 12)) OR (vnT = 14) OR ((vnT >= 22) AND (vnT < 30)) OR (vnT >= 38);
IF vbIn AND (vnT <> 14) THEN
vbInC := TRUE;
END_IF;
vbEn := TRUE;
IF ((vnT >= 6) AND (vnT < 8)) OR ((vnT >= 13) AND (vnT < 16)) OR (vnT = 32) OR (vnT = 39) THEN
vbEn := FALSE;
END_IF;
vtPt := T#320ms;
vdPt := 320;
vnP3 := 3;
vnP32 := 32;
IF (vnT >= 23) AND (vnT < 31) THEN
vtPt := T#520ms;
vdPt := 520;
vnP3 := 5;
vnP32 := 52;
END_IF;
${calls.join('\n')}
IF vbRec THEN
gRecI[vnT] := vnT;
${recs.join('\n')}
END_IF;
IF vbHalf AND NOT vbIn THEN
vbInC := FALSE;
END_IF;
gRecI[50] := SD0;`;
writeProject({ name: 'Capture4j', resource: 'MAIN', struct: [], globals: [{ name: 'G_CAP', vars: [['gRecQ', 'BOOL', 'M3000'], ['gRecF', 'BOOL', 'M4000'], ['gRecO', 'BOOL', 'M5000'], ['gRecE', 'INT', 'D4000'], ['gRecR', 'INT', 'D5000'], ['gRecI', 'INT', 'D3000']].map(([n, t, a]) => [n, `ARRAY[0..${n === 'gRecI' ? 59 : 899}] OF ${t}`, '', a]) }],
  programs: { P_TIMER: { locals: L, text } } });
