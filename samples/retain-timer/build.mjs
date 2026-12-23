// rust/gx3sim-reader/tests/fixtures/retain-timer.gx3 の中身（タイマ・カウンタのラベル、FB の入力と公開変数）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/retain-timer/build.mjs 出力.xml [プログラム名...]
// 停電保持のグローバルラベル Done が 0 のとき（最初の 1 回）だけ値を書く。再起動の後は書かないので、残った値だけが見える。
// FB の入力には、停電保持のクラスが無い（RCPU のラベル表で選べず、XML の retain="true" は取り込まれない）。
// CPU パラメータのラッチ範囲は、GX Works3 の既定のままにする。
import { writeProject } from '../st-import-xml.mjs';

const struct = { name: 'KeepData', members: [['ID', 'WORD']] };
const globals = [
  { name: 'G_KEEP', retain: true, vars: [['Done', 'WORD']] },
  { name: 'G_LOSE', vars: [['Now', 'BOOL']] },
];
const functionBlocks = [{
  name: 'FB_PORT', inputs: [['First', 'BOOL'], ['Base', 'WORD'], ['LastIn', 'WORD']],
  outputs: [['ShowIn', 'WORD'], ['ShowKeepPub', 'WORD'], ['ShowLosePub', 'WORD']],
  publics: [['LosePub', 'WORD']], retainedPublics: [['KeepPub', 'WORD']],
  text: `IF First THEN
    KeepPub := Base + 3;
    LosePub := Base + 4;
END_IF;
ShowIn := LastIn;
ShowKeepPub := KeepPub;
ShowLosePub := LosePub;`,
}];
const kinds = ['TIMER', 'RETENTIVETIMER', 'COUNTER', 'LTIMER', 'LRETENTIVETIMER', 'LCOUNTER'];
const out = (kind) => (kind.includes('COUNTER') ? 'OUT_C' : 'OUT_T');
const full = kinds.flatMap((kind) => [[`Keep_${kind}`, kind], [`Lose_${kind}`, kind]]);
const part = kinds.slice(0, 3).map((kind) => [`Part_${kind}`, kind]);
const programs = {
  P_FIRST: 'Now := (Done = 0);',
  // 設定値 5 まで進める。起動後の最初のスキャンで、動かす前の現在値と接点を D200〜 と M200〜 へ写す。
  P_TIMER: { locals: [['Seen', 'BOOL'], ...full.filter(([name]) => name.startsWith('Lose'))], retained: full.filter(([name]) => name.startsWith('Keep')),
    text: `IF NOT Seen THEN
${full.map(([name, kind], i) => `    D${200 + i * 2}${kind.startsWith('L') ? ':UD' : ''} := ${name}.N;\n    M${200 + i} := ${name}.S;`).join('\n')}
END_IF;
Seen := TRUE;
${full.map(([name, kind]) => `${out(kind)}(${kind.includes('COUNTER') ? 'SM412' : 'TRUE'}, ${name}, 5);`).join('\n')}` },
  // 設定値まで進まないうちに再起動する。最初のスキャンの、動かす前を D240〜、動かした後を D250〜、いつもの値を D260〜 へ写す。
  P_PART: { locals: [['Seen', 'BOOL']], retained: part,
    text: `IF NOT Seen THEN
${part.map(([name], i) => `    D${240 + i} := ${name}.N;`).join('\n')}
END_IF;
${part.map(([name, kind]) => `${out(kind)}(TRUE, ${name}, 30000);`).join('\n')}
IF NOT Seen THEN
${part.map(([name], i) => `    D${250 + i} := ${name}.N;`).join('\n')}
END_IF;
Seen := TRUE;
${part.map(([name], i) => `D${260 + i} := ${name}.N;`).join('\n')}` },
  // 値を渡すのは最初の 1 回だけ。ふだんは入力を省いて呼ぶ。
  P_PORT: { locals: [['PortA', 'FB_PORT'], ['PortB', 'FB_PORT']],
    text: `IF Now THEN
${[['PortA', 700], ['PortB', 800]].map(([name, base]) => `    ${name}(First := TRUE, Base := ${base}, LastIn := ${base + 1});`).join('\n')}
END_IF;
${[['PortA', 150], ['PortB', 155]].map(([name, at]) => `${name}(First := FALSE, ShowIn => D${at}, ShowKeepPub => D${at + 1}, ShowLosePub => D${at + 2});
D${at + 3} := ${name}.KeepPub;`).join('\n')}` },
  P_LAST: 'Done := 1;\nD99 := D99 + 1;',
};
writeProject({ name: 'RetainTimer', resource: 'ST_KEEP', struct, globals, functionBlocks, programs });
