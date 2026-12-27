// マクロ型の FB に渡した構造体の、丸ごとの代入・入れ子の呼出し・配列の要素と、
// 配列のメンバーを持つ構造体で番地が一部だけ重なる代入の見本。
// GX Works3 に取り込む IEC 61131-10 の XML を書く。使い方: node build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const struct = [
  { name: 'SPOT', members: [['PX', 'INT'], ['PY', 'INT']] },
  { name: 'ROWS', members: [['ID', 'INT'], ['LINE', 'ARRAY[0..2] OF INT'], ['TAIL', 'INT']] },
  { name: 'LANE', members: [['ID', 'INT'], ['SLOT', 'ARRAY[0..2] OF INT'], ['TRACK', 'ARRAY[0..1] OF SPOT']] },
  { name: 'WIDE', members: [['LONGS', 'ARRAY[0..2] OF DINT'], ['MARKS', 'ARRAY[0..3] OF BOOL'], ['TAIL', 'INT']] },
];
// マクロ型の本文は、引数の番地（word）も直に読み書きして、写しかどうかを見分ける
const swap = (name, word) => ({
  name, type: 'macro',
  inouts: [['sOne', 'ROWS'], ['sTwo', 'ROWS']], outputs: [['nSeen', 'INT'], ['nBack', 'INT']], locals: [['sKeep', 'ROWS']],
  text: `sKeep := sOne;
sOne := sTwo;
nSeen := D${word + 1};
D${word + 2} := 77;
sTwo := sKeep;
nBack := sOne.LINE[1];`,
});
const inner = (name, type, word) => ({
  name, type,
  inouts: [['sItem', 'SPOT']], outputs: [['nSeen', 'INT'], ['nBack', 'INT']],
  text: `sItem.PX := sItem.PX + 1;
${word ? `nSeen := D${word};\nD${word} := D${word} + 10;` : 'nSeen := sItem.PX;'}
nBack := sItem.PX;`,
});
const outer = (name, type, own, word) => ({
  name, type,
  inouts: [['sUnit', 'SPOT']], outputs: [['nSeen', 'INT'], ['nBack', 'INT'], ['nLast', 'INT'], ['nOwn', 'INT']], locals: [['uIn', own]],
  text: `sUnit.PX := sUnit.PX + 100;
uIn(sItem := sUnit, nSeen => nSeen, nBack => nBack);
nLast := ${word ? `D${word}` : 'sUnit.PX'};
nOwn := sUnit.PX;`,
});
// 渡した要素 gLanes[at] を、本文からも名前で読み書きする
const lane = (name, at) => ({
  name, type: 'macro',
  inouts: [['sItem', 'LANE']], inputs: [['nAt', 'INT']], outputs: [['nSeen', 'INT'], ['nBack', 'INT'], ['nSum', 'INT']],
  text: `sItem.SLOT[1] := sItem.SLOT[1] + 1;
sItem.SLOT[nAt] := 30;
sItem.TRACK[1].PY := 40;
nSeen := gLanes[${at}].SLOT[1];
gLanes[${at}].SLOT[0] := 50;
nBack := sItem.SLOT[0];
nSum := sItem.SLOT[nAt] + sItem.TRACK[nAt - 1].PY;`,
});
const fill = (at, values) => values.map((value, i) => `D${at + i} := ${value};`).join('\n');
const rows = (at) => ({ ID: `D${at}`, LINE: `D${at + 1}`, TAIL: `D${at + 4}` });
const spot = (at) => ({ PX: `D${at}`, PY: `D${at + 1}` });
const nests = [['MM', 'macro', 'macro'], ['MS', 'macro', 'subroutine'], ['SM', 'subroutine', 'macro'], ['SS', 'subroutine', 'subroutine']]
  .map(([key, out, own], i) => ({ key, out, own, word: 240 + 2 * i, to: 120 + 5 * i }));

writeProject({
  name: 'MacroStructs',
  resource: 'MAIN',
  struct,
  globals: [
    { name: 'G_ROWS', vars: [
      ['RowOne', 'ROWS', '', rows(200)], ['RowTwo', 'ROWS', '', rows(205)],
      ['LowRow', 'ROWS', '', rows(300)], ['HighRow', 'ROWS', '', rows(301)],
      ['LowWide', 'WIDE', '', { LONGS: 'D310', MARKS: 'M310', TAIL: 'D316' }], ['HighWide', 'WIDE', '', { LONGS: 'D312', MARKS: 'M311', TAIL: 'D318' }],
      ['LowLong', 'ARRAY[0..2] OF DINT', '', 'D330'], ['HighLong', 'ARRAY[0..2] OF DINT', '', 'D332'],
      ['LowMark', 'ARRAY[0..3] OF BOOL', '', 'M330'], ['HighMark', 'ARRAY[0..3] OF BOOL', '', 'M331'],
    ] },
    { name: 'G_SPOTS', vars: [
      ...nests.map(({ key, word }) => [`Nest${key}`, 'SPOT', '', spot(word)]),
      ['gLanes', 'ARRAY[0..2] OF LANE'],
    ] },
  ],
  functionBlocks: [
    swap('FB_SW', 200),
    ...nests.flatMap(({ key, out, own, word }) => [
      inner(`FB_I${key}`, own, key === 'MM' && word), outer(`FB_O${key}`, out, `FB_I${key}`, out === 'macro' && word),
    ]),
    lane('FB_L0', 0), lane('FB_L2', 2),
  ],
  programs: {
    // 本文での丸ごとの代入
    SWAPS: { locals: [['uSwap', 'FB_SW']], text: `${fill(200, [1, 2, 3, 4, 5, 11, 12, 13, 14, 15])}
uSwap(sOne := RowOne, sTwo := RowTwo, nSeen => D100, nBack => D101);` },
    // FB の中から、渡された構造体を別の FB に渡す
    NESTS: { locals: nests.map(({ key }) => [`u${key}`, `FB_O${key}`]), text: nests.map(({ key, word, to }) => `D${word} := 1;
u${key}(sUnit := Nest${key}, nSeen => D${to}, nBack => D${to + 1}, nLast => D${to + 2}, nOwn => D${to + 3});
D${to + 4} := D${word};`).join('\n') },
    // 構造体の配列の要素。添字 0 と 2
    LANES: { locals: [['uZero', 'FB_L0'], ['uTwo', 'FB_L2']], text: [['uZero', 0, 150], ['uTwo', 2, 160]].map(([unit, at, to]) => `gLanes[${at}].SLOT[0] := 1;
gLanes[${at}].SLOT[1] := 2;
gLanes[${at}].SLOT[2] := 3;
${unit}(sItem := gLanes[${at}], nAt := 2, nSeen => D${to}, nBack => D${to + 1}, nSum => D${to + 2});
D${to + 3} := gLanes[${at}].SLOT[0];
D${to + 4} := gLanes[${at}].SLOT[1];
D${to + 5} := gLanes[${at}].SLOT[2];
D${to + 6} := gLanes[${at}].TRACK[1].PY;`).join('\n') },
    // 番地が一部だけ重なる代入
    LAPS: `${fill(300, [1, 2, 3, 4, 5, 6])}
HighRow := LowRow;
${fill(310, [1, 0, 2, 0, 3, 0, 4, 0, 5])}
M310 := TRUE;
M311 := FALSE;
M312 := TRUE;
M313 := TRUE;
M314 := FALSE;
HighWide := LowWide;
${fill(330, [1, 0, 2, 0, 3, 0, 4, 0])}
HighLong := LowLong;
M330 := TRUE;
M331 := FALSE;
M332 := TRUE;
M333 := TRUE;
M334 := FALSE;
HighMark := LowMark;`,
  },
});
