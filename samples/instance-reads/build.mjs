// FB のインスタンスの中の構造体と配列を、呼ぶ側から読む見本。マクロ型とサブルーチン型を並べる。
// GX Works3 に取り込む IEC 61131-10 の XML を書く。使い方: node build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const struct = [
  { name: 'SPOT', members: [['PX', 'INT'], ['PY', 'INT']] },
  { name: 'LANE', members: [['ID', 'INT'], ['SLOT', 'ARRAY[0..2] OF INT'], ['TRACK', 'ARRAY[0..1] OF SPOT']] },
];
const types = [['M', 'macro'], ['S', 'subroutine']];
const each = (make) => types.map(([key, type], i) => make(key, i, type));
const kinds = each((key, _, type) => ({
  name: `FB_K${key}`, type,
  inputs: [['nGiven', 'INT']],
  outputs: [['sDst', 'LANE'], ['Spots', 'ARRAY[1..2] OF SPOT'], ['Nums', 'ARRAY[0..2] OF INT']],
  text: `sDst.ID := nGiven;
sDst.SLOT[1] := nGiven + 10;
sDst.SLOT[2] := nGiven + 20;
sDst.TRACK[1].PY := nGiven + 30;
Spots[2].PX := nGiven + 40;
Nums[0] := nGiven + 50;
Nums[2] := nGiven + 60;`,
}));
// 停電保持の出力。本文が引数の番地（D230・D232）も読んで、写しかどうかを見分ける
const keeps = each((key, i, type) => ({
  name: `FB_R${key}`, type,
  inputs: [['nGiven', 'INT']], outputs: [['nSeen', 'INT']], retainedOutputs: [['sKept', 'SPOT']],
  text: `sKept.PX := nGiven;
nSeen := D${230 + 2 * i};
sKept.PY := nGiven + 1;`,
}));
const units = (name) => types.map(([key]) => [`u${key}`, `${name}${key}`]);

writeProject({
  name: 'InstanceReads',
  resource: 'MAIN',
  struct,
  globals: [{ name: 'G_LANES', vars: [
    ...each((key, i) => [`Kept${key}`, 'SPOT', '', { PX: `D${230 + 2 * i}`, PY: `D${231 + 2 * i}` }]),
    ['gLanes', 'ARRAY[0..1] OF LANE'], ['gCopies', 'ARRAY[0..1] OF LANE'], ['gSpot', 'SPOT'],
  ] }],
  functionBlocks: [...kinds, ...keeps],
  programs: {
    // 出力を書かない呼出しの後で、インスタンスから読む
    READS: { locals: [...units('FB_K'), ['nAt', 'INT']], text: `nAt := 2;\n${each((key, i) => {
      const [unit, at] = [`u${key}`, 100 + 10 * i];
      return `${unit}(nGiven := ${3 + i});
D${at} := ${unit}.sDst.ID;
D${at + 1} := ${unit}.sDst.SLOT[1];
D${at + 2} := ${unit}.sDst.SLOT[nAt];
D${at + 3} := ${unit}.sDst.TRACK[1].PY;
D${at + 4} := ${unit}.Spots[2].PX;
D${at + 5} := ${unit}.Nums[0];
D${at + 6} := ${unit}.Nums[nAt];`;
    }).join('\n')}` },
    // 出力に引数を書くと、マクロ型のインスタンスには値が入らない
    GIVEN: { locals: units('FB_K'), text: each((key, i) => {
      const at = 120 + 5 * i;
      return `u${key}(nGiven := 5, sDst => gLanes[${i}]);
D${at} := gLanes[${i}].SLOT[1];
D${at + 1} := u${key}.sDst.SLOT[1];
D${at + 2} := u${key}.sDst.TRACK[1].PY;
D${at + 3} := u${key}.Nums[2];`;
    }).join('\n') },
    KEEPS: { locals: units('FB_R'), text: each((key, i) => {
      const at = 130 + 5 * i;
      return `D${230 + 2 * i} := 0;
D${231 + 2 * i} := 0;
u${key}(nGiven := 6, nSeen => D${at}, sKept => Kept${key});
D${at + 1} := u${key}.sKept.PX;
D${at + 2} := u${key}.sKept.PY;`;
    }).join('\n') },
    // インスタンスの中の構造体を丸ごと写す
    WHOLE: { locals: units('FB_K'), text: each((key, i) => {
      const at = 140 + 5 * i;
      return `u${key}(nGiven := 7);
gCopies[${i}] := u${key}.sDst;
D${at} := gCopies[${i}].SLOT[2];
D${at + 1} := gCopies[${i}].TRACK[1].PY;
gSpot := u${key}.Spots[2];
D${at + 2} := gSpot.PX;
gSpot := u${key}.sDst.TRACK[1];
D${at + 3} := gSpot.PY;`;
    }).join('\n') },
    // 名前を書かずに、宣言の順に全部渡す
    ORDER: { locals: units('FB_R'), text: each((key, i) => `D${230 + 2 * i} := 0;
D${231 + 2 * i} := 0;
D${150 + i} := 9;
u${key}(6, D${150 + i}, Kept${key});`).join('\n') },
  },
});
