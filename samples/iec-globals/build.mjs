// グローバルラベルと定数を使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-globals/build.mjs 出力.xml [プログラム名...]
// FOR_START・FOR_STEP・CASE_LABEL は、GX Works3 の CPU シミュレータで値を確かめた見本（st-case-label）の
// 本文のまま。替えたのは、構造体の WORD を INT に、番地を割り付けた Hit・Span を本文で D へ写す所だけ。
// BASE_INDEX は st-fb-index の本文を、2 つの VAR_IN_OUT に別の配列を渡す形にしたもの。
import { writeProject } from '../st-import-xml.mjs';

const struct = [{ name: 'StoreData', members: [['ID', 'INT'], ['COUNT', 'INT'], ['SLOT', 'ARRAY[0..2] OF INT']] }];
const globals = [
  { name: 'G_CONST', constant: true, vars: [['FIRST_POS', 'INT', '3'], ['LAST_POS', 'INT', '6'], ['MINUS_ONE', 'INT', '-1'], ['STEP_UP', 'INT', '2'], ['STEP_DOWN', 'INT', '-2'],
    ['BIG_STEP', 'DINT', '70000'], ['RATE', 'REAL', '1.5'], ['RATE_TWICE', 'REAL', '3.0'], ['ENABLED', 'BOOL', 'TRUE']] },
  { name: 'G_WORK', vars: [['Idx', 'INT'], ['Seen', 'INT'], ['StartNo', 'INT'], ['Pos', 'INT'], ['List', 'ARRAY[0..3] OF INT'], ['STORE', 'ARRAY[0..3] OF StoreData'], ['Hit', 'ARRAY[0..8] OF INT'], ['Span', 'ARRAY[0..8] OF INT']] },
  { name: 'G_INDEX', vars: [['Base', 'INT'], ['SourceList', 'ARRAY[0..19] OF INT'], ['IoList', 'ARRAY[0..19] OF INT'], ['MoreList', 'ARRAY[0..19] OF INT'], ['EarlyList', 'ARRAY[0..9] OF INT'], ['LateList', 'ARRAY[0..9] OF INT'], ['Depot', 'ARRAY[0..5] OF StoreData']] },
  { name: 'G_SHARE', vars: [['Total', 'INT'], ['Offset', 'INT'], ['Wide', 'DINT'], ['Ratio', 'REAL'], ['Whole', 'StoreData'], ['Shared', 'StoreData'], ['Board', 'ARRAY[0..6] OF StoreData']] },
];
// まわった番号を 1 桁ずつ並べた値と、終わった後の制御変数を、D(no)・D(no + 1) に残す
const loop = (no, range, more = '') => `Seen := 0;
FOR Idx := ${range} DO
    Seen := Seen * 10 + Idx;${more}
END_FOR;
D${no} := Seen;
D${no + 1} := Idx;`;
const show = (first, name, count) => Array.from({ length: count }, (_, i) => `D${first + i} := ${name}[${i}];`).join('\n');

const functions = [
  { name: 'FN_SCALE', result: 'INT', inputs: [['No', 'INT']], text: 'FN_SCALE := No * STEP_UP + Offset;' },
];
const functionBlocks = [
  { name: 'FB_IO', inouts: [['IO', 'INT']], inputs: [['Gain', 'INT']], text: 'IO := IO + Gain;\nBase := Base + 1;' },
  { name: 'FB_PAIR', inouts: [['IoA', 'INT'], ['IoB', 'INT']], text: 'IoA := IoA + 1000;\nIoB := IoB + 2000;\nBase := Base + 1;' },
  { name: 'FB_ORDER', inputs: [['InA', 'INT'], ['InB', 'INT']], outputs: [['OutA', 'INT'], ['OutB', 'INT'], ['OutC', 'INT']],
    text: 'Base := 7;\nOutA := InA;\nOutB := InA + 1;\nOutC := InB;' },
  // 自分の定数まで数える。グローバルラベルは、どのインスタンスからも同じ 1 つ
  { name: 'FB_COUNT', outputs: [['Reached', 'INT']], locals: [['Own', 'INT']], constants: [['OWN_LIMIT', 'INT', '3']],
    text: 'IF Own < OWN_LIMIT THEN\n    Own := Own + 1;\nEND_IF;\nTotal := Total + 1;\nReached := Own;' },
  // 渡されたグローバルラベルを、本文からも直に書く
  { name: 'FB_ALIAS', inouts: [['Rec', 'StoreData'], ['Num', 'INT']],
    text: 'Rec.COUNT := Rec.COUNT + 1;\nShared.COUNT := Shared.COUNT + 100;\nShared.ID := Shared.ID + 5;\nNum := Num + 1;\nOffset := Offset + 100;' },
];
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
    loop(124, 'StartNo TO 4', '\n    StartNo := 9;'),
    `Idx := 2;\n${loop(126, 'Idx TO 5')}`,
  ].join('\n'),
  // 前の FOR_START が置いた値も使う（StartNo は 9、Pos は 1、List は 5・1・3）
  FOR_STEP: [
    loop(140, '1 TO 7 BY STEP_UP'),
    loop(142, 'FIRST_POS TO 8 BY STEP_UP'),
    loop(144, '7 TO 1 BY STEP_DOWN'),
    loop(146, 'LAST_POS TO FIRST_POS BY STEP_DOWN'),
    loop(148, '1 TO 7 BY STEP_DOWN'),
    'Pos := 3;',
    loop(150, '1 TO 9 BY Pos'),
    loop(152, 'List[1] TO List[0] BY List[1]'),
    loop(154, 'FIRST_POS TO Pos + 5 BY STEP_UP'),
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
END_FOR;
${show(170, 'Hit', 9)}
${show(180, 'Span', 9)}`,
  BASE_INDEX: {
    locals: [['Num', 'INT'], ['Got', 'INT'], ['Io1', 'FB_IO'], ['Pair1', 'FB_PAIR'], ['Order1', 'FB_ORDER']],
    text: `FOR Num := 0 TO 19 BY 1 DO
    SourceList[Num] := 100 + Num;
    IoList[Num] := 200 + Num;
    MoreList[Num] := 200 + Num;
END_FOR;
FOR Num := 0 TO 5 BY 1 DO
    Depot[Num].COUNT := Num + 60;
END_FOR;
Base := 1;
Io1(IO := IoList[Base + 1], Gain := 1000);
Base := 5;
Io1(IO := IoList[Base], Gain := 2000);
Base := 1;
Pair1(IoA := IoList[Base + 7], IoB := MoreList[Base + 8]);
Pair1(IoB := MoreList[Base * 2 + 10], IoA := IoList[Base + 14]);
Base := 1;
Io1(IO := Depot[Base + 1].COUNT, Gain := 3000);
Base := 4;
Order1(InA := SourceList[Base + 5], InB := 80, OutA => EarlyList[Base + 1], OutB => LateList[Base], OutC => Got);
${show(500, 'IoList', 20)}
${show(520, 'MoreList', 20)}
D580 := Depot[2].COUNT;
D581 := Depot[3].COUNT;
${show(400, 'EarlyList', 10)}
${show(410, 'LateList', 10)}
D420 := Got;
D421 := Base;`,
  },
  // 2 つのプログラムと FB・FUN が、同じグローバルラベルを使う
  SHARE_A: {
    locals: [['Count1', 'FB_COUNT']],
    text: `Offset := 4;
Count1(Reached => D600);
Wide := Wide + BIG_STEP;
Ratio := Ratio + RATE;
IF ENABLED AND Wide = BIG_STEP THEN
    D601 := 1;
ELSE
    D601 := 2;
END_IF;
IF Ratio = RATE_TWICE THEN
    D602 := 1;
ELSE
    D602 := 2;
END_IF;
D603 := FN_SCALE(10);
Whole.ID := Offset;
Whole.SLOT[STEP_UP] := 9;
Board[LAST_POS] := Whole;
Whole.ID := 0;`,
  },
  SHARE_B: {
    locals: [['Count2', 'FB_COUNT']],
    constants: [['LOCAL_ADD', 'INT', '30']],
    text: `Count2(Reached => D610);
D611 := Total;
D612 := Board[LAST_POS].SLOT[STEP_UP];
D613 := Board[Offset + STEP_UP].ID;
D614 := LOCAL_ADD + Offset;
D615 := Whole.ID;`,
  },
  ALIAS: {
    locals: [['Alias1', 'FB_ALIAS']],
    text: `Offset := 10;
Alias1(Rec := Shared, Num := Offset);
D620 := Shared.COUNT;
D621 := Shared.ID;
D622 := Offset;`,
  },
};

writeProject({ name: 'IecGlobals', resource: 'MAIN', struct, globals, functions, functionBlocks, programs });
