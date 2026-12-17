// st-operation-order.gx3 の中身（ラベル・構造体・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-operation-order/build.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['ID', 'WORD'], ['COUNT', 'INT']] };
const globals = [
  { name: 'G_WORK', vars: [['STORE', 'ARRAY[0..3] OF StoreData'], ['ListA', 'ARRAY[0..3] OF WORD'], ['ListB', 'ARRAY[0..3] OF WORD'],
    ['IntA', 'INT'], ['IntB', 'INT'], ['IntC', 'INT'], ['WordA', 'WORD'], ['WordB', 'WORD'], ['WordC', 'WORD'], ['WordD', 'WORD'],
    ['FlagA', 'BOOL'], ['FlagB', 'BOOL'], ['FlagC', 'BOOL']] },
];
const programs = {
  ST_NOT: `ListA[0] := 0;
ListA[1] := 7;
ListA[2] := 8;
ListB[1] := 7;
ListB[2] := 9;
IntA := 1;
IntB := 2;
FlagA := FALSE;
FlagB := NOT FlagA AND ListA[IntA] <> 0 AND ListA[IntA] <> ListB[IntB];
M0 := FlagB;
IntB := 1;
FlagB := NOT FlagA AND ListA[IntA] <> 0 AND ListA[IntA] <> ListB[IntB];
M1 := FlagB;
IntA := 0;
FlagB := NOT FlagA AND ListA[IntA] <> 0 AND ListA[IntA] <> ListB[IntB];
M2 := FlagB;
IntA := 2;
FlagA := TRUE;
FlagB := NOT FlagA AND ListA[IntA] <> 0 AND ListA[IntA] <> ListB[IntB];
M3 := FlagB;
FlagB := ListA[IntA] <> 0 AND NOT FlagA;
M4 := FlagB;
FlagB := NOT FlagA OR ListA[IntA] = 8;
M5 := FlagB;
FlagB := FlagA AND ListA[IntA] <> 0 AND ListA[IntA] <> ListB[IntB];
M6 := FlagB;
FlagA := FALSE;
IF NOT FlagA AND ListA[IntA] <> 0 AND ListA[IntA] <> ListB[IntB] THEN
    D0 := 1;
END_IF;
IF NOT FlagA AND WordA <> 9 THEN
    D1 := 1;
END_IF;`,
  ST_GROUP: `WordA := 4;
WordB := 5;
WordC := 4;
WordD := 5;
IF WordA < WordB OR (WordA = WordB AND WordC < WordD) THEN
    D10 := 1;
END_IF;
WordA := 5;
IF WordA < WordB OR (WordA = WordB AND WordC < WordD) THEN
    D11 := 1;
END_IF;
WordC := 5;
IF WordA < WordB OR (WordA = WordB AND WordC < WordD) THEN
    D12 := 1;
END_IF;
WordA := 6;
WordC := 4;
IF WordA < WordB OR (WordA = WordB AND WordC < WordD) THEN
    D13 := 1;
END_IF;
IntA := 1;
IntB := 2;
ListA[1] := 5;
ListA[2] := 5;
IF ListA[IntA] < ListA[IntB] OR (ListA[IntA] = ListA[IntB] AND WordC < WordD) THEN
    D14 := 1;
END_IF;
IF (ListA[IntA] = ListA[IntB] AND WordC < WordD) OR ListA[IntA] < ListA[IntB] THEN
    D15 := 1;
END_IF;
IF WordC < WordD AND (WordA < WordB OR ListA[IntA] = ListA[IntB]) THEN
    D16 := 1;
END_IF;
FlagC := WordA < WordB OR (ListA[IntA] = ListA[IntB] AND WordC < WordD);
M10 := FlagC;
FlagC := WordA < WordB OR (WordA = WordB AND WordC < WordD);
M11 := FlagC;
FlagC := WordC < WordD AND (WordA < WordB OR WordA = 6);
M12 := FlagC;
D17 := WordA + ListA[IntA] * ListA[IntB];
D18 := (WordA - WordC) + (ListA[IntA] * ListA[IntB]);
D19 := (WordA + 1) - (ListA[IntA] - ListA[IntB]);`,
  ST_CONVERT: `IntA := 2;
IntC := -3;
WordC := 16#FFFD;
STORE[2].ID := 16#FFFD;
STORE[2].COUNT := -3;
IF WORD_TO_INT(STORE[IntA].ID) = IntC THEN
    D20 := 1;
END_IF;
IF WORD_TO_INT(STORE[IntA].ID) < 0 THEN
    D21 := 1;
END_IF;
IF INT_TO_WORD(STORE[IntA].COUNT) = WordC THEN
    D22 := 1;
END_IF;
IF INT_TO_WORD(STORE[IntA].COUNT) > 5 THEN
    D23 := 1;
END_IF;
IF WORD_TO_INT(WordC) = IntC THEN
    D24 := 1;
END_IF;
IF INT_TO_WORD(IntC) = WordC THEN
    D25 := 1;
END_IF;
FlagC := WORD_TO_INT(STORE[IntA].ID) = IntC;
M20 := FlagC;
FlagC := INT_TO_WORD(IntC) > WordC;
M21 := FlagC;
IntB := WORD_TO_INT(STORE[IntA].ID) + 1;
D26 := INT_TO_WORD(IntB);
WordD := INT_TO_WORD(IntC) / 2;
D27 := WordD;`,
};
writeProject({ name: 'StOperationOrder', resource: 'ST_ORDER', struct, globals, programs });
