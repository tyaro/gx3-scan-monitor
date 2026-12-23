// st-nested-index.gx3 の中身（ラベル・FB・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-nested-index/build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['ID', 'WORD'], ['COUNT', 'INT'], ['SLOT', 'ARRAY[0..2] OF INT']] };
const globals = [{ name: 'G_WORK', vars: [
  ['Order', 'ARRAY[0..4] OF INT'], ['Table', 'ARRAY[0..4] OF INT', '', 'D600'], ['Marks', 'ARRAY[0..4] OF BOOL'], ['LongOrder', 'ARRAY[0..4] OF DINT'],
  ['STORE', 'ARRAY[0..4] OF StoreData'], ['Pos', 'INT'],
] }];
const functionBlocks = [{
  name: 'FB_NEXT', inouts: [['Kept', 'INT']], inputs: [['Given', 'INT']], outputs: [['Result', 'INT']],
  text: 'Result := Given + 1;\nKept := Kept + 100;',
}];
const programs = {
  NEST_SET: `Order[0] := 3;
Order[1] := 0;
Order[2] := 4;
Order[3] := 2;
Order[4] := 1;
FOR Pos := 0 TO 4 BY 1 DO
    Table[Pos] := 10 + Pos;
    Marks[Pos] := FALSE;
    LongOrder[Pos] := 4 - INT_TO_DINT(Pos);
    STORE[Pos].COUNT := 20 + Pos;
    STORE[Pos].SLOT[0] := 2;
    STORE[Pos].SLOT[1] := 0;
    STORE[Pos].SLOT[2] := 1;
END_FOR;
Pos := 2;`,
  NEST_INDEX: `D100 := Table[Order[0]];
D101 := Table[Order[Pos]];
D102 := Table[Order[Pos + 1]];
D103 := Table[Order[Pos] - 1];
Table[Order[Pos]] := 77;
D104 := Table[4];
Table[Order[1]] := Table[Order[4]] + 1;
D105 := Table[0];
D106 := STORE[Order[Pos]].COUNT;
STORE[Order[3]].COUNT := 55;
D107 := STORE[2].COUNT;
D108 := Table[Order[Order[0]]];
D109 := Table[LongOrder[1]];
Marks[Order[0]] := TRUE;
IF Marks[Order[0]] AND Table[Order[0]] = 13 THEN
    D110 := 1;
ELSE
    D110 := 2;
END_IF;
D111 := Table[STORE[0].COUNT - 19];
D112 := Table[STORE[Pos].SLOT[2]];
D113 := STORE[Order[Pos]].SLOT[Order[4]];
STORE[Order[0]].COUNT.F := TRUE;
D114 := STORE[3].COUNT;`,
  NEST_CALL: {
    locals: [['NextOne', 'FB_NEXT']],
    text: `BMOV(TRUE, Table[Order[4]], 2, D120);
NextOne(Kept := Table[Order[3]], Given := Table[Order[0]], Result => Table[Order[4]]);
D122 := Table[2];
D123 := Table[1];
D124 := WORD_TO_INT(INT_TO_WORD(Table[Order[2]])) + Table[Order[1]] * 2;
CASE Table[Order[2]] OF
    77: D125 := 1;
ELSE
    D125 := 2;
END_CASE;`,
  },
};
writeProject({ name: 'StNestedIndex', resource: 'ST_NEST', struct, globals, functionBlocks, programs });
