// ビット指定の構造体の中の BOOL の配列を、変数の添字で読み書きし、配列だけを写す見本。
// 使い方: node samples/struct-array-addresses/word-marks.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';
const at = (wordAddress, wordOffset) => ({ array: { isBitDesignation: true, wordAddress, wordOffset } });
writeProject({ name: 'BitMarks', resource: 'MAIN',
  struct: [{ name: 'LINE_T', members: [['PX', 'INT'], ['Go', 'BOOL'], ['Marks', 'ARRAY[0..2] OF BOOL'], ['PY', 'INT']] }],
  globals: [{ name: 'G_MARK', vars: [['Rows', 'ARRAY[0..2] OF LINE_T', '', at('D1620', 4)], ['Flat', 'ARRAY[0..2] OF BOOL', '', 'M1620']] }],
  programs: { MARK: { locals: [['nRow', 'INT'], ['nCol', 'INT'], ['nSum', 'INT']], text: `D1621 := 4080;
D1625 := 4080;
D1629 := 4080;
FOR nCol := 0 TO 2 DO
  Rows[1].Marks[nCol] := nCol <> 1;
END_FOR;
nRow := 0;
Rows[nRow].Marks[1] := TRUE;
nSum := 0;
FOR nCol := 0 TO 2 DO
  nSum := nSum * 2 + BOOL_TO_INT(Rows[1].Marks[nCol]);
END_FOR;
D1640 := nSum;
nCol := 1;
D1641 := BOOL_TO_INT(Rows[nRow].Marks[nCol]);
Flat := Rows[1].Marks;
Rows[2].Marks := Flat;` } } });
