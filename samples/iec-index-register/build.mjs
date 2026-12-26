// インデックスレジスタ Z で修飾したデバイス（D200Z0・W100Z0・M200Z1）を ST で使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-index-register/build.mjs 出力.xml [プログラム名...]
// 結果は D100〜D112 と M100〜M102 に残す。
import { writeProject } from '../st-import-xml.mjs';

const functionBlocks = [{
  name: 'FB_MOVE', inputs: [['Given', 'INT']], outputs: [['Rest', 'INT']],
  text: 'Z0 := 1;\nRest := Given + D210Z0;',
}];
const functions = [{ name: 'FC_TWICE', result: 'INT', inputs: [['Given', 'INT']], text: 'FC_TWICE := Given * 2;' }];
const programs = {
  Z_WORD: {
    text: `Z0 := 3;
D200Z0 := 11;
D100 := D203;
Z1 := -2;
D101 := D205Z1 + 1;
Z0 := 4;
D200Z0 := Z0 + 1;
D102 := D204;
Z0 := 16;
W100Z0 := 12;
D103 := W110;`,
  },
  Z_LOOP: {
    locals: [['Pos', 'INT'], ['List', 'ARRAY[0..12] OF INT'], ['Unit', 'FB_MOVE']],
    text: `FOR Pos := 0 TO 3 DO
    Z0 := Pos;
    D210Z0 := Pos * Pos + 1;
    List[Pos] := D210Z0;
    W120Z0 := List[Pos] * 2;
END_FOR;
D104 := W123;
Z0 := 2;
List[D210Z0 + 1] := 33;
D105 := List[6];
D106 := FC_TWICE(D210Z0) + D210Z0;
Z0 := 3;
Unit(Given := D210Z0, Rest => D107);
D108 := Z0;`,
  },
  Z_TYPE: {
    locals: [['Mark', 'WORD']],
    text: `Z1 := 5;
M200Z1 := TRUE;
M100 := M205;
B10Z1 := NOT M200Z1;
M101 := B15;
D220Z1 := 16#FFF0;
Mark := D220Z1 AND 16#00FF;
D109 := Mark;
Mark := D220Z1;
D110 := Mark;
IF D220Z1 < 0 THEN
    D111 := 1;
ELSE
    D111 := 2;
END_IF;
M102 := M200Z1 AND D220Z1 = -16;
CASE D220Z1 OF
    -16: D112 := 7;
ELSE
    D112 := 8;
END_CASE;`,
  },
};
writeProject({ name: 'IecIndexRegister', resource: 'IDX', struct: [], functionBlocks, functions, programs });
