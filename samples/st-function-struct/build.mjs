// st-function-struct.gx3 の中身（ファンクションの中の構造体配列・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-function-struct/build.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['ID', 'INT'], ['FLAGS', 'WORD'], ['TOTAL', 'DINT'], ['RATE', 'REAL'], ['READY', 'BOOL'],
  ['SLOT', 'ARRAY[0..3] OF INT']] };
const globals = [
  { name: 'G_WORK', vars: [['STORE', 'ARRAY[0..2] OF StoreData'], ['Whole', 'StoreData'], ['Plain', 'ARRAY[0..2] OF INT'], ['Pos', 'INT'], ['Got', 'INT'], ['LongGot', 'DINT']] },
];
const functions = [
  // 自分の中だけで使う構造体配列
  { name: 'FN_OWN', result: 'INT', inputs: [['No', 'INT']], locals: [['Items', 'ARRAY[0..2] OF StoreData'], ['Loop', 'INT']],
    text: `FOR Loop := 0 TO 2 DO
    Items[Loop].ID := Loop * 10 + No;
    Items[Loop].SLOT[Loop + 1] := Loop + 100;
END_FOR;
FN_OWN := Items[No].ID + Items[No].SLOT[No + 1] + Items[2].SLOT[3];` },
  { name: 'FN_OWN_TYPES', result: 'DINT', inputs: [['No', 'INT']], locals: [['Items', 'ARRAY[0..2] OF StoreData']],
    text: `Items[No].TOTAL := 70000;
Items[No].FLAGS := 16#8001;
Items[No].READY := Items[No].FLAGS.F;
Items[No].RATE := 1.5;
FN_OWN_TYPES := Items[No].TOTAL;
IF Items[No].READY AND Items[No].RATE > 1.0 THEN
    FN_OWN_TYPES := Items[No].TOTAL + 5;
END_IF;` },
  // 配列でない構造体
  { name: 'FN_SINGLE', result: 'INT', inputs: [['No', 'INT']], locals: [['Item', 'StoreData']],
    text: `Item.ID := No;
Item.SLOT[No] := 7;
FN_SINGLE := Item.ID * 100 + Item.SLOT[No];` },
  // 入力で受ける構造体配列と構造体
  { name: 'FN_GIVEN', result: 'INT', inputs: [['Given', 'ARRAY[0..2] OF StoreData'], ['No', 'INT']],
    text: 'FN_GIVEN := Given[No].ID + Given[No + 1].SLOT[No];' },
  { name: 'FN_GIVEN_ONE', result: 'INT', inputs: [['Given', 'StoreData'], ['No', 'INT']],
    text: 'FN_GIVEN_ONE := Given.ID + Given.SLOT[No];' },
  // 受けた構造体配列を自分の配列へ写して書き換える
  { name: 'FN_CHANGED', result: 'INT', inputs: [['Given', 'ARRAY[0..2] OF StoreData'], ['No', 'INT']], locals: [['Items', 'ARRAY[0..2] OF StoreData']],
    text: 'Items := Given;\nItems[No].ID := Items[No].ID + 500;\nFN_CHANGED := Items[No].ID + Items[No + 1].SLOT[1];' },
  // 受けた構造体配列を、別のファンクションへ渡す
  { name: 'FN_PASSED', result: 'INT', inputs: [['Given', 'ARRAY[0..2] OF StoreData'], ['No', 'INT']], locals: [['Copy', 'StoreData']],
    text: 'Copy := Given[No];\nFN_PASSED := FN_GIVEN(Given, No) + FN_GIVEN_ONE(Copy, No) * 100;' },
  // 計算した添字と、配列の要素を添字にした書き方
  { name: 'FN_ORDER', result: 'INT', inputs: [['No', 'INT']], locals: [['Items', 'ARRAY[0..2] OF StoreData'], ['Order', 'ARRAY[0..2] OF INT']],
    text: `Order[0] := 2;
Order[1] := 0;
Items[Order[No]].ID := 31;
Items[Order[No + 1]].SLOT[Order[0]] := 5;
FN_ORDER := Items[2].ID * 10 + Items[0].SLOT[2];` },
  // 構造体でない配列
  { name: 'FN_PLAIN', result: 'DINT', inputs: [['Given', 'ARRAY[0..2] OF INT'], ['No', 'INT']], locals: [['Long', 'ARRAY[1..2] OF DINT'], ['Marks', 'ARRAY[0..1] OF BOOL']],
    text: `Long[No] := 100000;
Marks[0] := Given[No] > 10;
FN_PLAIN := Long[1];
IF Marks[0] THEN
    FN_PLAIN := Long[No] + INT_TO_DINT(Given[2]);
END_IF;` },
];
const fill = `FOR Pos := 0 TO 2 DO
    STORE[Pos].ID := Pos + 1;
    STORE[Pos].SLOT[1] := Pos * 10;
END_FOR;
`;
const programs = {
  P_OWN: `Got := FN_OWN(1);
D0 := INT_TO_WORD(Got);
Pos := 2;
Got := FN_OWN(Pos);
D1 := INT_TO_WORD(Got);`,
  P_TYPES: `LongGot := FN_OWN_TYPES(1);
D2:D := LongGot;`,
  P_SINGLE: `Got := FN_SINGLE(3);
D4 := INT_TO_WORD(Got);`,
  P_GIVEN: `${fill}Got := FN_GIVEN(STORE, 1);
D5 := INT_TO_WORD(Got);`,
  P_GIVEN_ONE: `${fill}Whole := STORE[2];
Got := FN_GIVEN_ONE(Whole, 1);
D6 := INT_TO_WORD(Got);`,
  P_CHANGED: `${fill}Got := FN_CHANGED(STORE, 1);
D7 := INT_TO_WORD(Got);
D8 := INT_TO_WORD(STORE[1].ID);`,
  P_PASSED: `${fill}Got := FN_PASSED(STORE, 1);
D9 := INT_TO_WORD(Got);`,
  P_ORDER: `Got := FN_ORDER(0);
D10 := INT_TO_WORD(Got);`,
  P_PLAIN: `Plain[0] := 1;
Plain[1] := 20;
Plain[2] := 300;
LongGot := FN_PLAIN(Plain, 1);
D12:D := LongGot;`,
};
writeProject({ name: 'ST_FUNCTION_STRUCT', resource: 'ST_FUNC', struct, globals, functions, programs });
