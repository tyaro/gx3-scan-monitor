// SR・RS・R_TRIG・F_TRIG・CTU・CTD・CTUD（EN なしと _E の形）と COUNTER_FB_M の、毎スキャンの出力を残す見本。
// node samples/st-fb-enable/build.mjs <出力.xml>
// 起動から 60 スキャンの入力を決め打ちにする。入力が ON のまま続く所と、EN が OFF の間の立上り・立下り・リセットを含む。
// 控えは 1 列 64 点ずつ：gRecB（M3000～）はビットの出力、gRecI（D3000～）は数、gEnd[0]（D2990）は進んだスキャン、gEnd[1] は SD0。
import { writeProject } from '../st-import-xml.mjs';

const N = 60, W = 64;
const inputs = {
  vbIn1: '010111001010110101100011010010110010101110010100110101011010',
  vbIn2: '000001000001100000010001000110010001001000011100001001000110',
  vbIn3: '000000000000001000000000001100000000000010000000010000000000',
  vbIn4: '100000000000000000100000000000100000100000000100010000100000',
  vbEn: '111111010011011001111010011111011100011111010111111001101111',
};
const L = [['nNo', 'INT'], ...Object.keys(inputs).map((k) => [k, 'BOOL'])];
const calls = [], recs = [];
let bits = 0, words = 0;
const add = (fb, args, outputs) => {
  const k = calls.length, enabled = fb.endsWith('_E');
  L.push([`Fb${k}x`, fb]);
  const list = (enabled ? [['ENO', 'B']] : []).concat(outputs).map(([name, type], j) => {
    const v = `v${type}${k}q${j}x`;
    L.push([v, type === 'B' ? 'BOOL' : 'INT']);
    recs.push(type === 'B' ? `gRecB[${bits++ * W} + nNo] := ${v};` : `gRecI[${words++ * W} + nNo] := ${v};`);
    return `${name} => ${v}`;
  });
  calls.push(`Fb${k}x(${enabled ? `EN := vbEn, ${list.shift()}, ` : ''}${args}, ${list.join(', ')});`);
};
const blocks = [
  ['SR', 'S1 := vbIn1, R := vbIn2', [['Q1', 'B']]],
  ['RS', 'S := vbIn1, R1 := vbIn2', [['Q1', 'B']]],
  ['R_TRIG', 'CLK := vbIn1', [['Q', 'B']]],
  ['F_TRIG', 'CLK := vbIn1', [['Q', 'B']]],
  ['CTU', 'CU := vbIn1, R := vbIn3, PV := 3', [['Q', 'B'], ['CV', 'I']]],
  ['CTD', 'CD := vbIn1, LD := vbIn4, PV := 3', [['Q', 'B'], ['CV', 'I']]],
  ['CTUD', 'CU := vbIn1, CD := vbIn2, R := vbIn3, LD := vbIn4, PV := 3', [['QU', 'B'], ['QD', 'B'], ['CV', 'I']]],
];
for (const block of blocks) add(...block);
add('COUNTER_FB_M', 'Coil := vbIn1, Preset := 5, ValueIn := 1', [['ValueOut', 'I'], ['Status', 'B']]);
for (const [fb, args, outputs] of blocks) add(`${fb}_E`, args, outputs);
const runs = (s) => [...s.matchAll(/1+/g)].map(({ 0: run, index }) => (run.length === 1
  ? `(nNo = ${index + 1})` : `((nNo >= ${index + 1}) AND (nNo <= ${index + run.length}))`));
const set = Object.entries(inputs).flatMap(([k, s]) => [`${k} := FALSE;`, ...runs(s).map((on) => `IF ${on} THEN\n${k} := TRUE;\nEND_IF;`)]);
const text = `IF nNo < ${N} THEN
nNo := nNo + 1;
${set.join('\n')}
${calls.join('\n')}
${recs.join('\n')}
gEnd[0] := nNo;
END_IF;
gEnd[1] := SD0;`;
writeProject({
  name: 'Capture4k', resource: 'MAIN', struct: [],
  globals: [{ name: 'G_CAP', vars: [['gRecB', `ARRAY[0..${bits * W - 1}] OF BOOL`, '', 'M3000'],
    ['gRecI', `ARRAY[0..${words * W - 1}] OF INT`, '', 'D3000'], ['gEnd', 'ARRAY[0..3] OF INT', '', 'D2990']] }],
  programs: { P_FB: { locals: L, text } },
});
