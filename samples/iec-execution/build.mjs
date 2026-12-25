// 初期実行・待機のプログラムを含む IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-execution/build.mjs 出力.xml [プログラム名...]
// 初期実行の FIRST は、スキャン実行の MAIN より後ろに置いてある。Order は、動いた順に 1 ずつ増える。
// 最初に動いたときの値を写しておくので、何スキャン後に読んでも同じになる（D99・D100・D110・D200 だけは回数）。
import { writeProject } from '../st-import-xml.mjs';

const globals = [{ name: 'G_WORK', vars: [['Order', 'INT']] }];
const count = (device) => `${device} := ${device} + 1;`;
// 動いた順を D(at+1)、そのときの SM402・SM403 を M(at)・M(at+1) へ
const note = (at) => `Order := Order + 1;\nD${at + 1} := Order;\nM${at} := SM402;\nM${at + 1} := SM403;`;
// SM402 が ON、SM403 が OFF のスキャンを数える
const pulses = (at) => `IF SM402 THEN\n    ${count(`D${at}`)}\nEND_IF;\nIF NOT SM403 THEN\n    ${count(`D${at + 1}`)}\nEND_IF;`;
const programs = {
  SCAN_A: `${count('D200')}
IF D200 = 1 THEN
${note(200)}
    D202 := D100;
END_IF;
IF D200 = 2 THEN
    M202 := SM402;
    M203 := SM403;
END_IF;
${pulses(203)}`,
  SCAN_B: `IF D200 = 1 THEN
${note(210)}
END_IF;
D99 := D99 + 1;`,
  INIT_A: { file: 'FIRST', execution: 'initial', text: `${count('D100')}\n${note(100)}\nD102 := D200;\n${pulses(103)}` },
  INIT_B: { file: 'FIRST', execution: 'initial', text: `${count('D110')}\n${note(110)}` },
  WAITING: { file: 'SPARE', execution: 'standby', text: count('D300') },
};
writeProject({ name: 'IecExecution', resource: 'MAIN', struct: [], globals, functionBlocks: [], programs });
