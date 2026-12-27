// 構造体を FB の入力・出力に渡す見本。マクロ型とサブルーチン型を並べる。
// GX Works3 に取り込む IEC 61131-10 の XML を書く。使い方: node build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const struct = [
  { name: 'SPOT', members: [['PX', 'INT'], ['PY', 'INT']] },
  { name: 'LANE', members: [['ID', 'INT'], ['SLOT', 'ARRAY[0..2] OF INT'], ['TRACK', 'ARRAY[0..1] OF SPOT']] },
];
const types = [['M', 'macro'], ['S', 'subroutine']];
const spots = { inputs: [['sSrc', 'SPOT']], outputs: [['sDst', 'SPOT']] };
// マクロ型の本文は、引数の番地（word）も直に読み書きして、写しかどうかを見分ける
const ports = (key, type, word) => ({
  name: `FB_P${key}`, type,
  inputs: spots.inputs, outputs: [...spots.outputs, ['nIn', 'INT'], ['nOut', 'INT'], ['nKept', 'INT']],
  text: `${word ? `D${word} := D${word} + 10;\n` : ''}nIn := sSrc.PX;
sDst.PX := sSrc.PX + 1;
nOut := ${word ? `D${word + 2}` : 'sDst.PX'};
nKept := sDst.PY;`,
});
// 入力と出力に同じ変数を渡すと、写しかどうかで sDst.PY が変わる
const alias = (name, type) => ({ name, type, ...spots, text: `sDst.PX := sSrc.PX + 1;
sDst.PY := sSrc.PX;` });
const outer = (name, type, own) => ({ name, type, ...spots, locals: [['uIn', own]], text: `uIn(sSrc := sSrc, sDst => sDst);
sDst.PY := sDst.PY + sSrc.PY;` });
const whole = (key, type) => ({ name: `FB_W${key}`, type, ...spots, text: `sDst := sSrc;
sDst.PX := sDst.PX + 1;` });
const lane = (key, type) => ({
  name: `FB_L${key}`, type,
  inputs: [['sSrc', 'LANE'], ['nAt', 'INT']], outputs: [['sDst', 'LANE'], ['nKept', 'INT']],
  text: `sDst.ID := sSrc.ID;
sDst.SLOT[1] := sSrc.SLOT[1] + 1;
sDst.SLOT[nAt] := sSrc.TRACK[1].PY;
nKept := sDst.SLOT[0];`,
});
const fill = (at, values) => values.map((value, i) => `D${at + i} := ${value};`).join('\n');
const spot = (at) => ({ PX: `D${at}`, PY: `D${at + 1}` });
const nests = types.flatMap(([out, outType]) => types.map(([own, ownType]) => ({ key: out + own, outType, ownType })))
  .map((nest, i) => ({ ...nest, at: 220 + 2 * i }));

writeProject({
  name: 'StructPorts',
  resource: 'MAIN',
  struct,
  globals: [{ name: 'G_SPOTS', vars: [
    ...types.flatMap(([key], i) => [
      [`In${key}`, 'SPOT', '', spot(200 + 4 * i)], [`Out${key}`, 'SPOT', '', spot(202 + 4 * i)],
      [`Same${key}`, 'SPOT', '', spot(210 + 2 * i)],
      [`From${key}`, 'SPOT', '', spot(230 + 4 * i)], [`To${key}`, 'SPOT', '', spot(232 + 4 * i)],
    ]),
    ...nests.map(({ key, at }) => [`Nest${key}`, 'SPOT', '', spot(at)]),
    ['gLanes', 'ARRAY[0..3] OF LANE'],
  ] }],
  functionBlocks: [
    ports('M', 'macro', 200), ports('S', 'subroutine'),
    ...types.flatMap(([key, type]) => [alias(`FB_A${key}`, type), whole(key, type), lane(key, type)]),
    ...nests.map(({ key, outType, ownType }) => outer(`FB_N${key}`, outType, `FB_A${ownType === 'macro' ? 'M' : 'S'}`)),
  ],
  programs: {
    PORTS: { locals: types.map(([key]) => [`u${key}`, `FB_P${key}`]), text: types.map(([key], i) => `${fill(200 + 4 * i, [1, 2, 100, 200])}
u${key}(sSrc := In${key}, sDst => Out${key}, nIn => D${100 + 3 * i}, nOut => D${101 + 3 * i}, nKept => D${102 + 3 * i});`).join('\n') },
    ALIAS: { locals: types.map(([key]) => [`u${key}`, `FB_A${key}`]), text: types.map(([key], i) => `${fill(210 + 2 * i, [1, 10])}
u${key}(sSrc := Same${key}, sDst => Same${key});`).join('\n') },
    // FB の中から、渡された構造体を別の FB に渡す
    NESTS: { locals: nests.map(({ key }) => [`u${key}`, `FB_N${key}`]), text: nests.map(({ key, at }) => `${fill(at, [1, 10])}
u${key}(sSrc := Nest${key}, sDst => Nest${key});`).join('\n') },
    // 構造体の配列の要素。1 つの型ごとに 2 つ使う
    LANES: { locals: types.map(([key]) => [`u${key}`, `FB_L${key}`]), text: types.map(([key], i) => {
      const [own, to, at] = [`gLanes[${2 * i}]`, `gLanes[${2 * i + 1}]`, 120 + 10 * i];
      return `${own}.ID := 7;
${own}.SLOT[1] := 20;
${own}.TRACK[1].PY := 40;
${to}.SLOT[0] := 50;
${to}.TRACK[0].PX := 60;
u${key}(sSrc := ${own}, nAt := 2, sDst => ${to}, nKept => D${at});
D${at + 1} := ${to}.ID;
D${at + 2} := ${to}.SLOT[0];
D${at + 3} := ${to}.SLOT[1];
D${at + 4} := ${to}.SLOT[2];
D${at + 5} := ${to}.TRACK[0].PX;`;
    }).join('\n') },
    // 入力か出力を書かない呼出しと、インスタンスのメンバー
    OMITS: { locals: types.map(([key]) => [`u${key}`, `FB_W${key}`]), text: types.map(([key], i) => {
      const [at, to] = [230 + 4 * i, 140 + 5 * i];
      return `${fill(at, [5, 6, 100, 200])}
u${key}(sSrc := From${key});
D${to} := u${key}.sDst.PX;
D${to + 1} := u${key}.sDst.PY;
u${key}(sDst => To${key});
D${to + 2} := u${key}.sDst.PX;`;
    }).join('\n') },
  },
});
