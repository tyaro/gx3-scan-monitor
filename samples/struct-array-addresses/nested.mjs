// 構造体の配列の中の、構造体の配列に番地を割り付けた見本。Lone は、構造体 1 つの中の配列だけに割り付ける。
// 使い方: node samples/struct-array-addresses/nested.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';

const at = (wordAddress, wordOffset, bitAddress, bitOffset) => ({ array: { isBitDesignation: false, wordAddress, wordOffset, bitAddress, bitOffset } });
writeProject({ name: 'Nested', resource: 'MAIN',
  struct: [{ name: 'SPOT', members: [['PX', 'INT'], ['Lit', 'BOOL'], ['PY', 'INT']] },
    { name: 'HOLD', members: [['Num', 'INT'], ['Sp', 'ARRAY[0..1] OF SPOT'], ['Flag', 'BOOL'], ['Tail', 'INT']] }],
  globals: [{ name: 'G_NEST', vars: [
    ['Boxes', 'ARRAY[0..1] OF HOLD', '', at('D1300', 10, 'M1300', 8)],
    ['Lone', 'HOLD', '', { Num: 'D1340', Sp: at('D1350', 4, 'M1350', 4), Flag: 'M1340', Tail: 'D1341' }]] }],
  programs: { NEST: `Boxes[0].Num := 1; Boxes[0].Sp[0].PX := 2; Boxes[0].Sp[0].Lit := TRUE; Boxes[0].Sp[0].PY := 3; Boxes[0].Sp[1].PX := 4; Boxes[0].Sp[1].PY := 5; Boxes[0].Flag := TRUE; Boxes[0].Tail := 6;
Boxes[1].Num := 11; Boxes[1].Sp[1].PX := 14; Boxes[1].Sp[1].Lit := TRUE; Boxes[1].Tail := 16;
Lone.Num := 21; Lone.Sp[0].PX := 22; Lone.Sp[0].PY := 23; Lone.Sp[1].PX := 24; Lone.Sp[1].Lit := TRUE; Lone.Sp[1].PY := 25; Lone.Flag := TRUE; Lone.Tail := 26;` } });
