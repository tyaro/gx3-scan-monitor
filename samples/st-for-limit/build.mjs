// st-for-limit.gx3 の中身（ラベル・構造体・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-for-limit/build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['ID', 'WORD'], ['COUNT', 'INT']] };
const globals = [
  { name: 'G_CONST', constant: true, vars: [['SET_COUNT', 'INT', '2']] },
  { name: 'G_WORK', vars: [
    ['Idx', 'INT'], ['Seen', 'INT'], ['Pos', 'INT'], ['List', 'ARRAY[0..3] OF INT'], ['STORE', 'ARRAY[0..3] OF StoreData'],
    ['Bits', 'INT'], ['Lowest', 'INT'], ['Flag', 'BOOL'], ['Total', 'DINT'], ['Mask', 'WORD'],
  ] },
  { name: 'G_DEVICE', vars: [['SetVal', 'ARRAY[0..3] OF INT', '', 'D200']] },
];
// まわった番号を 1 桁ずつ並べた値と、終わった後の制御変数を、D(no)・D(no + 1) に残す
const loop = (no, range, more = '') => `Seen := 0;
FOR Idx := ${range} DO
    Seen := Seen * 10 + Idx;${more}
END_FOR;
D${no} := Seen;
D${no + 1} := Idx;`;
const programs = {
  // 終わりの値に、配列の要素・構造体のメンバー・それを含む計算を書く
  FOR_LIMIT: [
    'Pos := 1;\nList[0] := 5;\nList[1] := 1;\nList[2] := 3;\nList[3] := 4;\nSTORE[1].COUNT := 4;\nSTORE[2].COUNT := 2;\nSetVal[2] := 4;\nD190 := 3;',
    loop(100, '1 TO SetVal[SET_COUNT]'),
    loop(102, '1 TO List[2]'),
    loop(104, '1 TO List[Pos]'),
    loop(106, '2 TO List[Pos + 1]'),
    loop(108, '1 TO List[Pos + 1] - 1'),
    loop(110, '1 TO STORE[1].COUNT'),
    loop(112, 'List[1] TO List[3]'),
    loop(114, '5 TO List[2] BY -1'),
    loop(116, '1 TO List[0] BY 2'),
    loop(118, '4 TO List[2]'),
    // 本文が、終わりの値の要素や、その添字を書き替える
    loop(120, '1 TO List[2]', '\n    IF Idx = 2 THEN\n        List[2] := 5;\n    END_IF;'),
    'List[2] := 3;',
    loop(122, '1 TO List[Pos]', '\n    IF Idx = 1 THEN\n        Pos := 2;\n    END_IF;'),
    'Pos := 1;',
    loop(124, '1 TO D190'),
    loop(126, '1 TO STORE[Pos + 1].COUNT'),
    loop(128, '1 TO List[List[1] + 1]'),
  ].join('\n'),
  // ビットを数に直した値を、そのまま計算に使う
  BIT_NUMBER: `Bits := 5;
Lowest := -1;
Flag := TRUE;
D150 := BOOL_TO_INT(Bits.0) + 2 * BOOL_TO_INT(Bits.1) + 4 * BOOL_TO_INT(Bits.2);
D151 := BOOL_TO_INT(Bits.1);
D152 := 10 - BOOL_TO_INT(Bits.2);
D153 := BOOL_TO_INT(Flag) * 7 + 1;
D154 := BOOL_TO_INT(List[0].2) * 3;
IF BOOL_TO_INT(Bits.0) + BOOL_TO_INT(Bits.1) + BOOL_TO_INT(Bits.2) >= 2 THEN
    D155 := 1;
ELSE
    D155 := 2;
END_IF;
D156 := BOOL_TO_INT(Bits.0 AND Bits.2) + 1;
Mask := BOOL_TO_WORD(Bits.0) OR BOOL_TO_WORD(Bits.1);
D157 := WORD_TO_INT(Mask);
Total := BOOL_TO_DINT(Bits.2) + 5;
D158 := DINT_TO_INT(Total);
D159 := BOOL_TO_INT(Lowest.F) + 1;`,
};
writeProject({ name: 'StForLimit', resource: 'MAIN', struct, globals, programs });
