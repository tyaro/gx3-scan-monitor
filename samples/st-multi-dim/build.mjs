// st-multi-dim.gx3 の中身（ラベル・FB・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-multi-dim/build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['ID', 'WORD'], ['COUNT', 'INT']] };
const globals = [{ name: 'G_WORK', vars: [
  ['Grid', 'ARRAY[0..2,0..3] OF INT', '', 'D600'], ['Shifted', 'ARRAY[1..2,5..7] OF INT', '', 'D620'], ['Cube', 'ARRAY[0..1,0..2,0..3] OF INT', '', 'D640'],
  ['Marks', 'ARRAY[0..1,0..3] OF BOOL', '', 'M600'], ['LongGrid', 'ARRAY[0..1,0..2] OF DINT', '', 'D670'], ['Row', 'INT'], ['Col', 'INT'], ['LongCol', 'DINT'],
] }];
const functionBlocks = [{
  name: 'FB_NEXT', inouts: [['Kept', 'INT']], inputs: [['Given', 'INT']], outputs: [['Result', 'INT']],
  text: 'Result := Given + 1;\nKept := Kept + 100;',
}];
const programs = {
  DIM_INDEX: {
    locals: [['Work', 'ARRAY[0..1,0..1] OF INT']],
    text: `FOR Row := 0 TO 2 BY 1 DO
    FOR Col := 0 TO 3 BY 1 DO
        Grid[Row, Col] := Row * 10 + Col;
    END_FOR;
END_FOR;
Row := 1;
Col := 2;
D120 := Grid[2, 3];
D121 := Grid[Row, Col];
D122 := Grid[Row + 1, Col - 1];
Grid[1, 1] := 99;
D123 := Grid[Row, 1];
Shifted[1, 5] := 1;
Shifted[1, 7] := 3;
Shifted[2, 5] := 4;
Shifted[Row + 1, Col + 5] := 6;
D124 := Shifted[2, 7];
Cube[1, 2, 3] := 123;
Cube[Row, Col, 0] := 120;
D125 := Cube[Row, Col, Col + 1];
Marks[1, 2] := TRUE;
Marks[Row, 3] := Marks[Row, Col];
Work[0, 1] := 5;
Work[Row, 0] := Work[0, 1] + 1;
D126 := Work[1, 0];
LongCol := 2;
LongGrid[1, LongCol] := 100000;
D128:D := LongGrid[Row, 2] + 1;
Grid[0, 0].4 := TRUE;
IF Marks[1, 3] AND Grid[2, Col] = 22 THEN
    D127 := 1;
ELSE
    D127 := 2;
END_IF;`,
  },
  DIM_CALL: {
    locals: [['NextOne', 'FB_NEXT']],
    text: `BMOV(TRUE, Grid[1, 3], 2, D130);
FMOV(TRUE, 7, 2, Grid[2, 2]);
NextOne(Kept := Grid[0, 2], Given := Grid[Row, Col], Result => Grid[0, 3]);`,
  },
};
writeProject({ name: 'StMultiDim', resource: 'ST_DIM', struct, globals, functionBlocks, programs });
