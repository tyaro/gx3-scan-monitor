// 番地を割り付けた停電保持のグローバルラベルを使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// CPU 再起動の後も値が残るのは、デバイスがラッチ範囲に入っているから。XML にラッチ範囲は無いので、settings.json で渡す。
// 使い方: node samples/iec-latch-address/build.mjs 出力.xml
//         gx3sim --monitor 出力.xml --initial latch --cpu-settings samples/iec-latch-address/settings.json
// samples/iec-latch-address.gx3 は、CPU パラメータのラッチ範囲を settings.json と同じにした新規プロジェクトへ、この XML を取り込んで変換したもの。
// KeepDone が 0 のとき（最初の 1 回）だけ値を書く。再起動の後は書かないので、残った値だけが見える。
import { writeProject } from '../st-import-xml.mjs';

const globals = [
  { name: 'G_CONST', constant: true, vars: [['BIG', 'DINT', '70000'], ['RATE', 'REAL', '1.5']] },
  { name: 'G_KEEP', retain: true, vars: [
    ['KeepList', 'ARRAY[0..3] OF INT', '', 'D1000'], ['KeepLong', 'DINT', '', 'D1004'], ['KeepRate', 'REAL', '', 'D1006'],
    ['KeepDone', 'INT', '', 'D1008'], ['KeepCount', 'INT', '', 'D1009'], ['KeepMark', 'WORD', '', 'W100'],
    ['KeepFlag', 'BOOL', '', 'B20'], ['KeepRelay', 'BOOL', '', 'L100'],
  ] },
  { name: 'G_OWN', retain: true, vars: [['OwnCount', 'INT']] },
  { name: 'G_LOSE', vars: [['LoseList', 'ARRAY[0..3] OF INT', '', 'D1200'], ['LoseCount', 'INT', '', 'D1209'], ['LoseFlag', 'BOOL', '', 'B40']] },
];
const programs = {
  P_KEEP: {
    locals: [['Pos', 'INT']],
    text: `IF KeepDone = 0 THEN
    KeepDone := 1;
    FOR Pos := 0 TO 3 DO
        KeepList[Pos] := Pos + 21;
        LoseList[Pos] := Pos + 31;
    END_FOR;
    KeepLong := BIG;
    KeepRate := RATE;
    KeepMark := 16#F00F;
    KeepFlag := TRUE;
    KeepRelay := TRUE;
    LoseFlag := TRUE;
    D1010 := 41;
    D1050 := 42;
END_IF;
KeepCount := KeepCount + 1;
OwnCount := OwnCount + 1;
LoseCount := LoseCount + 1;
D1210 := OwnCount;`,
  },
};
writeProject({ name: 'IecLatchAddress', resource: 'MAIN', struct: [], globals, programs });
