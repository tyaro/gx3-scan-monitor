// 定周期とイベントのプログラムを含む IEC 61131-10 XML を作る。周期と起動の条件は XML に無いので、同じフォルダーの settings.json を一緒に渡す。
// 使い方: node samples/iec-periodic/build.mjs 出力.xml [プログラム名...]
// M10 で割込みを許可（EI）、M11 で禁止（DI）する。許可するまで、定周期の FAST・SLOW は動かない。
// 1 つのプログラムファイルに、同じ名前のプログラムを 1 つずつ置く。数は 30000 で止める（一周しないように）。
import { writeProject } from '../st-import-xml.mjs';

const count = (device) => `IF ${device} < 30000 THEN\n    ${device} := ${device} + 1;\nEND_IF;`;
const file = (name, execution, text) => [name, { file: name, execution, text }];
const programs = {
  MAIN: `${count('D200')}\nEI(M10);\nDI(M11);`,
  ...Object.fromEntries([
    file('FAST', 'fixedScan', count('D100')),
    // 同じ時刻なら、先に書いた FAST が先に動く
    file('SLOW', 'fixedScan', `${count('D110')}\nD111 := D100;`),
    file('ON_M50', 'event', count('D120')),
    file('ON_WORD', 'event', count('D130')),
    // 動いたときのスキャンの数を写す
    file('EVERY_1S', 'event', `${count('D140')}\nD141 := D200;`),
    // イベントは書いた順の自分の番で動くので、同じスキャンの後ろから見える
    file('LATER', 'scan', 'D98 := D120;'),
  ]),
};
writeProject({ name: 'IecPeriodic', resource: 'MAIN', struct: [], functionBlocks: [], programs });
