// st-long-index.gx3 の中身（ラベル・構造体・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-long-index/build.mjs 出力.xml
// 点数は XML に書けないので、取り込んだ後に CPU パラメータの「ファイルレジスタ設定」で、
// 全プログラムで共通のファイルレジスタを 64K ワードにする。そうすると ZR はラッチになるので、ZR の配列は RETAIN で宣言する。
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'StoreData', members: [['ID', 'WORD'], ['COUNT', 'INT'], ['SLOT', 'ARRAY[0..3] OF INT']] };
const globals = [
  { name: 'G_AREA', retain: true, vars: [['BigList', 'ARRAY[0..49999] OF INT', '', 'ZR0'], ['FarList', 'ARRAY[0..99] OF INT', '', 'ZR40000']] },
  { name: 'G_STORE', vars: [['STORE', 'ARRAY[0..5] OF StoreData'], ['WideList', 'ARRAY[0..33999] OF INT']] },
  { name: 'G_WORK', vars: [['LongIdx', 'DINT'], ['NearIdx', 'INT'], ['SmallIdx', 'DINT']] },
];
const programs = {
  LZ_WORD: `LZ0 := 40100;
ZR0LZ0 := 11;
D0 := ZR40100;
LZ1 := -100;
ZR40200LZ1 := 12;
D1 := ZR40100;
ZR16LZ0 := 13;
D2 := ZR40116;
D3 := ZR16LZ0 + 1;`,
  LZ_NEAR: `LZ0 := 5;
D20LZ0 := 14;
D4 := D25;
M20LZ0 := TRUE;
W20LZ0 := 15;
D5 := W25;`,
  LZ_DINT: `LZ1 := 40200;
ZR0LZ1:D := 123456;
D6:D := ZR40200:D;
LZ1 := LZ1 + 2;
D8:D := LZ1;`,
  IDX_LABEL: `LongIdx := 40300;
BigList[LongIdx] := 21;
D10 := ZR40300;
BigList[LongIdx + 1] := BigList[LongIdx] + 1;
D11 := ZR40301;`,
  IDX_CONST: `BigList[40310] := 23;
D12 := ZR40310;`,
  IDX_WIDE: `LongIdx := 33000;
WideList[LongIdx] := 24;
WideList[LongIdx + 1] := WideList[LongIdx] + 1;
D13 := INT_TO_WORD(WideList[LongIdx]);
D14 := INT_TO_WORD(WideList[33001]);`,
  IDX_FAR: `NearIdx := 3;
FarList[NearIdx] := 26;
D15 := ZR40003;
LongIdx := 4;
FarList[LongIdx] := 27;
D16 := ZR40004;`,
  IDX_STORE: `SmallIdx := 2;
STORE[SmallIdx].ID := 28;
STORE[SmallIdx + 1].COUNT := 29;
STORE[SmallIdx].SLOT[SmallIdx + 1] := 30;
D17 := STORE[2].ID;
D18 := INT_TO_WORD(STORE[3].COUNT);
D19 := INT_TO_WORD(STORE[SmallIdx].SLOT[3]);`,
  MOVE_LZ: `LZ0 := 40100;
BMOV(TRUE, ZR0LZ0, 2, D30);
FMOV(TRUE, 31, 2, ZR8LZ0);
D32 := ZR40109;`,
  MOVE_INDEX: `LongIdx := 40300;
BMOV(TRUE, BigList[LongIdx], 2, D33);
BMOV(TRUE, D33, 2, BigList[LongIdx + 5]);
D35 := ZR40306;`,
};
writeProject({ name: 'StLongIndex', resource: 'ST_LONG', struct, globals, programs });
