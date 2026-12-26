// ST のワードのビット（Label.3・Label.F・List[Pos].0・D104.3）を使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-word-bits/build.mjs 出力.xml [プログラム名...]
// 結果は D100〜D108・D112・M100〜M103 と、数字だけの計算の D120〜D123・D124〜D129・D130 に残す。
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'PartData', members: [['ID', 'WORD'], ['SLOT', 'ARRAY[0..2] OF INT']] };
const globals = [{
  name: 'G_DEVICE',
  vars: [['Area', 'ARRAY[0..3] OF WORD', '', 'D110'], ['Words', 'ARRAY[0..3] OF WORD', '', 'D120'], ['Longs', 'ARRAY[0..2] OF DINT', '', 'D124'], ['Last', 'WORD', '', 'D130']],
}];
const functionBlocks = [{
  name: 'FB_BIT', inputs: [['Given', 'INT'], ['NewBit', 'BOOL']], outputs: [['HighBit', 'BOOL'], ['Rest', 'INT']], locals: [['Work', 'INT']],
  text: 'Work := Given;\nWork.1 := NewBit;\nHighBit := Work.F;\nRest := Work;',
}];
const programs = {
  WORD_BIT: {
    locals: [['Flags', 'INT'], ['Mark', 'WORD'], ['Pos', 'INT'], ['Num', 'INT'], ['Items', 'ARRAY[0..2] OF PartData'], ['List', 'ARRAY[0..2] OF INT'],
      ['Found', 'BOOL'], ['Unit', 'FB_BIT']],
    text: `Flags := 0;
Flags.0 := TRUE;
Flags.F := TRUE;
D100 := Flags;
Flags.0 := FALSE;
D101 := Flags;
Mark := 16#FFFF;
Mark.A := FALSE;
D102 := Mark;
Mark.9 := Mark.A;
D103 := Mark;
D104 := 5;
D104.3 := D104.2;
D104.0 := NOT D104.0;
Pos := 1;
Items[Pos].SLOT[2] := 1;
Items[Pos].SLOT[Pos + 1].4 := Items[1].SLOT[2].0;
D105 := Items[1].SLOT[2];
List[0] := 5;
List[1] := 3;
List[2] := 4;
Num := 0;
FOR Pos := 0 TO 2 DO
    IF List[Pos].0 AND NOT List[Pos].1 THEN
        Num := Num + 1;
    END_IF;
END_FOR;
D106 := Num;
Pos := 1;
Area[Pos + 1] := 0;
Area[Pos + 1].7 := TRUE;
IF D112.7 THEN
    D107 := 1;
ELSE
    D107 := 2;
END_IF;
Unit(Given := Flags, NewBit := Mark.F, HighBit => Found, Rest => D108);
M100 := Found;
M101 := D100.F;
M102 := Flags.F XOR D104.0;
M103 := Mark.A;`,
  },
  // 数字だけの部分の計算は、使う所の型で計算する
  NUMBER_TYPE: {
    locals: [['Mark', 'WORD']],
    text: `Mark := 1;
Words[0] := NOT 16#FFF0;
Words[1] := 16#0FF0 AND 16#FF00;
Words[2] := Mark + (30000 + 30000);
Words[3] := Mark + (1 + 2);
Longs[0] := 100000 + 2 * 3;
Longs[1] := (7 - 100000) / 2;
Longs[2] := 30000 + 30000;
Last := NOT (16#8000 OR 1);`,
  },
};
writeProject({ name: 'IecWordBits', resource: 'MAIN', struct, globals, functionBlocks, programs });
