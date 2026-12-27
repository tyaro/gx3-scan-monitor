// FB の無いプロジェクトで、配列と構造体を丸ごと代入する見本。
// GX Works3 に取り込む IEC 61131-10 の XML を書く。使い方: node build.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';

const both = (name, type, at) => [[`${name}From`, type], [`${name}To`, type, '', at], [`${name}Back`, type]];
writeProject({
  name: 'ArrayCopy',
  resource: 'MAIN',
  struct: { name: 'PACK', members: [['Count', 'INT'], ['Marks', 'ARRAY[0..2] OF BOOL'], ['Row', 'ARRAY[0..2] OF INT']] },
  globals: [{ name: 'G_COPY', vars: [
    ...both('Word', 'ARRAY[0..3] OF INT', 'D200'), ...both('Long', 'ARRAY[1..2] OF DINT', 'D210'),
    ...both('Real', 'ARRAY[0..1] OF REAL', 'D214'), ...both('Bit', 'ARRAY[0..19] OF BOOL', 'M100'),
    ['PackFrom', 'PACK'], ['PackTo', 'PACK'], ['Row', 'ARRAY[0..2] OF INT'],
  ] }],
  programs: {
    COPY: `WordFrom[0] := 11;
WordFrom[3] := D200 + 1;
WordTo := WordFrom;
WordBack := WordTo;
D204 := WordBack[3];
LongFrom[1] := 70000;
LongFrom[2] := -2;
LongTo := LongFrom;
LongBack := LongTo;
IF LongBack[1] = 70000 THEN D205 := 1; ELSE D205 := 2; END_IF;
RealFrom[1] := 1.5;
RealTo := RealFrom;
RealBack := RealTo;
IF RealBack[1] = 1.5 THEN D206 := 1; ELSE D206 := 2; END_IF;`,
    BITS: `BitFrom[0] := TRUE;
BitFrom[3] := TRUE;
BitFrom[17] := TRUE;
BitTo := BitFrom;
BitBack := BitTo;
IF BitBack[17] THEN D207 := 1; ELSE D207 := 2; END_IF;
IF BitBack[16] THEN D208 := 1; ELSE D208 := 2; END_IF;`,
    PACKS: `PackFrom.Count := 5;
PackFrom.Marks[2] := TRUE;
PackFrom.Row[1] := 6;
PackTo := PackFrom;
D220 := PackTo.Count;
D221 := PackTo.Row[1];
IF PackTo.Marks[2] THEN D222 := 1; ELSE D222 := 2; END_IF;
Row[0] := 7;
PackTo.Row := Row;
D223 := PackTo.Row[0];`,
  },
});
