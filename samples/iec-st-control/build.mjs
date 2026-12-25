// ST の FOR・CASE・変数の添字を使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-st-control/build.mjs 出力.xml [プログラム名...]
// FOR_RANGE・CASE_LABEL・NEST_INDEX・FB_INDEX は、GX Works3 の CPU シミュレータで値を確かめた見本
// （st-for-range・st-case-label・st-nested-index・st-fb-index）の本文を、直接試走で読める形に直したもの。
// グローバルラベルはローカルラベルに、定数ラベルは数字に、WORD は INT に替えた。
// FB_INDEX の Base は FB の本文からも書くので、グローバルラベルの代わりに D50 を使う。
import { writeProject } from '../st-import-xml.mjs';

const struct = [{ name: 'StoreData', members: [['ID', 'INT'], ['COUNT', 'INT'], ['SLOT', 'ARRAY[0..2] OF INT']] }];
// まわった番号を 1 桁ずつ並べた値と、終わった後の制御変数を、D(no)・D(no + 1) に残す
const loop = (no, range, more = '') => `Seen := 0;
FOR Idx := ${range} DO
    Seen := Seen * 10 + Idx;${more}
END_FOR;
D${no} := Seen;
D${no + 1} := Idx;`;
const show = (first, name, count) => Array.from({ length: count }, (_, i) => `D${first + i} := ${name}[${i}];`).join('\n');

const functionBlocks = [
  { name: 'FB_IO', inouts: [['IO', 'INT']], inputs: [['Gain', 'INT']], text: 'IO := IO + Gain;\nD50 := D50 + 1;' },
  { name: 'FB_PAIR', inouts: [['IoA', 'INT'], ['IoB', 'INT']], text: 'IoA := IoA + 1000;\nIoB := IoB + 2000;\nD50 := D50 + 1;' },
  { name: 'FB_ORDER', inputs: [['InA', 'INT'], ['InB', 'INT']], outputs: [['OutA', 'INT'], ['OutB', 'INT'], ['OutC', 'INT']],
    text: 'D50 := 7;\nOutA := InA;\nOutB := InA + 1;\nOutC := InB;' },
];
const programs = {
  FOR_RANGE: {
    locals: [['Idx', 'INT'], ['Seen', 'INT'], ['StartNo', 'INT'], ['Pos', 'INT'], ['List', 'ARRAY[0..3] OF INT'], ['STORE', 'ARRAY[0..3] OF StoreData']],
    text: [
      'StartNo := 2;\nPos := 1;\nList[0] := 5;\nList[1] := 1;\nList[2] := 3;\nSTORE[1].COUNT := 4;\nSTORE[2].COUNT := 2;\nD190 := 3;',
      loop(100, '3 TO 5'),
      loop(102, '3 TO 6'),
      loop(104, '3 TO 1'),
      loop(106, '-1 TO 2'),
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
      // 始まりの値と制御変数が同じ
      `Idx := 2;\n${loop(126, 'Idx TO 5')}`,
      loop(140, '1 TO 7 BY 2'),
      loop(142, '3 TO 8 BY 2'),
      loop(144, '7 TO 1 BY -2'),
      loop(146, '6 TO 3 BY -2'),
      // 向きと合わないので 1 回も回らない
      loop(148, '1 TO 7 BY -2'),
      'Pos := 3;',
      loop(150, '1 TO 9 BY Pos'),
      loop(152, 'List[1] TO List[0] BY List[1]'),
      loop(154, '3 TO Pos + 5 BY 2'),
      // 刻みは回るたびに読む
      loop(156, '1 TO 9 BY Pos', '\n    Pos := Pos + 1;'),
      'Pos := -3;',
      loop(158, '9 TO 1 BY Pos'),
      // 配列の要素の刻みは、本文で変えても、その回は本文の前に読んだ値で進む
      `List[1] := 1;\n${loop(160, '1 TO 9 BY List[1]', '\n    List[1] := List[1] + 1;')}`,
    ].join('\n'),
  },
  CASE_LABEL: {
    locals: [['Pos', 'INT'], ['Hit', 'ARRAY[0..8] OF INT'], ['Span', 'ARRAY[0..8] OF INT']],
    text: `FOR Pos := 0 TO 8 DO
    CASE Pos OF
        3: Hit[Pos] := 1;
        6, 8: Hit[Pos] := 2;
        2: Hit[Pos] := 3;
    ELSE
        Hit[Pos] := 9;
    END_CASE;
    CASE Pos - 1 OF
        -1..0: Span[Pos] := 1;
        2..3: Span[Pos] := 2;
        5, 6..7: Span[Pos] := 3;
    ELSE
        Span[Pos] := 9;
    END_CASE;
END_FOR;
${show(170, 'Hit', 9)}
${show(180, 'Span', 9)}`,
  },
  NEST_INDEX: {
    locals: [['Order', 'ARRAY[0..4] OF INT'], ['Table', 'ARRAY[0..4] OF INT'], ['Marks', 'ARRAY[0..4] OF BOOL'], ['STORE', 'ARRAY[0..4] OF StoreData'], ['Pos', 'INT']],
    text: `Order[0] := 3;
Order[1] := 0;
Order[2] := 4;
Order[3] := 2;
Order[4] := 1;
FOR Pos := 0 TO 4 BY 1 DO
    Table[Pos] := 10 + Pos;
    Marks[Pos] := FALSE;
    STORE[Pos].COUNT := 20 + Pos;
    STORE[Pos].SLOT[0] := 2;
    STORE[Pos].SLOT[1] := 0;
    STORE[Pos].SLOT[2] := 1;
END_FOR;
Pos := 2;
D200 := Table[Order[0]];
D201 := Table[Order[Pos]];
D202 := Table[Order[Pos + 1]];
D203 := Table[Order[Pos] - 1];
Table[Order[Pos]] := 77;
D204 := Table[4];
Table[Order[1]] := Table[Order[4]] + 1;
D205 := Table[0];
D206 := STORE[Order[Pos]].COUNT;
STORE[Order[3]].COUNT := 55;
D207 := STORE[2].COUNT;
D208 := Table[Order[Order[0]]];
Marks[Order[0]] := TRUE;
IF Marks[Order[0]] AND Table[Order[0]] = 13 THEN
    D210 := 1;
ELSE
    D210 := 2;
END_IF;
D211 := Table[STORE[0].COUNT - 19];
D212 := Table[STORE[Pos].SLOT[2]];
D213 := STORE[Order[Pos]].SLOT[Order[4]];`,
  },
  FB_INDEX: {
    locals: [['Num', 'INT'], ['Got', 'INT'], ['SourceList', 'ARRAY[0..19] OF INT'], ['IoList', 'ARRAY[0..19] OF INT'], ['MoreList', 'ARRAY[0..19] OF INT'],
      ['EarlyList', 'ARRAY[0..9] OF INT'], ['LateList', 'ARRAY[0..9] OF INT'], ['STORE', 'ARRAY[0..5] OF StoreData'],
      ['Io1', 'FB_IO'], ['Pair1', 'FB_PAIR'], ['Order1', 'FB_ORDER']],
    text: `FOR Num := 0 TO 19 BY 1 DO
    SourceList[Num] := 100 + Num;
    IoList[Num] := 200 + Num;
    MoreList[Num] := 200 + Num;
END_FOR;
FOR Num := 0 TO 5 BY 1 DO
    STORE[Num].COUNT := Num + 60;
END_FOR;
D50 := 1;
Io1(IO := IoList[D50 + 1], Gain := 1000);
D50 := 5;
Io1(IO := IoList[D50], Gain := 2000);
D50 := 1;
Pair1(IoA := IoList[D50 + 7], IoB := MoreList[D50 + 8]);
Pair1(IoB := MoreList[D50 * 2 + 10], IoA := IoList[D50 + 14]);
D50 := 1;
Io1(IO := STORE[D50 + 1].COUNT, Gain := 3000);
D50 := 4;
Order1(InA := SourceList[D50 + 5], InB := 80, OutA => EarlyList[D50 + 1], OutB => LateList[D50], OutC => Got);
${show(500, 'IoList', 20)}
${show(520, 'MoreList', 20)}
D580 := STORE[2].COUNT;
D581 := STORE[3].COUNT;
${show(400, 'EarlyList', 10)}
${show(410, 'LateList', 10)}
D420 := Got;
D421 := D50;`,
  },
  // 構造体と配列の全体を、変数の添字で写す
  COPY_INDEX: {
    locals: [['No', 'INT'], ['Long', 'DINT'], ['Items', 'ARRAY[0..3] OF StoreData'], ['Spare', 'StoreData']],
    text: `FOR No := 0 TO 3 DO
    Items[No].ID := No * 10;
    Items[No].SLOT[1] := No;
END_FOR;
No := 1;
Spare := Items[No + 1];
Items[No].SLOT := Spare.SLOT;
No := 3;
Items[0] := Items[No];
Items[Items[1].SLOT[1]] := Items[No];
D700 := Spare.ID;
D701 := Items[1].SLOT[1];
D702 := Items[0].ID;
D703 := Items[2].ID;
D704 := Items[1].ID;
D705 := Items[Long].SLOT[1];`,
  },
};

writeProject({ name: 'IecStControl', resource: 'MAIN', struct, functionBlocks, programs });
