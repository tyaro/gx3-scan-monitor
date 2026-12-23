// far-index.gx3 の中身（ラベル・FB・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/far-index/build.mjs 出力.xml [プログラム名...]
// LD・FBD は XML から取り込めないので、LZ_LD と LZ_FBD は GX Works3 の画面で作った。どちらも LZ_SET の後に動く。
//   LZ_LD:  MOV K61 ZR16LZ0 / MOV ZR16LZ0 D30 / MOV ZR320216 D31 / MOV K62 D27LZ1 / M40LZ1 で MOV K63 D33 /
//           M41LZ1 で MOV K64 D34 / MOV K65 W20LZ1 / MOV W25 D35 / DMOV K1234567 ZR20LZ0 / DMOV ZR320220 D36 /
//           DMOV LZ0 D44 / DMOV K9 LZ1 / DMOV LZ1 D46 / DMOV K5 LZ1
//   LZ_FBD: K71 → ZR17LZ0、ZR17LZ0 → D40、ZR320217 → D41、K72 → D37LZ1、M40LZ1 → M50、M45 → M46LZ1、
//           LZ0 → D48:D、K8 → LZ1、LZ1 → D76:D
// 点数は XML に書けないので、取り込む前に CPU パラメータの「ファイルレジスタ設定」で、
// 全プログラムで共通のファイルレジスタを 384K ワードにする。そうすると ZR はラッチになるので、ZR の配列は RETAIN で宣言する。
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['ID', 'WORD'], ['COUNT', 'INT']] };
const globals = [
  { name: 'G_AREA', retain: true, vars: [['BigList', 'ARRAY[0..49999] OF INT', '', 'ZR0'], ['LongList', 'ARRAY[0..69999] OF INT', '', 'ZR50000']] },
  { name: 'G_WORK', vars: [['LongIdx', 'DINT'], ['Total', 'INT'], ['Round', 'INT'], ['Bits', 'INT'], ['IntA', 'INT'], ['IntB', 'INT'],
    ['WordA', 'WORD'], ['WordB', 'WORD'], ['WordC', 'WORD'], ['Weight', 'WORD'], ['ListA', 'ARRAY[0..1] OF WORD'],
    ['FlagA', 'BOOL'], ['FlagB', 'BOOL'], ['FlagC', 'BOOL'], ['FlagD', 'BOOL'], ['STORE', 'ARRAY[0..1] OF StoreData']] },
];
const functionBlocks = [{
  name: 'FB_NEXT', inouts: [['Kept', 'INT']], inputs: [['Given', 'INT']], outputs: [['Result', 'INT']],
  text: 'Result := Given + 1;\nKept := Kept + 100;',
}];
// 3 ビットの 8 通りを回し、式が TRUE になった回をその回の重みで足す
const table = (first, exprs) => `Weight := 1;
${exprs.map((_, i) => `D${first + i} := 0;`).join('\n')}
FOR Round := 0 TO 7 BY 1 DO
    Bits := Round;
    FlagA := Bits.0;
    FlagB := Bits.1;
    FlagC := Bits.2;
    IntA := 0;
    IntB := 1;
    WordA := 1;
    WordB := 1;
    IF FlagA THEN
        WordA := 0;
    END_IF;
    IF FlagB THEN
        WordB := 0;
    END_IF;
    ListA[0] := WordA;
    ListA[1] := WordB;
${exprs.map((expr, i) => `    FlagD := ${expr};
    IF FlagD THEN
        D${first + i} := D${first + i} + Weight;
    END_IF;`).join('\n')}
    Weight := Weight * 2;
END_FOR;`;

const programs = {
  FAR_CONST: {
    locals: [['NextOne', 'FB_NEXT']],
    text: `BigList[32767] := 7;
BigList[32768] := 8;
BigList[40310] := 23;
BigList[40312] := 5;
NextOne(Kept := BigList[40312], Given := BigList[40310], Result => BigList[40311]);
D0 := ZR40311;
D1 := ZR40312;
BMOV(TRUE, BigList[32767], 2, D2);
BMOV(TRUE, D2, 2, BigList[40320]);
D4 := ZR40320;
D5 := ZR40321;
FMOV(TRUE, BigList[40310], 2, BigList[40330]);
D6 := ZR40330;
D7 := ZR40331;`,
  },
  FAR_LONG: {
    locals: [['NextOne', 'FB_NEXT']],
    text: `LongIdx := 65536;
LongList[65535] := 50;
LongList[LongIdx] := 51;
LongList[LongIdx + 1] := LongList[LongIdx] + 1;
LongList[69999] := 53;
D10 := ZR115535;
D11 := ZR115536;
D12 := ZR115537;
D13 := ZR119999;
BMOV(TRUE, LongList[65535], 3, D14);
BMOV(TRUE, D14, 2, LongList[LongIdx + 10]);
D17 := ZR115546;
D18 := ZR115547;
NextOne(Kept := LongList[LongIdx + 2], Given := LongList[65537], Result => LongList[65540]);
D19 := ZR115540;
LongList[LongIdx + 2] := 0;`,
  },
  FAR_LZ: `LZ0 := 320000;
ZR16LZ0 := 41;
D20 := ZR320016;
LZ1 := -320000;
ZR320020LZ1 := 42;
D21 := ZR20;
BMOV(TRUE, ZR16LZ0, 1, D22);
LZ0 := 393215;
ZR0LZ0 := 43;
D23 := ZR393215;
LZ0 := 320100;
ZR0LZ0:D := 1234567;
D24:D := ZR320100:D;
D26 := ZR0LZ0;`,
  LZ_SET: `LZ0 := 320200;
LZ1 := 5;
M45 := TRUE;
M46 := FALSE;`,
  ST_REPEAT: table(50, [
    'FlagA XOR FlagA XOR FlagB',
    'FlagA XOR FlagB XOR FlagA',
    'FlagB XOR FlagA XOR FlagA',
    'FlagA AND FlagB AND FlagA',
    'FlagA OR FlagB OR FlagA',
    'ListA[IntA] = 0 XOR ListA[IntA] = 0 XOR FlagB',
    'FlagB XOR ListA[IntA] = 0 XOR ListA[IntA] = 0',
    'WordA = 0 AND ListA[IntB] = 0 AND WordA = 0',
    'NOT FlagA XOR FlagA XOR FlagB',
    'ListA[IntA] = 0 XOR ListA[IntB] = 0 XOR ListA[IntA] = 0 XOR FlagC',
  ]),
  ST_CALL_TERMS: table(60, [
    'WORD_TO_INT(WordA) = 0 AND FlagC AND WORD_TO_INT(WordB) = 0',
    'FlagC AND WORD_TO_INT(WordA) = 0 AND WORD_TO_INT(WordB) = 0',
    'WORD_TO_INT(WordA) = 0 AND WORD_TO_INT(WordB) = 0 AND FlagC',
    'WORD_TO_INT(ListA[IntA]) = 0 AND FlagC AND WORD_TO_INT(ListA[IntB]) = 0',
    'FlagC AND ListA[IntA] = 0 AND WORD_TO_INT(WordA) = 0 AND WORD_TO_INT(WordB) = 0',
    'WORD_TO_INT(WordA) = 0 OR ListA[IntB] = 0 OR WORD_TO_INT(ListA[IntB]) = 0 OR FlagC',
    'WORD_TO_INT(WordA) = 0 XOR WORD_TO_INT(WordB) = 0 XOR FlagC',
    'FlagC XOR WORD_TO_INT(ListA[IntA]) = 0 XOR ListA[IntB] = 0 XOR WORD_TO_INT(WordA) = 0',
    'WORD_TO_INT(WordA) = 0 XOR WORD_TO_INT(WordA) = 0 XOR WORD_TO_INT(WordB) = 0',
    'WORD_TO_INT(WordA) = 0 AND FlagC AND WORD_TO_INT(ListA[IntB]) = 0',
    'WORD_TO_INT(WordA) = 0 AND WORD_TO_INT(ListA[IntB]) = 0 AND WORD_TO_INT(WordA) < 1',
    'WORD_TO_INT(WordA) = 0 XOR INT_TO_WORD(IntB) = WordB XOR WORD_TO_INT(ListA[IntB]) + WORD_TO_INT(ListA[IntA]) = 0',
    'WORD_TO_INT(WordA) = 0 XOR WORD_TO_INT(ListA[IntB]) + IntA = 0 XOR FlagC',
    'WORD_TO_INT(WordA) = 0 AND (FlagC OR WORD_TO_INT(ListA[IntB]) = 0 OR WORD_TO_INT(WordB) = 1)',
  ]),
};
writeProject({ name: 'StFarIndex', resource: 'ST_FAR', struct, globals, functionBlocks, programs });
