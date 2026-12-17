// rust/gx3sim-reader/tests/fixtures/retain-labels.gx3 の中身（ラベル・構造体・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/retain-labels/build.mjs 出力.xml
// 停電保持のラベルと、しないラベルに同じ値を入れる。M0 が ON の間だけ書くので、再起動の後に残ったかが分かる。
// ラッチ範囲は XML に書けないので、取り込んだ後に CPU パラメータのラッチ(1)へ B100〜B10F・D500〜D509・W100〜W10F を入れる。
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'KeepData', members: [['ID', 'WORD'], ['FLAG', 'BOOL'], ['TOTAL', 'DINT'], ['RATE', 'REAL'], ['SLOT', 'ARRAY[0..3] OF INT']] };
const vars = (head) => [[`${head}Word`, 'WORD'], [`${head}Flag`, 'BOOL'], [`${head}Total`, 'DINT'], [`${head}Rate`, 'REAL'],
  [`${head}List`, 'ARRAY[0..3] OF INT'], [`${head}Item`, 'KeepData'], [`${head}Items`, 'ARRAY[0..2] OF KeepData']];
const globals = [
  { name: 'G_KEEP', retain: true, vars: vars('Keep') },
  { name: 'G_LOSE', vars: [...vars('Lose'), ['Index', 'INT']] },
];
const write = (head) => `    ${head}Word := 11;
    ${head}Flag := TRUE;
    ${head}Total := 70000;
    ${head}Rate := 2.5;
    ${head}List[1] := 12;
    ${head}List[Index] := 13;
    ${head}Item.ID := 14;
    ${head}Items[1].ID := 16;
    ${head}Items[Index].ID := 17;
    ${head}Items[Index].FLAG := TRUE;
    ${head}Items[Index].TOTAL := 80000;
    ${head}Items[Index].SLOT[3] := 18;`;
const show = (head, at) => `D${at} := ${head}Word;
M${at} := ${head}Flag;
D${at + 2}:D := ${head}Total;
D${at + 4}:E := ${head}Rate;
D${at + 6} := INT_TO_WORD(${head}List[1]);
D${at + 7} := INT_TO_WORD(${head}List[Index]);
D${at + 8} := ${head}Item.ID;
D${at + 10} := ${head}Items[1].ID;
D${at + 11} := ${head}Items[Index].ID;
M${at + 1} := ${head}Items[Index].FLAG;
D${at + 12}:D := ${head}Items[Index].TOTAL;
D${at + 14} := INT_TO_WORD(${head}Items[Index].SLOT[3]);`;
const programs = {
  ST_RETAIN: `Index := 2;
IF M0 THEN
${write('Keep')}
${write('Lose')}
    D500 := 21;
    D600 := 22;
    W100 := 23;
    W200 := 24;
    B100 := TRUE;
    B200 := TRUE;
END_IF;
${show('Keep', 100)}
${show('Lose', 200)}`,
};
writeProject({ name: 'RetainLabels', resource: 'ST_RETAIN', struct, globals, programs });
