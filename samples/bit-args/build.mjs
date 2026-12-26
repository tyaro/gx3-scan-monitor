// ワードのビットに割り付けたラベル・メンバーを FB に渡す形と、番地の重なる配列・構造体の見本。
// GX Works3 に取り込む IEC 61131-10 の XML を書く。使い方: node build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const struct = [
  { name: 'STAT', members: [['Whole', 'WORD'], ['Run', 'BOOL'], ['Trip', 'BOOL']] },
  { name: 'SPOT', members: [['PX', 'INT'], ['PY', 'INT']] },
  { name: 'DUO', members: [['One', 'SPOT'], ['Two', 'SPOT']] },
];
// word は、呼出しの bGo と bOut のラベルがあるワード。本文からも直に読み書きする
const bits = (name, type, word) => ({
  name, type,
  inouts: [['bIo', 'BOOL']], inputs: [['bGo', 'BOOL']],
  outputs: [['bOut', 'BOOL'], ['wSeen', 'WORD'], ['nIo', 'INT'], ['nGo', 'INT']],
  text: `bIo := NOT bIo;
IF bIo THEN nIo := 1; ELSE nIo := 2; END_IF;
bOut := bGo;
wSeen := ${word};
${word} := H10;
IF bGo THEN nGo := 1; ELSE nGo := 2; END_IF;`,
});
// Whole のビットに Run と Trip がある構造体を渡す
const whole = (name, type) => ({
  name, type,
  inouts: [['sUnit', 'STAT']], outputs: [['wSeen', 'WORD'], ['nRun', 'INT']],
  text: `sUnit.Run := TRUE;
wSeen := sUnit.Whole;
sUnit.Whole := H100;
IF sUnit.Run THEN nRun := 1; ELSE nRun := 2; END_IF;`,
});
// at: ラベルのワード、to: 結果
const calls = (own, unit, at, to) => `D${at} := H4;
D${at + 1} := H1;
${own}(bIo := ${unit}Io, bGo := ${unit}Go, bOut => ${unit}Out, wSeen => D${to}, nIo => D${to + 1}, nGo => D${to + 2});
D${to + 3} := D${at};
D${to + 4} := D${at + 1};
D${at} := H4;
D${at + 2} := H4000;
${own}(bIo := ${unit}Unit.Run, bGo := ${unit}Go, bOut => ${unit}Unit.Trip, wSeen => D${to + 5}, nIo => D${to + 6}, nGo => D${to + 7});
D${to + 8} := D${at};
D${to + 9} := D${at + 2};`;
const labels = (unit, at) => [
  [`${unit}Go`, 'BOOL', '', `D${at}.2`], [`${unit}Out`, 'BOOL', '', `D${at}.1`], [`${unit}Io`, 'BOOL', '', `D${at + 1}.0`],
  [`${unit}Unit`, 'STAT', '', { Whole: `D${at + 2}`, Run: `D${at + 2}.0`, Trip: `D${at + 2}.F` }],
];

writeProject({
  name: 'BitArgs',
  resource: 'MAIN',
  struct,
  globals: [
    { name: 'G_BITS', vars: [...labels('Mac', 30), ...labels('Sbr', 40)] },
    { name: 'G_PARTS', vars: [
      ['Chain', 'DUO', '', { One: { PX: 'D60', PY: 'D61' }, Two: { PX: 'D61', PY: 'D62' } }],
      ['Cross', 'DUO', '', { One: { PX: 'D64', PY: 'D65' }, Two: { PX: 'D65', PY: 'D64' } }],
      ['LowA', 'ARRAY[0..3] OF INT', '', 'D70'], ['HighA', 'ARRAY[0..3] OF INT', '', 'D71'],
      ['LowB', 'ARRAY[0..3] OF INT', '', 'D80'], ['HighB', 'ARRAY[0..3] OF INT', '', 'D81'],
    ] },
  ],
  functionBlocks: [
    bits('FB_BM', 'macro', 'D30'), bits('FB_BS', 'subroutine', 'D40'),
    whole('FB_WM', 'macro'), whole('FB_WS', 'subroutine'),
  ],
  programs: {
    MACRO: { locals: [['uBit', 'FB_BM']], text: calls('uBit', 'Mac', 30, 100) },
    SUBR: { locals: [['uBit', 'FB_BS']], text: calls('uBit', 'Sbr', 40, 110) },
    // メンバーどうしの番地が重なる構造体を VAR_IN_OUT に渡す
    UNITS: { locals: [['uMac', 'FB_WM'], ['uSbr', 'FB_WS']], text: `D32 := H2;
uMac(sUnit := MacUnit, wSeen => D120, nRun => D121);
D122 := D32;
D42 := H2;
uSbr(sUnit := SbrUnit, wSeen => D123, nRun => D124);
D125 := D42;` },
    // 写す元と先の番地が一部だけ重なる
    PARTS: `D60 := 1;
D61 := 2;
D62 := 3;
Chain.Two := Chain.One;
D64 := 1;
D65 := 2;
Cross.Two := Cross.One;
D70 := 1;
D71 := 2;
D72 := 3;
D73 := 4;
D74 := 5;
HighA := LowA;
D80 := 1;
D81 := 2;
D82 := 3;
D83 := 4;
D84 := 5;
LowB := HighB;`,
  },
});
