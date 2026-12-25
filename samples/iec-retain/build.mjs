// 停電保持の変数を使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる（--initial latch で CPU 再起動が使える）。
// 使い方: node samples/iec-retain/build.mjs 出力.xml [プログラム名...]
// P_LOCAL と P_FB は samples/retain-local の本文と番地で、WORD を INT に替え、グローバルの FB を除いた。
// その GX3 の再起動の後の値は、GX Works3 の CPU シミュレータで確かめてある。P_TYPES は型ごとの残り方、P_DEVICE はデバイスを見る。
// 停電保持のグローバルラベル Done が 0 のとき（最初の 1 回）だけ値を書く。再起動の後は書かないので、残った値だけが見える。
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'KeepData', members: [['ID', 'INT'], ['TOTAL', 'DINT'], ['SLOT', 'ARRAY[0..3] OF INT']] };
const keepLocals = (head) => [[`${head}Word`, 'INT'], [`${head}List`, 'ARRAY[0..3] OF INT'], [`${head}Item`, 'KeepData']];
const write = (head, value) => `    ${head}Word := ${value};
    ${head}List[2] := ${value + 1};
    ${head}Item.ID := ${value + 2};`;
const functionBlocks = [
  { name: 'FB_KEEP', inputs: [['First', 'BOOL'], ['Base', 'INT']],
    outputs: ['LoseOut', 'ShowK1', 'ShowK2', 'ShowK3', 'ShowL1', 'ShowL2', 'ShowL3'].map((name) => [name, 'INT']),
    retainedOutputs: [['KeepOut', 'INT']], locals: keepLocals('Lose'), retained: keepLocals('Keep'),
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
  { name: 'FB_OUTER', inputs: [['First', 'BOOL'], ['Base', 'INT']], outputs: [['ShowK1', 'INT'], ['ShowL1', 'INT'], ['KeepOut', 'INT']],
    locals: [['Inner', 'FB_KEEP']],
    text: 'Inner(First := First, Base := Base, ShowK1 => ShowK1, ShowL1 => ShowL1, KeepOut => KeepOut);' },
];
const typed = (head) => [[`${head}Flag`, 'BOOL'], [`${head}Long`, 'DINT'], [`${head}Rate`, 'REAL'],
  [`${head}Lanes`, 'ARRAY[1..2] OF KeepData'], [`${head}Count`, 'INT']];
const globals = [
  { name: 'G_CONST', constant: true, vars: [['BIG', 'DINT', '70000'], ['BIGGER', 'DINT', '70001'], ['RATE', 'REAL', '1.5']] },
  { name: 'G_KEEP', retain: true, vars: [['Done', 'INT'], ...typed('Keep')] },
  { name: 'G_LOSE', vars: [['Now', 'BOOL'], ['Idx', 'INT'], ...typed('Lose')] },
  { name: 'G_SHOW', vars: [['Keep', 200], ['Lose', 210]].flatMap(([head, at]) => [[`Show${head}Long`, 'DINT', '', `D${at}`],
    [`Show${head}Rate`, 'REAL', '', `D${at + 2}`], [`Show${head}Total`, 'DINT', '', `D${at + 4}`]]) },
];
// 1 つの FB の値を D(at)〜D(at+7) へ
const call = (name, base, at) => `${name}(First := Now, Base := ${base}, ShowK1 => D${at}, ShowK2 => D${at + 1}, ShowK3 => D${at + 2}, ShowL1 => D${at + 3}, ShowL2 => D${at + 4}, ShowL3 => D${at + 5}, LoseOut => D${at + 6}, KeepOut => D${at + 7});`;
// 1 組の値を D(at)〜D(at+7) と M(at) へ。DINT は 70000 と 70001、REAL は 1.5
const types = (head, at) => `IF Now THEN
    ${head}Flag := TRUE;
    ${head}Long := BIG;
    ${head}Rate := RATE;
    ${head}Lanes[Idx].TOTAL := BIGGER;
    ${head}Lanes[Idx].SLOT[Idx + 1] := 41;
END_IF;
${head}Count := ${head}Count + 1;
M${at} := ${head}Flag;
Show${head}Long := ${head}Long;
Show${head}Rate := ${head}Rate;
Show${head}Total := ${head}Lanes[2].TOTAL;
D${at + 6} := ${head}Lanes[2].SLOT[3];
D${at + 7} := ${head}Count;`;
const bits = ['M500', 'L500', 'B500'];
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
  P_FB: { locals: [['Own', 'FB_KEEP'], ['Other', 'FB_KEEP'], ['Outer', 'FB_OUTER']],
    text: `${call('Own', 100, 110)}
${call('Other', 300, 120)}
Outer(First := Now, Base := 500, ShowK1 => D130, ShowL1 => D131, KeepOut => D132);` },
  P_TYPES: `Idx := 2;\n${types('Keep', 200)}\n${types('Lose', 210)}`,
  P_DEVICE: `IF Now THEN
${bits.map((b) => `    ${b} := TRUE;`).join('\n')}
    D500 := 31;
END_IF;
${bits.map((b, i) => `M${160 + i} := ${b};`).join('\n')}
D160 := D500;`,
  P_LAST: 'Done := 1;\nD99 := D99 + 1;',
};
writeProject({ name: 'IecRetain', resource: 'MAIN', struct, globals, functionBlocks, programs });
