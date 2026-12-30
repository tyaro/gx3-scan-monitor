// 配列の全体を FB の入力・出力に渡す IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-array-ports/build.mjs 出力.xml [プログラム名...]
// マクロ型とサブルーチン型を並べる。FB は、1 次元の配列、構造体の配列、渡された配列を別の FB へ渡す形の 3 種。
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
  ] }],
  functionBlocks: [...types.flatMap(([key, type]) => [table(key, type), spots(key, type), outer(key, type)]), own],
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
  },
});
