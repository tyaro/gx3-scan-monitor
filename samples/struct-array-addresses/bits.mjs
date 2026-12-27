// BOOL のメンバーをワードのビットに置く割付（ビット指定）と、ワードかビットの片方だけの割付の見本。
// 使い方: node samples/struct-array-addresses/bits.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';

writeProject({ name: 'BitUse', resource: 'MAIN',
  struct: [{ name: 'SPOT', members: [['PX', 'INT'], ['Lit', 'BOOL'], ['PY', 'INT']] },
    { name: 'FLAGS', members: [['PX', 'INT'], ['On1', 'BOOL'], ['On2', 'BOOL'], ['PY', 'INT'], ['Marks', 'ARRAY[0..2] OF BOOL'], ['Big', 'DINT'], ['Inner', 'SPOT'], ['Last', 'BOOL']] }],
  globals: [{ name: 'G_BITS', vars: [
    ['InWord', 'ARRAY[0..1] OF FLAGS', '', { array: { isBitDesignation: true, wordAddress: 'D1400', wordOffset: 20 } }],
    ['Words', 'ARRAY[0..1] OF SPOT', '', { array: { isBitDesignation: false, wordAddress: 'D1440', wordOffset: 4 } }],
    ['Bits', 'ARRAY[0..1] OF SPOT', '', { array: { isBitDesignation: false, bitAddress: 'M1440', bitOffset: 4 } }]] }],
  programs: { BITS: `InWord[0].PX := 1; InWord[0].On1 := TRUE; InWord[0].On2 := TRUE; InWord[0].PY := 2; InWord[0].Marks[0] := TRUE; InWord[0].Marks[1] := TRUE; InWord[0].Marks[2] := TRUE; InWord[0].Big := 3; InWord[0].Inner.PX := 4; InWord[0].Inner.Lit := TRUE; InWord[0].Inner.PY := 5; InWord[0].Last := TRUE;
InWord[1].PX := 11; InWord[1].On2 := TRUE; InWord[1].Marks[2] := TRUE; InWord[1].Inner.PY := 15;
Words[0].PX := 11; Words[0].PY := 12; Words[1].PX := 13; Words[1].Lit := TRUE; Words[1].PY := 14; IF Words[1].Lit THEN D1450 := 1; END_IF;
Bits[0].Lit := TRUE; Bits[1].Lit := TRUE; Bits[1].PX := 21; D1451 := Bits[1].PX;` } });
