// FB・ファンクションの引数と本文が同じ変数を使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-macro-fb/build.mjs 出力.xml [macro|subroutine]
// マクロ型の FB は、変数を 1 つ書いた引数を写さず、本文から直に読み書きする。サブルーチン型と、式の引数と、ファンクションは写す。
import { writeProject } from '../st-import-xml.mjs';

const [functionBlockType = 'macro'] = process.argv.splice(3, 1);
const io = { inputs: [['Given', 'INT']], outputs: [['Rest', 'INT']] };
const functionBlocks = [
  { name: 'FB_Z', ...io, text: 'Z0 := 1;\nRest := Given;' },
  { name: 'FB_D', ...io, text: 'D300 := 5;\nRest := Given;' },
  { name: 'FB_G', ...io, text: 'Shared := 5;\nRest := Given;' },
  { name: 'FB_L', ...io, text: 'List[2] := 5;\nItem.PX := 5;\nRest := Given;' },
  { name: 'FB_R', ...io, text: 'Rest := 5;\nRest := Rest + Given;' },
  { name: 'FB_O', ...io, text: 'Rest := 5;\nD301 := D300;\nRest := 6;' },
  { name: 'FB_S', ...io, text: 'Rest := D300;' },
  { name: 'FB_N', ...io, locals: [['In','FB_G']], text: 'In(Given := Given, Rest => Rest);' },
  { name: 'FB_K', ...io, text: 'Rest := Given;' },
  { name: 'FB_B', inputs: [['Given','BOOL']], outputs: [['Rest','INT']], text: 'M300 := FALSE;\nIF Given THEN Rest := 1; ELSE Rest := 2; END_IF;' },
];
const functions = [
  { name: 'FC_D', result: 'INT', inputs: [['Given','INT']], text: 'D300 := 5;\nFC_D := Given;' },
  { name: 'FC_Z', result: 'INT', inputs: [['Given','INT']], text: 'Z0 := 1;\nFC_Z := Given;' },
];
writeProject({
  name: 'ProbeIo', resource: 'MAIN', functionBlockType, functionBlocks, functions,
  struct: { name: 'Spot', members: [['PX', 'INT'], ['PY', 'INT']] },
  globals: [{ name: 'G', vars: [['Shared', 'INT'], ['Item', 'Spot'], ['List', 'ARRAY[0..4] OF INT']] }],
  programs: { P: { locals: functionBlocks.map(({ name }) => [`U${name}`, name]), text: `D211 := 110;
D213 := 130;
Z0 := 3;
UFB_Z(Given := D210Z0, Rest => D100);
D300 := 1;
UFB_D(Given := D300, Rest => D101);
Shared := 1;
UFB_G(Given := Shared, Rest => D102);
List[2] := 1;
UFB_L(Given := List[2], Rest => D103);
Item.PX := 1;
UFB_L(Given := Item.PX, Rest => D104);
D300 := 1;
UFB_R(Given := D300, Rest => D300);
D105 := D300;
D300 := 1;
UFB_O(Given := 0, Rest => D300);
D106 := D301;
D300 := 1;
UFB_S(Given := D300, Rest => D107);
D108 := D300;
Shared := 1;
UFB_N(Given := Shared, Rest => D109);
D300 := 1;
D110 := FC_D(D300);
Z0 := 3;
D111 := FC_Z(D210Z0);
M300 := TRUE;
UFB_B(Given := M300, Rest => D112);
D300 := 1;
UFB_D(Given := D300 + 0, Rest => D113);` } },
});
