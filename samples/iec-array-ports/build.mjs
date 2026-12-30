// 配列の全体を FB の入力・出力に渡す IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-array-ports/build.mjs 出力.xml [プログラム名...]
// マクロ型とサブルーチン型を並べる。FB は、1 次元の配列、構造体の配列、渡された配列を別の FB へ渡す形の 3 種。
// ITSELF は、写しか引数そのものかが値に出る形で、同じ FB と呼出しを GX Works3 の CPU シミュレータで動かした。
import { writeProject } from '../st-import-xml.mjs';

const types = [['M', 'macro'], ['S', 'subroutine']];
const row = 'ARRAY[0..3] OF INT';
const ports = { inputs: [['nTbl', row], ['nPlus', 'INT']], outputs: [['nTotal', 'INT'], ['nCopy', row]] };
const table = (key, type) => ({ name: `FB_T${key}`, type, ...ports, text: `nTotal := nTbl[0] + nTbl[3] + nPlus;
nCopy[0] := nTbl[1];
nCopy[3] := nTbl[2] + nPlus;` });
// 入力は写しなので、本文で書いても呼んだ側は変わらない。サブルーチン型だけに置く
const own = { name: 'FB_OWN', type: 'subroutine', ...ports, text: `nTbl[0] := nTbl[0] + 100;
nTotal := nTbl[0];
nCopy := nTbl;` };
const spots = (key, type) => ({
  name: `FB_P${key}`, type,
  inputs: [['sSrc', 'ARRAY[1..2] OF SPOT'], ['nAt', 'INT']], outputs: [['sDst', 'ARRAY[1..2] OF SPOT']],
  text: `sDst[nAt].PX := sSrc[3 - nAt].PY;
sDst[3 - nAt] := sSrc[nAt];`,
});
const outer = (key, type) => ({ name: `FB_N${key}`, type, ...ports, locals: [['uIn', `FB_T${key}`]],
  text: 'uIn(nTbl := nTbl, nPlus := nPlus, nTotal => nTotal, nCopy => nCopy);' });
// 本文は引数の番地も読み書きする。nCopy[0]・nCopy[2]・sDst.PX は書かない
const seen = [1, 2, 3, 4].map((i) => [`nSee${i}`, 'INT']);
const moves = (at) => [[99, `D${at}`], ['nTbl[0]', 'nSee1'], [5, 'nCopy[1]'], [`D${at + 4}`, 'nSee2'],
  [98, `D${at + 6}`], ['sSrc.PX', 'nSee3'], [6, 'sDst.PY'], [`D${at + 9}`, 'nSee4']];
const rung = ([from, to], i) => `<Rung evaluationOrder="${i + 1}"><FbdObject xsi:type="DataSource" identifier="${from}"><ConnectionPointOut connectionPointOutId="1"/></FbdObject>`
  + `<FbdObject xsi:type="DataSink" identifier="${to}"><ConnectionPointIn><Connection refConnectionPointOutId="1"/></ConnectionPointIn></FbdObject></Rung>`;
const short = 'ARRAY[0..2] OF INT';
const itself = [['MS', 'macro', 'ST', 200], ['ML', 'macro', 'LD', 220], ['SS', 'subroutine', 'ST', 240], ['SL', 'subroutine', 'LD', 260]];
const touching = ([key, type, language, at]) => ({ name: `FB_${key}`, type,
  inputs: [['nTbl', short], ['sSrc', 'SPOT']], outputs: [['nCopy', short], ['sDst', 'SPOT'], ...seen],
  text: language === 'LD' ? { language, body: moves(at).map(rung).join('') } : moves(at).map(([from, to]) => `${to} := ${from};`).join('\n') });
const touched = ([key, , , at], to, base) => `${[1, 2, 3, 11, 12, 13, 21, 22, 31, 32].map((value, i) => `D${at + i} := ${value + base};`).join('\n')}
u${key}(nTbl := gTbl${key}, sSrc := gSrc${key}, nCopy => gCopy${key}, sDst => gDst${key}, ${seen.map(([name], i) => `${name} => D${to + i}`).join(', ')});
${Array.from({ length: 10 }, (_, i) => `D${to + 4 + i} := D${at + i};`).join('\n')}
${['nCopy[0]', 'nCopy[1]', 'nCopy[2]', 'sDst.PX', 'sDst.PY'].map((path, i) => `D${to + 14 + i} := u${key}.${path};`).join('\n')}`;
const fill = (name, values) => values.map((value, i) => `${name}[${i}] := ${value};`).join('\n');

writeProject({
  name: 'IecArrayPorts',
  resource: 'MAIN',
  struct: { name: 'SPOT', members: [['PX', 'INT'], ['PY', 'INT']] },
  globals: [{ name: 'G_ROWS', vars: [
    ['nSrc', row, '', 'D100'], ['nSame', row, '', 'D170'],
    ...types.flatMap(([key], i) => [
      [`nDst${key}`, row, '', `D${110 + 10 * i}`], [`nSum${key}`, 'INT', '', `D${115 + 10 * i}`],
      [`nNest${key}`, row, '', `D${130 + 10 * i}`], [`nNestSum${key}`, 'INT', '', `D${135 + 10 * i}`],
      [`sFrom${key}`, 'ARRAY[1..2] OF SPOT'], [`sTo${key}`, 'ARRAY[1..2] OF SPOT'],
    ]),
    ...itself.flatMap(([key, , , at]) => [
      [`gTbl${key}`, short, '', `D${at}`], [`gCopy${key}`, short, '', `D${at + 3}`],
      [`gSrc${key}`, 'SPOT', '', { PX: `D${at + 6}`, PY: `D${at + 7}` }], [`gDst${key}`, 'SPOT', '', { PX: `D${at + 8}`, PY: `D${at + 9}` }],
    ]),
  ] }],
  functionBlocks: [...types.flatMap(([key, type]) => [table(key, type), spots(key, type), outer(key, type)]), own, ...itself.map(touching)],
  programs: {
    TABLES: { locals: types.map(([key]) => [`u${key}`, `FB_T${key}`]), text: `${fill('nSrc', [11, 22, 33, 44])}
${types.map(([key]) => `u${key}(nTbl := nSrc, nPlus := 5, nTotal => nSum${key}, nCopy => nDst${key});`).join('\n')}` },
    NESTS: { locals: types.map(([key]) => [`u${key}`, `FB_N${key}`]), text: types.map(([key]) => `u${key}(nTbl := nSrc, nPlus := 6, nTotal => nNestSum${key}, nCopy => nNest${key});`).join('\n') },
    SPOTS: { locals: types.map(([key]) => [`u${key}`, `FB_P${key}`]), text: types.map(([key], i) => `sFrom${key}[1].PX := 1;
sFrom${key}[1].PY := 2;
sFrom${key}[2].PX := 3;
sFrom${key}[2].PY := 4;
u${key}(sSrc := sFrom${key}, nAt := 1, sDst => sTo${key});
D${150 + 10 * i} := sTo${key}[1].PX;
D${151 + 10 * i} := sTo${key}[1].PY;
D${152 + 10 * i} := sTo${key}[2].PX;
D${153 + 10 * i} := sTo${key}[2].PY;`).join('\n') },
    // 入力と出力に同じ配列を渡す
    SAMES: { locals: [['uOwn', 'FB_OWN']], text: `${fill('nSame', [7, 8, 9, 10])}
uOwn(nTbl := nSrc, nPlus := 0, nTotal => D180, nCopy => nSame);
D181 := nSrc[0];
uOwn(nTbl := nSame, nPlus := 0, nTotal => D182, nCopy => nSame);
D183 := uOwn.nCopy[0];` },
    // 1 スキャンに同じインスタンスを 2 回呼ぶ
    ITSELF: { locals: itself.map(([key]) => [`u${key}`, `FB_${key}`]),
      text: itself.flatMap((fb, i) => [touched(fb, 300 + 40 * i, 0), touched(fb, 320 + 40 * i, 50)]).join('\n') },
  },
});
