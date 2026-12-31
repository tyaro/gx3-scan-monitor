// 名前やかっこに付けた - （INT の符号の反転）の IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-negate/build.mjs 出力.xml
// 結果は D100〜。D100・D101 は、同じ文を GX Works3 の CPU シミュレータで確かめた形。
import { writeProject } from '../st-import-xml.mjs';

writeProject({
  name: 'IecNegate', resource: 'MAIN',
  struct: { name: 'Spot', members: [['PX', 'INT'], ['ID', 'INT']] },
  globals: [
    { name: 'G_CONST', constant: true, vars: [['C_STEP', 'INT', '4']] },
    { name: 'G', vars: [['Spots', 'ARRAY[-2..1] OF Spot']] },
  ],
  functionBlocks: [{ name: 'FB_TURN', inputs: [['Given', 'INT']], outputs: [['Turned', 'INT']], text: 'Turned := -Given;' }],
  functions: [{ name: 'FC_PLUS', result: 'INT', inputs: [['Given', 'INT']], text: 'FC_PLUS := Given + 1;' }],
  programs: { P: { locals: [['nMin', 'INT'], ['A', 'INT'], ['B', 'INT'], ['I', 'INT'], ['Turn', 'FB_TURN']], text: `nMin := -32768;
D100 := -nMin;
D101 := -(nMin);
A := 7;
B := 2;
D102 := -A;
D103 := -A + B;
D104 := B - -A;
D105 := B-A;
D106 := -(A - B) * 3;
D107 := -A / B;
D108 := -A MOD B;
D109 := -FC_PLUS(A);
D110 := FC_PLUS(-A);
D111 := -C_STEP;
D112 := -D102;
Spots[-B].PX := 31;
D113 := -Spots[-2].PX;
Turn(Given := -A, Turned => D114);
IF -A < -B THEN D115 := 1; END_IF;
CASE -B OF -2: D116 := 5; END_CASE;
FOR I := -B TO -(B - 4) DO D117 := D117 * 10 + I + 3; END_FOR;
A := -A;
D118 := A;
D119 := WORD_TO_INT(INT_TO_WORD(-B) AND 16#00FF);
IF D120 = 0 THEN D121 := D117; END_IF;
D120 := 1;
D117 := 0;` } },
});
