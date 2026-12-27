// ビット指定で、BOOL が 16 個を超えて続く並びと、構造体の境をまたいで続く並びの見本。
// 構造体の先頭の BOOL は前の BOOL と同じワードに入り、構造体の後の BOOL は次のワードから始まる。
// 使い方: node samples/struct-array-addresses/word-layout.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';
const at = (wordAddress, wordOffset) => ({ array: { isBitDesignation: true, wordAddress, wordOffset } });
writeProject({ name: 'BitLayout', resource: 'MAIN',
  struct: [{ name: 'LONG_T', members: [['PX', 'INT'], ['bList', 'ARRAY[0..17] OF BOOL'], ['bTail', 'BOOL'], ['PY', 'INT']] },
    { name: 'PART_T', members: [['bUpper', 'BOOL'], ['PX', 'INT'], ['bLower', 'BOOL']] },
    { name: 'EDGE_T', members: [['bLead', 'BOOL'], ['OnePart', 'PART_T'], ['bCenter', 'BOOL'], ['PartList', 'ARRAY[0..1] OF PART_T'], ['PY', 'INT']] }],
  globals: [{ name: 'G_LAY', vars: [['Longs', 'ARRAY[0..1] OF LONG_T', '', at('D1660', 6)], ['Edges', 'ARRAY[0..1] OF EDGE_T', '', at('D1680', 16)]] }],
  programs: { LAY: `Longs[0].PX := 1;
Longs[0].bList[0] := TRUE;
Longs[0].bList[15] := TRUE;
Longs[0].bList[16] := TRUE;
Longs[0].bList[17] := TRUE;
Longs[0].bTail := TRUE;
Longs[0].PY := 9;
Longs[1].PY := 19;
Edges[0].bLead := TRUE;
Edges[0].OnePart.bUpper := TRUE;
Edges[0].OnePart.PX := 5;
Edges[0].OnePart.bLower := TRUE;
Edges[0].bCenter := TRUE;
Edges[0].PartList[0].bUpper := TRUE;
Edges[0].PartList[0].PX := 6;
Edges[0].PartList[0].bLower := TRUE;
Edges[0].PartList[1].bUpper := TRUE;
Edges[0].PartList[1].PX := 7;
Edges[0].PartList[1].bLower := TRUE;
Edges[0].PY := 8;
Edges[1].PartList[1].PX := 17;
Edges[1].PY := 18;` } });
