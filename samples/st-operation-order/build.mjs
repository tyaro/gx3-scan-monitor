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
  ST_CALLS: `IntA := 4;
IntB := 5;
IntC := 6;
WordA := 4;
WordB := 5;
WordC := 6;
IF WORD_TO_INT(WordA) = IntB OR (WORD_TO_INT(WordB) = IntB AND WORD_TO_INT(WordC) = IntC) THEN
    D30 := 1;
END_IF;
IF WORD_TO_INT(WordA) = IntA AND (WORD_TO_INT(WordB) = IntA OR WORD_TO_INT(WordC) = IntC) THEN
    D31 := 1;
END_IF;
IF INT_TO_WORD(IntA) = WordB OR (WORD_TO_INT(WordB) = IntB AND INT_TO_WORD(IntC) = WordC) THEN
    D32 := 1;
END_IF;
IF (WORD_TO_INT(WordB) = IntB AND WORD_TO_INT(WordC) = IntC) OR WORD_TO_INT(WordA) = IntB THEN
    D33 := 1;
END_IF;
IF WordA = WordB OR (WORD_TO_INT(WordB) = IntB AND WORD_TO_INT(WordC) = IntC) THEN
    D34 := 1;
END_IF;
IF WORD_TO_INT(WordA) = IntA AND WORD_TO_INT(WordB) = IntB THEN
    D35 := 1;
END_IF;
IF WORD_TO_INT(WordA) = IntB OR (WORD_TO_INT(WordB) = IntA AND WORD_TO_INT(WordC) = IntC) THEN
    D36 := 1;
END_IF;
IF WORD_TO_INT(WordA) = IntA AND WORD_TO_INT(WordB) = IntB AND WORD_TO_INT(WordC) = IntA THEN
    D37 := 1;
END_IF;
IF WORD_TO_INT(WordA) = IntB OR (WordB = 5 AND WordC = 6) THEN
    D38 := 1;
END_IF;
IF WORD_TO_INT(WordA) = IntB OR (WORD_TO_INT(WordA) = IntA AND WORD_TO_INT(WordA) <> IntC) THEN
    D39 := 1;
END_IF;
IntA := 1;
ListA[1] := 4;
ListB[1] := 5;
IF WORD_TO_INT(ListA[IntA]) = IntB OR (WORD_TO_INT(ListB[IntA]) = IntB AND WORD_TO_INT(ListB[IntA]) < IntC) THEN
    D40 := 1;
END_IF;
FlagC := WordA < WordB XOR (WordA = WordB OR WordB = WordC);
M30 := FlagC;
FlagC := WORD_TO_INT(WordA) = IntB XOR (WORD_TO_INT(WordB) = IntB AND WORD_TO_INT(WordC) = IntC);
M31 := FlagC;`,
  ST_CHAIN: `ListA[0] := 0;
ListA[1] := 7;
ListA[2] := 5;
ListA[3] := 9;
ListB[0] := 5;
ListB[1] := 0;
ListB[2] := 5;
ListB[3] := 5;
D50 := 0;
D51 := 0;
D52 := 0;
D53 := 0;
D54 := 0;
D55 := 0;
D56 := 0;
D57 := 0;
D58 := 0;
D59 := 0;
D60 := 0;
D61 := 0;
D62 := 0;
D63 := 0;
D64 := 0;
D65 := 0;
D66 := 0;
D67 := 0;
D68 := 0;
D69 := 0;
WordA := 1;
FOR IntC := 0 TO 3 BY 1 DO
    IntA := IntC;
    IntB := IntC;
    FlagA := IntC = 3;
    WordB := ListB[IntC];
    IF NOT FlagA AND WordB <> 0 AND ListA[IntA] <> WordB THEN
        D50 := D50 + WordA;
    END_IF;
    IF NOT FlagA AND WordB <> 0 AND ListA[IntA] <> WordB AND IntB < 2 THEN
        D51 := D51 + WordA;
    END_IF;
    IF NOT FlagA AND IntB < 2 AND WordB <> 0 AND ListA[IntA] <> WordB THEN
        D52 := D52 + WordA;
    END_IF;
    IF FlagA OR WordB = 0 OR ListA[IntA] = WordB THEN
        D53 := D53 + WordA;
    END_IF;
    IF NOT FlagA AND (WordB <> 0 AND ListA[IntA] <> WordB) THEN
        D54 := D54 + WordA;
    END_IF;
    IF (NOT FlagA AND WordB <> 0) AND ListA[IntA] <> WordB THEN
        D55 := D55 + WordA;
    END_IF;
    IF NOT FlagA AND WordB <> 0 AND (ListA[IntA] = WordB OR IntB = 0) THEN
        D56 := D56 + WordA;
    END_IF;
    IF NOT FlagA AND IntB = 1 OR WordB <> 0 AND ListA[IntA] <> WordB THEN
        D57 := D57 + WordA;
    END_IF;
    IF NOT FlagA AND WordB <> 0 AND WORD_TO_INT(ListA[IntA]) <> IntB THEN
        D58 := D58 + WordA;
    END_IF;
    IF NOT FlagA AND ListA[IntA] <> WordB AND WordB <> 0 THEN
        D59 := D59 + WordA;
    END_IF;
    IF WordB <> 0 AND ListA[IntA] <> WordB AND ListA[IntB] < ListB[IntA] THEN
        D60 := D60 + WordA;
    END_IF;
    IF NOT FlagA AND WordB <> 0 AND ListA[IntA] <> WordB AND IntB < 2 AND ListB[IntB] = WordB THEN
        D61 := D61 + WordA;
    END_IF;
    IF WordB <> 0 AND IntB < 3 AND WordB = 5 THEN
        D62 := D62 + WordA;
    END_IF;
    IF NOT FlagA AND WordB <> 0 AND IntB < 2 THEN
        D63 := D63 + WordA;
    END_IF;
    FlagC := NOT FlagA AND WordB <> 0 AND ListA[IntA] <> WordB;
    IF FlagC THEN
        D64 := D64 + WordA;
    END_IF;
    FlagC := FlagA XOR WordB <> 0 XOR ListA[IntA] <> WordB;
    IF FlagC THEN
        D65 := D65 + WordA;
    END_IF;
    WordC := 13;
    WordD := WordC AND 7 AND ListA[IntA];
    D66 := D66 + WordD;
    WordD := WordA + WordC + ListA[IntA] * ListB[IntA];
    D67 := D67 + WordD;
    WordD := WordC - WordA - ListA[IntA];
    D68 := D68 + WordD;
    WordA := WordA * 2;
END_FOR;`,
};
writeProject({ name: 'StOperationOrder', resource: 'ST_ORDER', struct, globals, programs });
