// 番地を割り付けたグローバルラベルを使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-addresses/build.mjs 出力.xml [プログラム名...]
// CASE_LABEL は st-case-label、IO_* と ORDER は st-fb-index の本文と割付で、GX Works3 の CPU シミュレータで
// 値を確かめてある（ORDER は、FB の入力を直に読む引数だけを定数に替えた）。TYPES と SHOW は型ごとの置き方を見る。
import { writeProject } from '../st-import-xml.mjs';

const struct = [];
const globals = [
  { name: 'G_CONST', constant: true, vars: [['FIRST_POS', 'INT', '3'], ['LAST_POS', 'INT', '6'], ['MINUS_ONE', 'INT', '-1'], ['STEP_UP', 'INT', '2'], ['BIG_STEP', 'DINT', '70000'], ['RATE', 'REAL', '1.5']] },
  { name: 'G_WORK', vars: [['Pos', 'INT'], ['Num', 'INT'], ['Base', 'INT'],
    ['Hit', 'ARRAY[0..8] OF INT', '', 'D170'], ['Span', 'ARRAY[0..8] OF INT', '', 'D180']] },
  { name: 'G_AREA', vars: [['SourceList', 'ARRAY[0..19] OF INT', '', 'D100'], ['EarlyList', 'ARRAY[0..9] OF INT', '', 'D400'], ['LateList', 'ARRAY[0..9] OF INT', '', 'D410'],
    ['IoList', 'ARRAY[0..19] OF INT', '', 'D500'], ['FlagList', 'ARRAY[0..9] OF BOOL', '', 'M500']] },
  { name: 'G_TYPES', vars: [['Items', 'ARRAY[0..2] OF INT', '', 'D600'], ['Passes', 'INT', '', 'D605'], ['Longs', 'ARRAY[1..2] OF DINT', '', 'D620'], ['LongHead', 'INT', '', 'D620'],
    ['Rates', 'ARRAY[0..1] OF REAL', '', 'D630'], ['Twin', 'ARRAY[0..2] OF INT', '', 'D640'], ['Idx', 'INT', '', 'D645'],
    ['Marks', 'ARRAY[0..3] OF BOOL', '', 'M600'], ['LinkWords', 'ARRAY[0..3] OF INT', '', 'W1E'], ['LinkBits', 'ARRAY[0..1] OF BOOL', '', 'B1F']] },
];
const functionBlocks = [
  { name: 'FB_IO', inouts: [['IO', 'INT']], inputs: [['Gain', 'INT']], text: 'IO := IO + Gain;\nBase := Base + 1;' },
  { name: 'FB_FLAG', inouts: [['IO', 'BOOL']], text: 'IO := NOT IO;\nBase := Base + 1;' },
  { name: 'FB_ORDER', inputs: [['InA', 'INT'], ['InB', 'INT']], outputs: [['OutA', 'INT'], ['OutB', 'INT'], ['OutC', 'INT']],
    text: 'Base := 7;\nOutA := InA;\nOutB := InA + 1;\nOutC := InB;' },
  { name: 'FB_DOUBLE', inouts: [['IO', 'DINT']], text: 'IO := IO + IO;' },
];
const programs = {
  CASE_LABEL: `FOR Pos := 0 TO 8 DO
    CASE Pos OF
        FIRST_POS: Hit[Pos] := 1;
        LAST_POS, 8: Hit[Pos] := 2;
        STEP_UP: Hit[Pos] := 3;
    ELSE
        Hit[Pos] := 9;
    END_CASE;
    CASE Pos - 1 OF
        MINUS_ONE..0: Span[Pos] := 1;
        2..FIRST_POS: Span[Pos] := 2;
        5, LAST_POS..7: Span[Pos] := 3;
    ELSE
        Span[Pos] := 9;
    END_CASE;
END_FOR;`,
  IO_SETUP: `FOR Num := 0 TO 19 BY 1 DO
    SourceList[Num] := 100 + Num;
    IoList[Num] := 200 + Num;
END_FOR;
FOR Num := 0 TO 9 BY 1 DO
    FlagList[Num] := FALSE;
END_FOR;`,
  IO_CALL: { locals: [['Io1', 'FB_IO']], text: 'Base := 1;\nIo1(IO := IoList[Base + 1], Gain := 1000);' },
  IO_PLAIN: { locals: [['Io1', 'FB_IO']], text: 'Base := 5;\nIo1(IO := IoList[Base], Gain := 2000);' },
  IO_FLAG: { locals: [['Flag1', 'FB_FLAG']], text: 'Base := 1;\nFlag1(IO := FlagList[Base + 2]);' },
  ORDER: {
    locals: [['Order1', 'FB_ORDER'], ['Got', 'INT']],
    text: `Base := 4;
Order1(InA := SourceList[Base + 5], InB := 80, OutA => EarlyList[Base + 1], OutB => LateList[Base], OutC => Got);
D420 := Got;
D421 := Base;`,
  },
  // 番地の直書きとラベル、番地が重なる DINT と INT のラベルは、同じ場所を見る
  TYPES: {
    locals: [['Double1', 'FB_DOUBLE']],
    text: `Passes := Passes + 1;
Idx := 1;
Items[0] := 5;
D601 := 6;
Items[Idx + 1] := Items[Idx] + 1;
Twin := Items;
Longs[1] := BIG_STEP;
Longs[Idx + 1] := Longs[Idx] + Longs[1];
D650 := LongHead;
Rates[0] := RATE;
Rates[Idx] := Rates[0] + Rates[0];
Marks[0] := TRUE;
Marks[Idx + 1] := Marks[0] AND NOT Marks[1];
LinkBits[Idx] := TRUE;
FOR Idx := 0 TO 3 DO
    LinkWords[Idx] := Idx + 10;
END_FOR;
D651 := W20;
Idx := 2;
Double1(IO := Longs[Idx]);`,
  },
  SHOW: 'D652 := Items[2] + Passes;\nIF Marks[2] AND B20 THEN\n    D653 := 1;\nELSE\n    D653 := 2;\nEND_IF;',
};

writeProject({ name: 'IecAddresses', resource: 'MAIN', struct, globals, functionBlocks, programs });
