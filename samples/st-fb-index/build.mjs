// st-fb-index.gx3 の中身（ラベル・構造体・FB・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-fb-index/build.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['ID', 'WORD'], ['COUNT', 'INT'], ['SLOT', 'ARRAY[0..3] OF INT']] };
const globals = [
  { name: 'G_AREA', vars: [['SourceList', 'ARRAY[0..19] OF INT', '', 'D100'], ['TargetList', 'ARRAY[0..19] OF INT', '', 'D200'], ['PlainList', 'ARRAY[0..19] OF INT'], ['EarlyList', 'ARRAY[0..9] OF INT', '', 'D400'], ['LateList', 'ARRAY[0..9] OF INT', '', 'D410']] },
  { name: 'G_STORE', vars: [['STORE', 'ARRAY[0..5] OF StoreData']] },
  { name: 'G_INOUT', vars: [['IoList', 'ARRAY[0..19] OF INT', '', 'D500'], ['NameList', 'ARRAY[0..9] OF STRING[10]'], ['FlagList', 'ARRAY[0..9] OF BOOL', '', 'M500'], ['ShortList', 'ARRAY[0..9] OF BOOL', '', 'M520'], ['LongList', 'ARRAY[0..9] OF BOOL', '', 'M530']] },
  { name: 'G_WORK', vars: [['Base', 'INT'], ['Depart', 'INT'], ['Num', 'INT'], ['Now', 'BOOL'], ['Later', 'BOOL']] },
];
const functionBlocks = [
  // 本文の計算した添字（デバイス割付・割付なし・FB の中の配列・FOR）
  { name: 'FB_BODY', inputs: [['Pos', 'INT']], outputs: [['Last', 'INT']], locals: [['Cnt', 'INT'], ['Own', 'ARRAY[0..5] OF INT']],
    text: `FOR Cnt := 0 TO 2 BY 1 DO
    TargetList[5 + Cnt] := SourceList[6 + Cnt];
    TargetList[Pos + 1 + Cnt] := SourceList[Cnt];
    PlainList[Cnt + Pos] := SourceList[Cnt] + 1;
    Own[Cnt + 1] := PlainList[Cnt + Pos];
END_FOR;
TargetList[Pos] := Own[Pos - 7];
Last := Own[Cnt];` },
  // 本文の STORE[番号].メンバー
  { name: 'FB_STORE', inputs: [['No', 'INT'], ['NewID', 'WORD']], outputs: [['OldID', 'WORD'], ['Total', 'INT']], locals: [['Cnt', 'INT']],
    text: `OldID := STORE[No].ID;
STORE[No].ID := NewID;
STORE[No + 1].COUNT := STORE[No].COUNT + 1;
Total := 0;
FOR Cnt := 0 TO 3 BY 1 DO
    STORE[No].SLOT[Cnt] := Cnt * 10;
    Total := Total + STORE[No].SLOT[3 - Cnt];
END_FOR;` },
  // 引数の添字（本文は写すだけ）
  { name: 'FB_PORT', inputs: [['InA', 'INT'], ['InB', 'WORD']], outputs: [['OutA', 'INT'], ['OutB', 'WORD']], text: `OutA := InA;
OutB := InB;` },
  // 引数の添字や計算に使う値を、ほかの引数と本文が変える
  { name: 'FB_ORDER', inputs: [['Pos', 'INT'], ['InA', 'INT'], ['InB', 'INT']], outputs: [['OutA', 'INT'], ['OutB', 'INT'], ['OutC', 'INT']], text: `Base := 7;
OutA := InA;
OutB := InA + 1;
OutC := InB;` },
  // 入出力の引数と文字列の出力。本文が、呼ぶ側の添字の Base を進める
  { name: 'FB_IO', inouts: [['IO', 'INT']], inputs: [['Gain', 'INT']], text: `IO := IO + Gain;
Base := Base + 1;` },
  { name: 'FB_PAIR', inouts: [['IoA', 'INT'], ['IoB', 'INT']], text: `IoA := IoA + 1000;
IoB := IoB + 2000;
Base := Base + 1;` },
  { name: 'FB_FLAG', inouts: [['IO', 'BOOL']], text: `IO := NOT IO;
Base := Base + 1;` },
  { name: 'FB_TEXT', inputs: [['Shift', 'INT']], outputs: [['TextA', 'STRING[10]'], ['TextB', 'STRING[10]']], text: `TextA := 'AB12';
TextB := 'XYZ789';
Base := Base + Shift;` },
];
const programs = {
  ST_SETUP: `FOR Num := 0 TO 19 BY 1 DO
    SourceList[Num] := 100 + Num;
END_FOR;
FOR Num := 0 TO 5 BY 1 DO
    STORE[Num].ID := INT_TO_WORD(Num + 50);
    STORE[Num].COUNT := Num + 60;
END_FOR;
Base := 4;
Depart := 2;`,
  ST_BODY: { locals: [['Body1', 'FB_BODY'], ['Got', 'INT']], text: `Body1(Pos := 10, Last => Got);
D300 := INT_TO_WORD(Got);` },
  ST_STORE: { locals: [['Store1', 'FB_STORE'], ['GotID', 'WORD'], ['GotTotal', 'INT']], text: `Store1(No := 2, NewID := 77, OldID => GotID, Total => GotTotal);
D310 := GotID;
D311 := STORE[2].ID;
D312 := INT_TO_WORD(STORE[3].COUNT);
D313 := INT_TO_WORD(GotTotal);` },
  ST_PLAIN: { locals: [['Port1', 'FB_PORT']], text: `Port1(InA := SourceList[Base], InB := STORE[Base].ID, OutA => TargetList[Depart], OutB => STORE[Depart].ID);
D320 := INT_TO_WORD(TargetList[2]);
D321 := STORE[2].ID;` },
  // 比較の並び（右の比較に、配列の要素や計算がある）
  ST_COMPARE: `Now := Num <> 0 AND Num <> SourceList[Base];
Later := Num <> 0 AND Num <> SourceList[Base] AND Base = 6 - Depart;
D360 := SEL(Now, 0, 1);
D361 := SEL(Later, 0, 1);
Num := SourceList[Base];
Now := Num <> 0 AND Num <> SourceList[Base];
D362 := SEL(Now, 2, 3);`,
  ST_IN: { locals: [['Port1', 'FB_PORT'], ['Got', 'INT']], text: `Port1(InA := SourceList[Base + 3], OutA => Got);
D330 := INT_TO_WORD(Got);` },
  ST_IN_MEMBER: { locals: [['Port1', 'FB_PORT'], ['Got', 'WORD']], text: `Port1(InB := STORE[Base - 1].ID, OutB => Got);
D331 := Got;` },
  ST_OUT: { locals: [['Port1', 'FB_PORT']], text: `Port1(InA := 5, OutA => TargetList[Base + Depart]);
D340 := INT_TO_WORD(TargetList[6]);` },
  ST_OUT_MEMBER: { locals: [['Port1', 'FB_PORT']], text: `Port1(InB := 88, OutB => STORE[Base + 1].ID);
D341 := STORE[5].ID;` },
  ST_BOTH: { locals: [['Port1', 'FB_PORT']], text: `Port1(InA := SourceList[Base + 1] + PlainList[Depart + 9], InB := STORE[Depart * 2].ID, OutA => TargetList[Base * 2 + 1], OutB => STORE[Base - 4].ID);
D350 := INT_TO_WORD(TargetList[9]);
D351 := STORE[0].ID;` },
  // 計算した添字と入力の計算は呼ぶ前の値、ただの変数の添字は呼んだ後の値
  ST_ORDER: { locals: [['Order1', 'FB_ORDER'], ['Got', 'INT']], text: `Order1(Pos := 8, InA := 0, InB := 0);
Base := 4;
Order1(Pos := 5, InA := SourceList[Order1.Pos + 1], InB := Order1.Pos * 10, OutA => EarlyList[Base + 1], OutB => LateList[Base], OutC => Got);
D420 := INT_TO_WORD(Got);
D421 := INT_TO_WORD(Base);` },
  // 入出力の引数（VAR_IN_OUT）は、呼ぶ前と後の 2 回写す
  ST_IO_SETUP: `FOR Num := 0 TO 19 BY 1 DO
    IoList[Num] := 200 + Num;
END_FOR;
FOR Num := 0 TO 9 BY 1 DO
    FlagList[Num] := FALSE;
END_FOR;`,
  ST_IO: { locals: [['Io1', 'FB_IO']], text: `Base := 1;
Io1(IO := IoList[Base + 1], Gain := 1000);` },
  ST_IO_PLAIN: { locals: [['Io1', 'FB_IO']], text: `Base := 5;
Io1(IO := IoList[Base], Gain := 2000);` },
  ST_IO_PAIR: { locals: [['Pair1', 'FB_PAIR'], ['Pair2', 'FB_PAIR']], text: `Base := 1;
Pair1(IoA := IoList[Base + 7], IoB := IoList[Base + 8]);
Pair2(IoB := IoList[Base * 2 + 10], IoA := IoList[Base + 14]);` },
  ST_IO_MEMBER: { locals: [['Io1', 'FB_IO']], text: `Base := 1;
Io1(IO := STORE[Base + 1].COUNT, Gain := 3000);
D580 := INT_TO_WORD(STORE[2].COUNT);
D581 := INT_TO_WORD(STORE[3].COUNT);` },
  ST_IO_FLAG: { locals: [['Flag1', 'FB_FLAG']], text: `Base := 1;
Flag1(IO := FlagList[Base + 2]);` },
  ST_TEXT: { locals: [['Text1', 'FB_TEXT']], text: `Base := 1;
Text1(Shift := 1, TextA => NameList[Base + 1], TextB => NameList[Base + 4]);` },
  ST_TEXT_PLAIN: { locals: [['Text1', 'FB_TEXT'], ['Got', 'STRING[10]']], text: `Base := 7;
Text1(Shift := 1, TextA => NameList[Base], TextB => Got);
NameList[0] := Got;` },
  // 文字列は、どの要素に入ったかを M520〜・M530〜 で見る
  ST_TEXT_CHECK: `FOR Num := 0 TO 9 BY 1 DO
    ShortList[Num] := NameList[Num] = 'AB12';
    LongList[Num] := NameList[Num] = 'XYZ789';
END_FOR;`,
};
writeProject({ name: 'StFbIndex', resource: 'ST_FB', struct, globals, functionBlocks, programs });
