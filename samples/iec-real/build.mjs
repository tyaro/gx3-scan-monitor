// ST の本文に直に書いた REAL の定数の IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-real/build.mjs 出力.xml
// 結果は D100〜（REAL、2 ワードずつ）と M100〜。
import { writeProject } from '../st-import-xml.mjs';

writeProject({
  name: 'IecReal', resource: 'MAIN',
  struct: { name: 'Spot', members: [['RATE', 'REAL'], ['ID', 'INT']] },
  globals: [
    { name: 'G_CONST', constant: true, vars: [['C_RATE', 'REAL', '1.5']] },
    { name: 'G', vars: [['Shown', 'ARRAY[0..15] OF REAL', '', 'D100'], ['Same', 'ARRAY[0..7] OF BOOL', '', 'M100'], ['Items', 'ARRAY[0..1] OF Spot']] },
  ],
  functionBlocks: [{ name: 'FB_HALF', inputs: [['Given', 'REAL']], outputs: [['Rest', 'REAL']], text: 'Rest := Given * 0.5;' }],
  functions: [{ name: 'FC_PLUS', result: 'REAL', inputs: [['Given', 'REAL']], text: 'FC_PLUS := Given + 0.125;' }],
  programs: { P: { locals: [['Rate', 'REAL'], ['Pick', 'INT'], ['Half', 'FB_HALF']], text: `Rate := 1.5;
Shown[0] := Rate;
Shown[1] := -2.25;
Shown[2] := 1.5E3;
Shown[3] := 1.5E-3;
Shown[4] := 0.1;
Shown[5] := 16777217.0;
Shown[6] := (Rate-0.5) * 2.5E+1;
Shown[7] := 10.0 / 4.0;
Pick := 1;
Items[Pick].RATE := 7.75;
Shown[8] := Items[1].RATE;
Half(Given := 5.0, Rest => Shown[9]);
Shown[10] := FC_PLUS(0.25);
IF Rate > 1.25 THEN Shown[11] := 3.5; ELSE Shown[11] := 4.5; END_IF;
Shown[12] := 3.4028235E+38;
Shown[13] := 1.17549435E-38;
Shown[14] := 0.3 - 0.1;
Shown[15] := 0.0;
Same[0] := Rate = C_RATE;
Same[1] := Rate = 1.5;
Same[2] := Rate <> 1.5;
Same[3] := Rate < 1.75;
Same[4] := Rate <= 1.25;
Same[5] := 0.5 >= Rate;
Same[6] := 0.1 + 0.2 = 0.3;
Same[7] := -1.5 < Rate;` } },
});
