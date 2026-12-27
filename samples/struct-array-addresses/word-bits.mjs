// ビット指定（BOOL をワードのビットに置く割付）の構造体の配列を、変数の添字で読み書きし、丸ごと写す見本。
// 先にワードへ値を書いておき、BOOL の書込みが同じワードのほかのビットを変えないことを見る。
// 使い方: node samples/struct-array-addresses/word-bits.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';

const at = (wordAddress, wordOffset) => ({ array: { isBitDesignation: true, wordAddress, wordOffset } });
const cells = 'ARRAY[1..3] OF CELL';
writeProject({ name: 'WordBits', resource: 'MAIN',
  struct: [{ name: 'CELL', members: [['PX', 'INT'], ['On1', 'BOOL'], ['On2', 'BOOL'], ['On3', 'BOOL'], ['PY', 'INT']] }],
  globals: [{ name: 'G_BITS', vars: [
    ['Cells', cells, '', at('D1500', 5)], ['Orig', cells, '', at('D1530', 5)], ['Dest', cells, '', at('D1550', 5)],
    ['Whole', cells, '', at('D1570', 5)], ['Back', cells, '', at('D1590', 5)], ['Plain', cells]] }],
  programs: {
    INDEX: { locals: [['No', 'INT'], ['nOn2', 'INT'], ['nOn3', 'INT']], text: `D1501 := -251;
D1506 := -251;
D1511 := -251;
nOn2 := 0;
nOn3 := 0;
FOR No := 1 TO 3 DO
  Cells[No].PX := No * 10;
  Cells[No].On2 := No <> 2;
  Cells[No].On3 := Cells[No].On1 AND NOT Cells[No].On2;
  Cells[No].PY := No * 10 + 1;
END_FOR;
FOR No := 1 TO 3 DO
  nOn2 := nOn2 * 2 + BOOL_TO_INT(Cells[No].On2);
  nOn3 := nOn3 * 2 + BOOL_TO_INT(Cells[No].On3);
END_FOR;
D1520 := nOn2;
D1521 := nOn3;` },
    COPY: { locals: [['No', 'INT']], text: `FOR No := 1 TO 3 DO
  Orig[No].PX := No;
  Orig[No].PY := No + 20;
END_FOR;
D1531 := -251;
D1536 := -250;
D1541 := -249;
D1551 := 4088;
D1553 := 77;
D1556 := 4095;
D1561 := 4088;
D1571 := 4088;
D1573 := 77;
D1576 := 4088;
D1581 := 4088;
D1591 := 4088;
D1593 := 77;
D1596 := 4088;
D1601 := 4088;
No := 2;
Dest[1] := Orig[No];
Dest[No] := Orig[1];
Dest[3] := Orig[3];
Whole := Orig;
Plain := Orig;
Back := Plain;` },
  } });
