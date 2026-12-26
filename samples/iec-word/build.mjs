// ST の WORD 型・<>・<=・>=・/・MOD・XOR・型変換・16 進の定数・DATERD を使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-word/build.mjs 出力.xml [プログラム名...]
// 結果は、番地を割り付けたグローバルラベル（Ints=D100〜、Words=D120〜、Longs=D160〜、Reals=D190〜、Bits=M100〜、Now=D210〜、Later=D220〜）に残す。
import { writeProject } from '../st-import-xml.mjs';

const globals = [{
  name: 'G_RESULT',
  vars: [['Ints', 'ARRAY[0..19] OF INT', '', 'D100'], ['Words', 'ARRAY[0..29] OF WORD', '', 'D120'], ['Longs', 'ARRAY[0..14] OF DINT', '', 'D160'],
    ['Reals', 'ARRAY[0..4] OF REAL', '', 'D190'], ['Now', 'ARRAY[0..6] OF INT', '', 'D210'], ['Later', 'ARRAY[1..8] OF WORD', '', 'D220'], ['Bits', 'ARRAY[0..79] OF BOOL', '', 'M100']],
}];
const functions = [
  { name: 'F_PART', result: 'WORD', inputs: [['Total', 'WORD'], ['Parts', 'WORD']], text: 'F_PART := Total / Parts;' },
];
const functionBlocks = [
  { name: 'FB_COUNT', inouts: [['Total', 'WORD']], inputs: [['Raw', 'WORD'], ['Unit', 'INT']], outputs: [['Rest', 'WORD']],
    text: 'Total := Total + Raw;\nRest := INT_TO_WORD(WORD_TO_INT(Raw) MOD Unit);' },
];
// 小さい・等しい・大きいの 3 組を、6 つの比較で
const compared = (first, type, pairs) => pairs.map(([a, b], pair) => `${type}A := ${a};\n${type}B := ${b};\n`
  + ['=', '<>', '<', '<=', '>', '>='].map((op, i) => `Bits[${first + pair * 6 + i}] := ${type}A ${op} ${type}B;`).join('\n')).join('\n');
const programs = {
  DIVIDE: {
    locals: [['IntA', 'INT'], ['IntB', 'INT'], ['LongA', 'DINT'], ['LongB', 'DINT'], ['RealA', 'REAL'], ['RealB', 'REAL']],
    constants: [['SEVEN', 'REAL', '7.0'], ['TWO', 'REAL', '2.0']],
    text: `IntA := 7;
IntB := 2;
Ints[0] := IntA / IntB;
Ints[1] := IntA MOD IntB;
IntA := -7;
Ints[2] := IntA / IntB;
Ints[3] := IntA MOD IntB;
IntA := 7;
IntB := -2;
Ints[4] := IntA / IntB;
Ints[5] := IntA MOD IntB;
IntB := 4;
Ints[6] := 2 + IntA MOD IntB * 3;
Ints[7] := 100 / IntA / 2;
Ints[8] := 100 - IntA * 2 + 1;
LongA := -7;
LongB := 4;
Longs[0] := LongA / LongB;
Longs[1] := LongA MOD LongB;
LongB := 7;
Longs[2] := 5700000 / LongB;
Longs[3] := 5700000 MOD LongB;
LongA := 1000;
Longs[4] := LongA * 1000;
Longs[5] := LongB - 100000;
RealA := SEVEN;
RealB := TWO;
Reals[0] := RealA / RealB;
Reals[1] := RealB / RealA;`,
  },
  WORD_OPS: {
    locals: [['WordA', 'WORD'], ['WordB', 'WORD'], ['Unit', 'FB_COUNT'], ['Pos', 'WORD'], ['List', 'ARRAY[0..3] OF WORD']],
    text: `WordA := 65534;
WordB := 10;
Words[0] := WordA / 2;
Words[1] := WordA MOD WordB;
Words[2] := WordA + WordB;
Words[3] := WordB - WordA;
WordB := 300;
Words[4] := WordB * WordB;
WordA := 16#00FF;
Words[5] := WordA AND 16#0018;
Words[6] := WordA OR 16#0F00;
Words[7] := WordA XOR 16#FFFF;
Words[8] := NOT WordA;
Words[9] := F_PART(60000, 7) + 1;
Pos := 2;
List[Pos] := 16#8001;
Words[10] := List[2];
Words[11] := List[Pos] / 3;
Unit(Total := Words[12], Raw := 0, Unit := 1);
D150 := 65528;
Unit(Total := D150, Raw := 16#10, Unit := 7, Rest => D151);
WordA := D150;
Words[13] := WordA + D151;`,
  },
  CONVERT: {
    locals: [['IntA', 'INT'], ['WordA', 'WORD'], ['LongA', 'DINT'], ['FlagA', 'BOOL']],
    text: `IntA := -3;
WordA := 16#FFFD;
LongA := 305419896;
FlagA := TRUE;
Ints[10] := WORD_TO_INT(WordA);
Ints[11] := BOOL_TO_INT(FlagA);
Ints[12] := BOOL_TO_INT(WordA <> 16#FFFD);
Ints[13] := WORD_TO_INT(INT_TO_WORD(IntA) AND 16#0018);
Words[20] := INT_TO_WORD(IntA);
Words[21] := DINT_TO_WORD(LongA);
Words[22] := BOOL_TO_WORD(FlagA);
Longs[7] := WORD_TO_DINT(WordA);
Longs[8] := INT_TO_DINT(IntA);
Longs[9] := BOOL_TO_DINT(FlagA);
Longs[10] := WORD_TO_DINT(INT_TO_WORD(IntA)) - 65535;
Longs[11] := INT_TO_DINT(IntA) * 60 + INT_TO_DINT(IntA);
LongA := -32768;
Ints[14] := DINT_TO_INT(LongA);
LongA := 65535;
Ints[15] := WORD_TO_INT(DINT_TO_WORD(LongA));
Bits[70] := INT_TO_BOOL(IntA);
Bits[71] := WORD_TO_BOOL(WordA);
Bits[72] := DINT_TO_BOOL(LongA);
IntA := 0;
WordA := 0;
LongA := 0;
Bits[73] := INT_TO_BOOL(IntA);
Bits[74] := WORD_TO_BOOL(WordA);
Bits[75] := DINT_TO_BOOL(LongA);`,
  },
  // 時計は毎スキャン、Later は 2 スキャン目だけ読む。8 番目の要素は変わらない。
  CLOCK: {
    locals: [['Scans', 'INT']],
    text: `Scans := Scans + 1;
Later[8] := 99;
DATERD(TRUE, Now);
DATERD(Scans = 2, Later);`,
  },
  COMPARE: {
    locals: [['IntA', 'INT'], ['IntB', 'INT'], ['WordA', 'WORD'], ['WordB', 'WORD'], ['LongA', 'DINT'], ['LongB', 'DINT'], ['FlagA', 'BOOL']],
    text: [
      compared(0, 'Int', [['-32768', '1'], ['5', '5'], ['1', '-1']]),
      compared(18, 'Word', [['1', '16#8000'], ['65535', '65535'], ['40000', '30000']]),
      compared(36, 'Long', [['-100000', '65536'], ['65536', '65536'], ['65536', '-100000']]),
      `FlagA := TRUE;
IntA := 1;
IntB := 2;
Bits[54] := FlagA = IntA < IntB;
Bits[55] := FlagA <> IntA >= IntB;
Bits[56] := FlagA OR FlagA XOR FlagA AND FlagA;
Bits[57] := IntA <= 1 AND NOT (IntB <> 2);`,
    ].join('\n'),
  },
};
writeProject({ name: 'IecWord', resource: 'IEC_WORD', struct: [], globals, functions, functionBlocks, programs });
