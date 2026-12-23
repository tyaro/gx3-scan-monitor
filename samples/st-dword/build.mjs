// st-dword.gx3 の中身（ラベル・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-dword/build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['TOTAL', 'DWORD'], ['COUNT', 'INT']] };
const globals = [{ name: 'G_WORK', vars: [
  ['BigA', 'DWORD'], ['BigB', 'DWORD'], ['BigC', 'DWORD'], ['DwList', 'ARRAY[0..2] OF DWORD'], ['STORE', 'ARRAY[0..1] OF StoreData'], ['Pos', 'INT'],
  ['ShortBits', 'WORD'], ['Below', 'INT'], ['LongBelow', 'DINT'],
] }];
const functionBlocks = [
  { name: 'FB_DWORD', inputs: [['Given', 'DWORD']], outputs: [['Result', 'DWORD']], text: 'Result := Given;' },
  { name: 'FB_WORD', inputs: [['Given', 'WORD']], outputs: [['Result', 'WORD']], text: 'Result := Given;' },
];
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
  // Results of calls as operands, and operations as inputs of FBs and functions.
  DWORD_CALLS: {
    locals: [['CallA', 'FB_DWORD'], ['CallB', 'FB_DWORD'], ['CallC', 'FB_DWORD'], ['CallD', 'FB_DWORD'], ['CallE', 'FB_WORD']],
    text: `BigA := DWORD#16#F0000005;
BigB := DWORD#16#00000003;
ShortBits := WORD#16#FFFE;
Below := -2;
LongBelow := -5;
D180:UD := WORD_TO_DWORD(ShortBits) + BigA;
D182:UD := DINT_TO_DWORD(LongBelow) / BigB;
D184:UD := BigA - INT_TO_DWORD(Below);
${flag(186, 'DINT_TO_DWORD(LongBelow - 1) > BigA')}
CallA(Given := NOT BigA, Result => D188:UD);
CallB(Given := BigA + BigB, Result => D190:UD);
CallC(Given := BigA OR BigB OR DWORD#16#00000100, Result => D192:UD);
CallD(Given := WORD_TO_DWORD(ShortBits) XOR BigA, Result => D194:UD);
CallE(Given := NOT ShortBits, Result => D196);
D198:UD := BigA AND BigB OR DWORD#16#000000F0;
D200:UD := BigA XOR BigB XOR DWORD#16#000000FF;
D202:D := DWORD_TO_DINT(BigA + BigB);
D204 := DWORD_TO_WORD(NOT BigA);
D206:D := DWORD_TO_DINT(BigA) / 16;
${flag(208, 'DWORD_TO_DINT(BigA) < 0')}`,
  },
};
writeProject({ name: 'StDword', resource: 'ST_DWORD', struct, globals, functionBlocks, programs });
