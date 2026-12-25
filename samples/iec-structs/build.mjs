// 構造体（入れ子・配列を含む）を使う ST の IEC 61131-10 XML を作る。
// gx3sim でそのまま試走でき、GX Works3 にも取り込める。
// 使い方: node samples/iec-structs/build.mjs 出力.xml
import { writeProject } from '../st-import-xml.mjs';

const struct = [
  { name: 'SpotData', members: [['PX', 'INT'], ['PY', 'INT']] },
  { name: 'LaneData', members: [['ID', 'INT'], ['READY', 'BOOL'], ['TOTAL', 'DINT'], ['SPOT', 'SpotData'],
    ['SLOT', 'ARRAY[0..3] OF INT'], ['TRACK', 'ARRAY[1..2] OF SpotData']] },
];
const functionBlocks = [{
  name: 'MoveLane',
  inouts: [['Item', 'LaneData']],
  inputs: [['Amount', 'INT']],
  outputs: [['Runs', 'INT']],
  locals: [['Kept', 'ARRAY[0..1] OF SpotData']],
  text: `Item.ID := Item.ID + Amount;
Item.SPOT.PY := Item.SPOT.PY + Item.SLOT[3];
Item.READY := Item.ID > 10;
Kept[1].PX := Kept[1].PX + 1;
Runs := Kept[1].PX;`,
}];
const programs = {
  P_STRUCT: {
    locals: [['Lanes', 'ARRAY[0..2] OF LaneData'], ['Spare', 'LaneData'], ['Tick', 'INT'], ['MoveOne', 'MoveLane']],
    text: `Tick := Tick + 1;
Lanes[0].ID := Tick;
Lanes[0].SLOT[3] := Tick * 2;
Lanes[1].TRACK[2].PX := D100;
Lanes[1].TRACK[2].PY := Lanes[0].SLOT[3] - Lanes[1].TRACK[2].PX;
Lanes[0].SPOT := Lanes[1].TRACK[2];
Lanes[2] := Lanes[0];
Spare := Lanes[2];
Spare.TRACK := Lanes[1].TRACK;
MoveOne(Item := Lanes[2], Amount := 7, Runs => Lanes[1].SLOT[0]);
D10 := Lanes[0].ID;
D11 := Lanes[0].SPOT.PY;
D12 := Lanes[2].ID;
D13 := Lanes[2].SPOT.PY;
D14 := Lanes[1].SLOT[0];
D15 := Spare.ID;
D16 := Spare.TRACK[2].PY;
D17 := Spare.SPOT.PX;
M10 := Lanes[2].READY;
M11 := Spare.READY;`,
  },
};

writeProject({ name: 'IecStructs', resource: 'MAIN', struct, functionBlocks, programs });
