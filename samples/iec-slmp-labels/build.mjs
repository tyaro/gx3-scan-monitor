// SLMP のラベル指定で読み書きするグローバルラベルの IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-slmp-labels/build.mjs 出力.xml
// 値は samples/structure-array-members.gx3・struct-member-arrays.gx3・label-device-alias.gx3 の回路と同じ。
// HIDDEN だけは「外部機器からのアクセス」を付けない。
import { writeProject } from '../st-import-xml.mjs';

const open = (name, type, at) => [name, type, undefined, at, true];
writeProject({
  name: 'SlmpLabels', resource: 'MAIN',
  struct: { name: 'CarrierData', members: [['ID', 'INT'], ['COUNT', 'DINT'], ['FLAG', 'BOOL'], ['ARR', 'ARRAY[0..3] OF INT']] },
  globals: [{ name: 'G', vars: [
    open('STORE', 'ARRAY[0..2] OF CarrierData'), open('WVAL', 'INT'), ['HIDDEN', 'INT'], open('RVAL', 'REAL'),
    open('ALIASR', 'INT', 'D210'), open('ALIASW', 'INT', 'D200'), open('番号ａ', 'INT'), open('MARK', 'BOOL', 'D40.3'),
  ] }, { name: 'C', constant: true, vars: [['C_RATE', 'REAL', '1.5']] }],
  programs: { P: { locals: [['Pick', 'INT']], text: `STORE[1].ID := 123;
Pick := 2;
STORE[Pick].ID := 456;
STORE[0].COUNT := 70000;
STORE[2].FLAG := TRUE;
WVAL := 11;
HIDDEN := 22;
RVAL := C_RATE;
STORE[1].ARR[2] := 41;
STORE[Pick].ARR[1] := 42;
STORE[0].ARR[Pick + 1] := 43;
D110 := STORE[1].ARR[2];
D210 := 33;
D201 := D200;
D202 := ALIASW;
番号ａ := 5;` } },
});
