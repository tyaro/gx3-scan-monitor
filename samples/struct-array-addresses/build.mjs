// 構造体の配列に番地を割り付けたグローバルラベルの見本。GX Works3 に取り込む IEC 61131-10 の XML を書く。
// 使い方: node samples/struct-array-addresses/build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const at = (wordAddress, wordOffset, bitAddress, bitOffset, isBitDesignation = false) =>
  ({ array: { isBitDesignation, wordAddress, wordOffset, ...(bitAddress && { bitAddress, bitOffset }) } });

writeProject({
  name: 'StructArrays',
  resource: 'MAIN',
  struct: [
    { name: 'SPOT', members: [['PX', 'INT'], ['Lit', 'BOOL'], ['PY', 'INT']] },
    // 奇数の位置に DINT と REAL が来る並び
    { name: 'MIX', members: [['ValA', 'INT'], ['Go', 'BOOL'], ['ValB', 'DINT'], ['Halt', 'BOOL'], ['ValC', 'INT'], ['Row', 'ARRAY[0..2] OF INT'],
      ['Marks', 'ARRAY[0..2] OF BOOL'], ['Inner', 'SPOT'], ['ValR', 'REAL']] },
    { name: 'TIGHT', members: [['Num', 'INT'], ['Big', 'DINT']] },
  ],
  globals: [{ name: 'G_ARRAYS', vars: [
    ['Mix', 'ARRAY[0..2] OF MIX', '', at('D1000', 20, 'M1000', 16)],
    // 下限が 0 でない配列
    ['From1', 'ARRAY[1..2] OF SPOT', '', at('W20', 4, 'B20', 3)],
    // 奇数の番地から、すき間なし
    ['Tight', 'ARRAY[0..2] OF TIGHT', '', at('D1101', 3)],
    ['Free', 'ARRAY[0..2] OF MIX'],
    ['Pos', 'INT', '', 'D1200'],
  ] }],
  functionBlocks: [{ name: 'FB_SPOT', type: 'subroutine', inouts: [['IO', 'SPOT']], text: 'IO.PX := IO.PX + 1;\nIO.PY := IO.PX + IO.PY;\nIO.Lit := NOT IO.Lit;' }],
  programs: {
    // 定数の添字でラベルに書き、並びをデバイスで見る
    PLACES: `Mix[0].ValA := 101;
Mix[0].Go := TRUE;
Mix[0].ValB := 70001;
Mix[0].Halt := TRUE;
Mix[0].ValC := 103;
Mix[0].Row[0] := 111;
Mix[0].Row[1] := 112;
Mix[0].Row[2] := 113;
Mix[0].Marks[0] := TRUE;
Mix[0].Marks[2] := TRUE;
Mix[0].Inner.PX := 121;
Mix[0].Inner.Lit := TRUE;
Mix[0].Inner.PY := 122;
Mix[0].ValR := 1.5;
From1[1].PX := 1;
From1[1].Lit := TRUE;
From1[1].PY := 2;
From1[2].PX := 3;
From1[2].Lit := From1[1].Lit;
From1[2].PY := 4;
Tight[0].Num := 11;
Tight[0].Big := 70012;
Tight[1].Num := 13;
Tight[1].Big := 70014;
Tight[2].Num := 15;
Tight[2].Big := 70016;`,
    // 変数の添字で書き、デバイスに書いた値をラベルで読む
    INDEXES: `Pos := 1;
Mix[Pos].ValA := 201;
Mix[Pos].Go := Mix[Pos - 1].Go;
Mix[Pos].ValB := Mix[0].ValB + 1;
Mix[Pos].Row[Pos + 1] := 213;
Mix[Pos].Marks[Pos] := TRUE;
Mix[Pos].Inner.PX := 221;
Mix[Pos].Inner.PY := 222;
Mix[Pos].ValR := 2.5;
D1210 := DINT_TO_INT(Mix[1].ValB - Mix[0].ValB);
D1023 := 77;
D1211 := Mix[Pos].ValC;
Mix[Pos].ValC := Mix[Pos].ValC + 1;`,
    // 要素と配列の全体を写す。FB にも渡す
    COPIES: {
      locals: [['Spot1', 'FB_SPOT']],
      text: `Mix[2] := Mix[0];
Mix[2].Inner := From1[2];
Free := Mix;
Free[1].ValA := Free[1].ValA + Free[0].ValA;
D1212 := Free[1].ValA;
D1213 := Free[1].Inner.PY;
Mix[1] := Free[0];
Mix[1].ValA := Free[1].ValA;
Spot1(IO := Mix[1].Inner);
D1214 := Mix[1].Inner.PY;`,
    },
  },
});
