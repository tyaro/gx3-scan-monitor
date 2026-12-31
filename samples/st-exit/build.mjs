// ST の FOR を EXIT で抜ける形の IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/st-exit/build.mjs 出力.xml [プログラム名...]
// どちらも、GX Works3 の CPU シミュレータで値を確かめた本文と同じ（EXIT_NEST は、結果のデバイスの番地だけが違う）。
import { writeProject } from '../st-import-xml.mjs';

const programs = {
  EXIT_IF: {
    locals: [['nIx', 'INT'], ['nCnt', 'INT']],
    text: `nCnt := 0;
FOR nIx := 0 TO 9 BY 1 DO nCnt := nCnt + 1; IF nIx = 3 THEN EXIT; END_IF; END_FOR;
D2050 := nCnt; D2051 := nIx;`,
  },
  EXIT_NEST: {
    locals: [['nOut', 'INT'], ['nIn', 'INT'], ['nBody', 'INT'], ['nAfter', 'INT'], ['nTurn', 'INT'], ['nLast', 'INT']],
    text: `nBody := 0; nAfter := 0; nTurn := 0;
FOR nOut := 0 TO 5 DO
    FOR nIn := 0 TO 5 DO
        nBody := nBody + 1;
        CASE nIn OF
            2: EXIT;
        END_CASE;
        nAfter := nAfter + 1;
    END_FOR;
    nTurn := nTurn + 1;
    IF nOut = 3 THEN
        EXIT;
    END_IF;
    nLast := nOut;
END_FOR;
D2060 := nBody; D2061 := nAfter; D2062 := nTurn; D2063 := nOut; D2064 := nIn; D2065 := nLast;`,
  },
};

writeProject({ name: 'StExit', resource: 'MAIN', struct: [], programs });
