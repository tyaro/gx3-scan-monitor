// macro-fb-members.gx3 の中身（ラベル・マクロ型の FB・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/macro-fb-members/build.mjs 出力.xml
// マクロ型の FB を呼んだ後のインスタンスのメンバーと、Z で修飾した引数・ワードのビット・定数ラベルの添字を見る。
import { writeProject } from '../st-import-xml.mjs';

const io = { inputs: [['Given', 'INT']], outputs: [['Rest', 'INT']] };
const functionBlocks = [
  { name: 'FB_I', ...io, text: 'D300 := 5;\nRest := Given;\nD300 := 6;' },
  { name: 'FB_V', inouts: [['Port', 'INT']], outputs: [['Rest', 'INT']], text: 'Port := 5;\nRest := Io;\nIo := 8;' },
  { name: 'FB_U', ...io, text: 'IF Given = 1 THEN Rest := 7; END_IF;' },
  { name: 'FB_K', ...io, text: 'Rest := Given;' },
  { name: 'FB_R', inputs: [['Given', 'INT']], retainedOutputs: [['Rest', 'INT']], text: 'Rest := Given;' },
  // Z で修飾した引数は、本文が Z を変えると指す先も変わる
  { name: 'FB_Z', ...io, text: 'Z0 := 1;\nRest := Given;' },
  { name: 'FB_B', inputs: [['Given', 'BOOL']], outputs: [['Rest', 'INT']], text: 'D320 := 0;\nIF Given THEN Rest := 1; ELSE Rest := 2; END_IF;' },
  { name: 'FB_E', outputs: [['Flag', 'BOOL']], text: 'Flag := TRUE;\nD322 := D321;' },
  { name: 'FB_J', ...io, text: 'List[2] := 5;\nRest := Given;' },
];
writeProject({
  name: 'ProbeMember', resource: 'MAIN', struct: [], functionBlocks,
  globals: [{ name: 'G_CONST', constant: true, vars: [['C_TWO', 'INT', '2']] }, { name: 'G', vars: [['Spot', 'INT'], ['Io', 'INT'], ['List', 'ARRAY[0..4] OF INT']] }],
  programs: { P: { locals: [...functionBlocks.map(({ name }) => [`U${name}`, name]), ['Twice', 'FB_K'], ['Moved', 'FB_K']], text: `D300 := 1;
UFB_I(Given := D300, Rest => D313);
D100 := D313;
D101 := UFB_I.Given;
D102 := UFB_I.Rest;
Io := 1;
UFB_V(Port := Io, Rest => D314);
D103 := D314;
D104 := UFB_V.Port;
D105 := UFB_V.Rest;
D310 := 50;
UFB_U(Given := 0, Rest => D310);
D106 := UFB_U.Rest;
UFB_K(Given := 8, Rest => D107);
D108 := UFB_K.Given;
D109 := UFB_K.Rest;
UFB_R(Given := 9, Rest => D110);
D111 := UFB_R.Rest;
D315 := 21;
Twice(Given := 20, Rest => D316);
Twice(Given := D315, Rest => D316);
D112 := D316;
D113 := Twice.Given;
Spot := 3;
List[3] := 33;
Moved(Given := List[Spot], Rest => List[Spot]);
D114 := Moved.Given;
D115 := Moved.Rest;
D211 := 110;
D213 := 130;
Z0 := 3;
UFB_Z(Given := D210Z0, Rest => D116);
D221 := 0;
D223 := 0;
Z0 := 3;
UFB_Z(Given := 7, Rest => D220Z0);
D117 := D221;
D118 := D223;
D320 := 8;
UFB_B(Given := D320.3, Rest => D119);
D321 := 0;
D322 := 0;
UFB_E(Flag => D321.3);
D120 := D322;
D121 := D321;
List[2] := 1;
UFB_J(Given := List[C_TWO], Rest => D122);` } },
});
