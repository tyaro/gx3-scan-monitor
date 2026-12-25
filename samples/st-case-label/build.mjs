// st-case-label.gx3 の中身（ラベル・構造体・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-case-label/build.mjs 出力.xml [プログラム名...]
// CASE_LABEL が CASE の見本。FOR_START と FOR_STEP は st-for-range.gx3 と同じ。
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['ID', 'WORD'], ['COUNT', 'INT']] };
const globals = [
  { name: 'G_CONST', constant: true, vars: [['FIRST_POS', 'INT', '3'], ['LAST_POS', 'INT', '6'], ['MINUS_ONE', 'INT', '-1'], ['STEP_UP', 'INT', '2'], ['STEP_DOWN', 'INT', '-2']] },
  { name: 'G_WORK', vars: [['Idx', 'INT'], ['Seen', 'INT'], ['StartNo', 'INT'], ['Pos', 'INT'], ['List', 'ARRAY[0..3] OF INT'], ['STORE', 'ARRAY[0..3] OF StoreData'], ['Hit', 'ARRAY[0..8] OF INT', '', 'D170'], ['Span', 'ARRAY[0..8] OF INT', '', 'D180']] },
];
// まわった番号を 1 桁ずつ並べた値と、終わった後の制御変数を、D(no)・D(no + 1) に残す
const loop = (no, range, more = '') => `Seen := 0;
FOR Idx := ${range} DO
    Seen := Seen * 10 + Idx;${more}
END_FOR;
D${no} := Seen;
D${no + 1} := Idx;`;
const programs = {
  FOR_START: [
    'StartNo := 2;\nPos := 1;\nList[0] := 5;\nList[1] := 1;\nList[2] := 3;\nSTORE[1].COUNT := 4;\nSTORE[2].COUNT := 2;\nD190 := 3;',
    loop(100, 'FIRST_POS TO 5'),
    loop(102, 'FIRST_POS TO LAST_POS'),
    loop(104, 'FIRST_POS TO 1'),
    loop(106, 'MINUS_ONE TO 2'),
    loop(108, 'StartNo TO 4'),
    loop(110, 'List[1] TO 4'),
    loop(112, 'List[Pos] TO 3'),
    loop(114, 'List[Pos + 1] TO 6'),
    loop(116, 'STORE[1].COUNT TO 6'),
    loop(118, 'STORE[Pos + 1].COUNT TO 5'),
    loop(120, 'D190 TO 5'),
    loop(122, 'List[0] TO StartNo BY -1'),
    // 始まりの値は 1 回だけ読む
    loop(124, 'StartNo TO 4', '\n    StartNo := 9;'),
    // 始まりの値と制御変数が同じ。前の FOR の続きから回る
    `Idx := 2;\n${loop(126, 'Idx TO 5')}`,
  ].join('\n'),
  // 前の FOR_START が置いた値も使う（StartNo は 9、Pos は 1、List は 5・1・3）
  FOR_STEP: [
    loop(140, '1 TO 7 BY STEP_UP'),
    loop(142, 'FIRST_POS TO 8 BY STEP_UP'),
    loop(144, '7 TO 1 BY STEP_DOWN'),
    loop(146, 'LAST_POS TO FIRST_POS BY STEP_DOWN'),
    // 向きと合わないので 1 回も回らない
    loop(148, '1 TO 7 BY STEP_DOWN'),
    'Pos := 3;',
    loop(150, '1 TO 9 BY Pos'),
    loop(152, 'List[1] TO List[0] BY List[1]'),
    loop(154, 'FIRST_POS TO Pos + 5 BY STEP_UP'),
    // 刻みは回るたびに読む
    loop(156, '1 TO 9 BY Pos', '\n    Pos := Pos + 1;'),
    'Pos := -3;',
    loop(158, '9 TO 1 BY Pos'),
  ].join('\n'),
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
};
writeProject({ name: 'StForRange', resource: 'ST_FOR', struct, globals, programs });
