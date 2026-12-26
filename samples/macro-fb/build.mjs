// macro-fb.gx3 の中身（ラベル・マクロ型の FB・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/macro-fb/build.mjs 出力.xml
// マクロ型の FB は、変数を 1 つ書いた引数を写さず、本文から直に読み書きする。それが値に出る形を集めてある。
import { writeProject } from '../st-import-xml.mjs';

const io = { inputs: [['Given', 'INT']], outputs: [['Rest', 'INT']] };
const functionBlocks = [
  // 添字が変数の要素は、入力なら呼出しの時の値を写し、出力なら本文の後の添字の場所に写す
  { name: 'FB_P', ...io, text: 'Spot := 3;\nRest := Given;' },
  { name: 'FB_Q', ...io, text: 'Spot := 3;\nRest := Given;\nSpot := 4;' },
  // 書かない出力は、実引数の値がそのまま残る
  { name: 'FB_U', ...io, text: 'IF Given = 1 THEN Rest := 7; END_IF;' },
  { name: 'FB_K', ...io, text: 'Rest := Given;' },
  // 自分の出力を読むと、実引数の値が見える
  { name: 'FB_C', ...io, text: 'Rest := Rest + Given;' },
  { name: 'FB_L', ...io, text: 'List[3] := 99;\nRest := Given;' },
  { name: 'FB_M', ...io, text: 'Rest := 55;\nD109 := List[3];' },
  // 引数と同じ変数を本文でも使うと、どちらも同じ場所になる
  { name: 'FB_V', inouts: [['Port', 'INT']], outputs: [['Rest', 'INT']], text: 'Port := 5;\nRest := Io;\nIo := 8;' },
  { name: 'FB_I', ...io, text: 'D300 := 5;\nRest := Given;\nD300 := 6;' },
];
writeProject({
  name: 'ProbeIo', resource: 'MAIN', struct: [], functionBlocks,
  globals: [{ name: 'G', vars: [['Spot', 'INT'], ['Io', 'INT'], ['List', 'ARRAY[0..4] OF INT']] }],
  programs: { P: { locals: functionBlocks.map(({ name }) => [`U${name}`, name]), text: `List[1] := 11;
List[2] := 12;
List[3] := 13;
List[4] := 14;
Spot := 2;
UFB_P(Given := List[Spot], Rest => D100);
Spot := 2;
UFB_Q(Given := 77, Rest => List[Spot]);
D101 := List[2];
D102 := List[3];
D103 := List[4];
D310 := 50;
UFB_U(Given := 0, Rest => D310);
D104 := D310;
UFB_K(Given := 8, Rest => D311);
Spot := 3;
UFB_L(Given := List[Spot], Rest => D105);
D106 := D311;
D312 := 20;
UFB_C(Given := 3, Rest => D312);
D107 := D312;
D312 := 40;
UFB_C(Given := 3, Rest => D312);
D108 := D312;
List[3] := 13;
UFB_M(Given := 0, Rest => List[Spot]);
D300 := 1;
UFB_I(Given := D300, Rest => D313);
D110 := D313;
Io := 1;
UFB_V(Port := Io, Rest => D111);
D112 := Io;` } },
});
