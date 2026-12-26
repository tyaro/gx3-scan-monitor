// メンバーごとに番地を割り付けた構造体のグローバルラベルを使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-struct-addresses/build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

// メンバーの並びと番地の並びは、わざと変えてある
const struct = [
  { name: 'SPOT', members: [['PX', 'INT'], ['On', 'BOOL'], ['PY', 'INT']] },
  { name: 'UNIT', members: [['Go', 'BOOL'], ['Level', 'INT'], ['Total', 'DINT'], ['Rate', 'REAL'], ['Mask', 'WORD'],
    ['Row', 'ARRAY[1..3] OF INT'], ['Longs', 'ARRAY[0..2] OF DINT'], ['Marks', 'ARRAY[0..3] OF BOOL'], ['Inner', 'SPOT']] },
];
const globals = [
  { name: 'G_UNIT', vars: [
    ['Tank', 'UNIT', '', { Go: 'M100', Level: 'D110', Total: 'D100', Rate: 'D104', Mask: 'W1F', Row: 'D120', Longs: 'D130', Marks: 'M110', Inner: { PX: 'D141', On: 'B1F', PY: 'D140' } }],
    ['Pump', 'UNIT', '', { Go: 'M200', Level: 'D210', Total: 'D200', Rate: 'D204', Mask: 'D211', Row: 'D220', Longs: 'D230', Marks: 'M210', Inner: { PX: 'D240', On: 'M220', PY: 'D241' } }],
    ['Free', 'UNIT']] },
  { name: 'G_WORK', vars: [['Pos', 'INT', '', 'D300'], ['Passes', 'INT', '', 'D301']] },
];
const functionBlocks = [
  { name: 'FB_ADD', inouts: [['IO', 'INT']], inputs: [['Gain', 'INT']], text: 'IO := IO + Gain;' },
  { name: 'FB_SPOT', inouts: [['IO', 'SPOT']], text: 'IO.PX := IO.PX + 1;\nIO.PY := IO.PX + IO.PY;\nIO.On := NOT IO.On;' },
];
const programs = {
  // ラベルに書いてデバイスで読む、その逆
  MEMBERS: `Passes := Passes + 1;
Tank.Go := TRUE;
Tank.Level := 1234;
Tank.Total := 70000;
Tank.Rate := 1.5;
Tank.Mask := 16#00FF;
D140 := 7;
D141 := 5;
B1F := TRUE;
D310 := D110;
D311 := D100;
D312 := W1F;
D313 := Tank.Inner.PX - Tank.Inner.PY;
IF Tank.Inner.On AND M100 THEN
    D314 := 1;
END_IF;`,
  // 変数の添字、ワードのビット
  INDEXES: `FOR Pos := 1 TO 3 DO
    Tank.Row[Pos] := Pos * 10;
    Tank.Longs[Pos - 1] := Tank.Total + INT_TO_DINT(Pos);
    Tank.Marks[Pos] := Tank.Row[Pos] > 10;
END_FOR;
Tank.Mask.F := TRUE;
Pos := 2;
D315 := Tank.Row[Pos + 1] + Tank.Row[1];`,
  // 全体と一部の代入。番地の無いラベルも通る
  COPIES: `Pump := Tank;
Pump.Level := Pump.Level + 1;
Free := Pump;
Free.Inner.PX := Free.Inner.PX + 100;
Pump.Inner := Free.Inner;`,
  CALLS: {
    locals: [['Add1', 'FB_ADD'], ['Spot1', 'FB_SPOT']],
    text: `Add1(IO := Tank.Level, Gain := 1);
Pos := 1;
Add1(IO := Tank.Row[Pos + 1], Gain := 5);
Spot1(IO := Tank.Inner);`,
  },
};

writeProject({ name: 'IecStructAddresses', resource: 'MAIN', struct, globals, functionBlocks, programs });
