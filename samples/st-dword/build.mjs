// st-dword.gx3 の中身（ラベル・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-dword/build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['TOTAL', 'DWORD'], ['COUNT', 'INT']] };
const globals = [{ name: 'G_WORK', vars: [
  ['BigA', 'DWORD'], ['BigB', 'DWORD'], ['BigC', 'DWORD'], ['DwList', 'ARRAY[0..2] OF DWORD'], ['STORE', 'ARRAY[0..1] OF StoreData'], ['Pos', 'INT'],
] }];
const flag = (at, condition) => `D${at} := 0;
IF ${condition} THEN
    D${at} := 1;
END_IF;`;
const programs = {
  DWORD_OPS: `BigA := DWORD#16#F0000005;
BigB := DWORD#16#00000003;
Pos := 1;
BigC := BigA + BigB;
D130:UD := BigC;
D132:UD := BigA - BigB;
D134:UD := BigA / BigB;
D136:UD := BigA MOD BigB;
D138:UD := BigB * BigB;
D140:UD := BigA AND DWORD#16#0000FFFF;
D142:UD := BigA OR BigB;
D144:UD := BigA XOR BigB;
D146:UD := NOT BigA;
D148:UD := BigB - BigA;
D150:UD := BigA * BigB;
D152:UD := BigA + BigA;
D154:UD := (BigA + BigB) / (BigB + BigB) - BigB;
DwList[Pos] := BigA / BigB;
D156:UD := DwList[1] + BigB;
STORE[Pos].TOTAL := DwList[Pos] * BigB;
D158:UD := STORE[1].TOTAL;
D160:UD := D156:UD + D158:UD;`,
  DWORD_COMPARE: [
    [170, 'BigA > BigB'], [171, 'BigB < BigA'], [172, 'BigA < BigB'], [173, 'BigA >= DWORD#16#F0000005'], [174, 'BigB <= BigA'],
    [175, 'BigA = DWORD#16#F0000005 AND BigA <> BigB'], [176, 'DwList[Pos] > BigA'], [177, 'STORE[Pos].TOTAL + BigB > BigA'],
  ].map(([at, condition]) => flag(at, condition)).join('\n'),
};
writeProject({ name: 'StDword', resource: 'ST_DWORD', struct, globals, programs });
