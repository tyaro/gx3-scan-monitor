// rust/gx3sim-reader/tests/fixtures/retain-local.gx3 の中身（ラベル・構造体・FB・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/retain-local/build.mjs 出力.xml [プログラム名...]
// 停電保持のグローバルラベル Done が 0 のとき（最初の 1 回）だけ値を書く。再起動の後は書かないので、残った値だけが見える。
// FB の実体そのものを停電保持のクラスにすると、GX Works3 が変換エラーにする（0x1102102E）。
// CPU パラメータのラッチ範囲は、GX Works3 の既定のままにする。
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'KeepData', members: [['ID', 'WORD'], ['TOTAL', 'DINT'], ['SLOT', 'ARRAY[0..3] OF INT']] };
const keepLocals = (head) => [[`${head}Word`, 'WORD'], [`${head}List`, 'ARRAY[0..3] OF WORD'], [`${head}Item`, 'KeepData']];
const write = (head, value) => `    ${head}Word := ${value};
    ${head}List[2] := ${value + 1};
    ${head}Item.ID := ${value + 2};`;
const functionBlocks = [
  { name: 'FB_KEEP', inputs: [['First', 'BOOL'], ['Base', 'WORD']],
    outputs: [['LoseOut', 'WORD'], ['ShowK1', 'WORD'], ['ShowK2', 'WORD'], ['ShowK3', 'WORD'], ['ShowL1', 'WORD'], ['ShowL2', 'WORD'], ['ShowL3', 'WORD']],
    retainedOutputs: [['KeepOut', 'WORD']], locals: keepLocals('Lose'), retained: keepLocals('Keep'),
    text: `IF First THEN
    LoseOut := Base + 7;
    KeepOut := Base + 8;
    KeepWord := Base + 1;
    KeepList[2] := Base + 2;
    KeepItem.ID := Base + 3;
    LoseWord := Base + 4;
    LoseList[2] := Base + 5;
    LoseItem.ID := Base + 6;
END_IF;
ShowK1 := KeepWord;
ShowK2 := KeepList[2];
ShowK3 := KeepItem.ID;
ShowL1 := LoseWord;
ShowL2 := LoseList[2];
ShowL3 := LoseItem.ID;` },
  { name: 'FB_OUTER', inputs: [['First', 'BOOL'], ['Base', 'WORD']], outputs: [['ShowK1', 'WORD'], ['ShowL1', 'WORD'], ['KeepOut', 'WORD']],
    locals: [['Inner', 'FB_KEEP']],
    text: 'Inner(First := First, Base := Base, ShowK1 => ShowK1, ShowL1 => ShowL1, KeepOut => KeepOut);' },
];
const globals = [
  { name: 'G_KEEP', retain: true, vars: [['Done', 'WORD']] },
  { name: 'G_LOSE', vars: [['Now', 'BOOL'], ['Shared', 'FB_KEEP'], ['Same', 'WORD']] },
];
// 1 つの FB の値を D(at)〜D(at+7) へ
const call = (name, base, at) => `${name}(First := Now, Base := ${base}, ShowK1 => D${at}, ShowK2 => D${at + 1}, ShowK3 => D${at + 2}, ShowL1 => D${at + 3}, ShowL2 => D${at + 4}, ShowL3 => D${at + 5}, LoseOut => D${at + 6}, KeepOut => D${at + 7});`;
const bits = ['M500', 'L500', 'F500', 'B500', 'M8000', 'L8000'];
const words = ['D500', 'W500', 'D5000', 'W1000'];
const programs = {
  P_FIRST: 'Now := (Done = 0);',
  P_LOCAL: { locals: keepLocals('Lose'), retained: keepLocals('Keep'),
    text: `IF Now THEN
${write('Keep', 11)}
${write('Lose', 21)}
END_IF;
D100 := KeepWord;
D101 := KeepList[2];
D102 := KeepItem.ID;
D103 := LoseWord;
D104 := LoseList[2];
D105 := LoseItem.ID;` },
  P_FB: { locals: [['Own', 'FB_KEEP'], ['Outer', 'FB_OUTER']],
    text: `${call('Own', 100, 110)}
${call('Shared', 300, 120)}
Outer(First := Now, Base := 500, ShowK1 => D130, ShowL1 => D131, KeepOut => D132);` },
  P_DEVICE: `IF Now THEN
${bits.map((b) => `    ${b} := TRUE;`).join('\n')}
${words.map((w, i) => `    ${w} := ${31 + i};`).join('\n')}
END_IF;
${bits.map((b, i) => `M${160 + i} := ${b};`).join('\n')}
${words.map((w, i) => `D${160 + i} := ${w};`).join('\n')}`,
  P_LAST: 'Done := 1;\nD99 := D99 + 1;',
};
writeProject({ name: 'RetainLocal', resource: 'ST_KEEP', struct, globals, functionBlocks, programs });
