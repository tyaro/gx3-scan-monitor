// macro-fb-arrays.gx3 の中身。マクロ型・サブルーチン型の FB の配列・構造体の引数（本文が ST とラダー）を ST から呼ぶ形と、
// ラダーからのインスタンスの出力の読出し。P_KEEP2 は停電保持を見るためのもので、確認スクリプトは使わない。
// 使い方: node samples/macro-fb-arrays/build.mjs 出力フォルダ
// GX Works3 へ取り込む IEC 61131-10 XML（macro-fb-arrays.xml）と、ラダーの本文の CSV（取込_*.csv）を書く。
import { writeFileSync } from 'node:fs';
import { writeProject } from '../st-import-xml.mjs';
const dir = process.argv[2];
const row = 'ARRAY[0..2] OF INT';
const own = { MS: ['macro', 'ST', 200], ML: ['macro', 'LD', 220], SS: ['subroutine', 'ST', 240], SL: ['subroutine', 'LD', 260] };
const ports = { inputs: [['nTbl', row], ['sSrc', 'SPOT']], outputs: [['nCopy', row], ['sDst', 'SPOT'], ['nSee1', 'INT'], ['nSee2', 'INT'], ['nSee3', 'INT'], ['nSee4', 'INT']] };
// 本文は引数の番地も読み書きして、写しか直かを見分ける。nCopy[0]・nCopy[2]・sDst.PX は書かない
const moves = (at) => [['K99', `D${at}`], ['nTbl[0]', 'nSee1'], ['K5', 'nCopy[1]'], [`D${at + 4}`, 'nSee2'], ['K98', `D${at + 6}`], ['sSrc.PX', 'nSee3'], ['K6', 'sDst.PY'], [`D${at + 9}`, 'nSee4']];
// 本文は、取り込んだ後に CSV で入れる
const ladder = { language: 'LD', body: '' };
const st = (list) => list.map(([from, to]) => `${to} := ${from.replace(/^K/, '')};`).join('\n');
const functionBlocks = Object.entries(own).map(([key, [type, body, at]]) => ({ name: `FB_${key}`, type, ...ports, text: body === 'ST' ? st(moves(at)) : ladder }));
// 番地を直に使わないマクロ型
functionBlocks.push({ name: 'FB_PLAIN', type: 'macro', inputs: [['nTbl', row]], outputs: [['nCopy', row]], text: 'nCopy[1] := nTbl[0] + 1;' });
functionBlocks.push({ name: 'FB_GIVE', type: 'macro', inputs: [['nGiven', 'INT']], outputs: [['bOdd', 'BOOL'], ['nNext', 'INT'], ['sDst', 'SPOT'], ['Nums', row]],
  text: 'bOdd := nGiven.0;\nnNext := nGiven + 1;\nsDst.PX := nGiven + 10;\nsDst.PY := nGiven + 20;\nNums[0] := nGiven + 30;\nNums[2] := nGiven + 40;' });
const vars = Object.entries(own).flatMap(([key, [, , at]]) => [[`gTbl${key}`, row, '', `D${at}`], [`gCopy${key}`, row, '', `D${at + 3}`],
  [`gSrc${key}`, 'SPOT', '', { PX: `D${at + 6}`, PY: `D${at + 7}` }], [`gDst${key}`, 'SPOT', '', { PX: `D${at + 8}`, PY: `D${at + 9}` }]]);
vars.push(['gPlainIn', row, '', 'D280'], ['gPlainOut', row, '', 'D283']);
// 1 スキャンに同じインスタンスを 2 回呼ぶ。引数は呼出しの前に別々の 0 でない値にする。結果は 20 語ずつ
const call = (key, at, out, base) => [
  ...[1, 2, 3, 11, 12, 13, 21, 22, 31, 32].map((v, i) => `D${at + i} := ${v + base};`),
  `u${key}(nTbl := gTbl${key}, sSrc := gSrc${key}, nCopy => gCopy${key}, sDst => gDst${key}, nSee1 => D${out}, nSee2 => D${out + 1}, nSee3 => D${out + 2}, nSee4 => D${out + 3});`,
  ...Array.from({ length: 10 }, (_, i) => `D${out + 4 + i} := D${at + i};`),
  ...['nCopy[0]', 'nCopy[1]', 'nCopy[2]', 'sDst.PX', 'sDst.PY'].map((path, i) => `D${out + 14 + i} := u${key}.${path};`)].join('\n');
const programs = Object.fromEntries(Object.entries(own).map(([key, [, , at]], i) => [`P_${key}`, { locals: [[`u${key}`, `FB_${key}`]], text: `${call(key, at, 300 + 40 * i, 0)}\n${call(key, at, 320 + 40 * i, 50)}` }]));
const plain = (out, base) => [...[1, 2, 3, 11, 12, 13].map((v, i) => `D${280 + i} := ${v + base};`), 'uP(nTbl := gPlainIn, nCopy => gPlainOut);',
  ...[0, 1, 2].map((i) => `D${out + i} := gPlainOut[${i}];`), ...[0, 1, 2].map((i) => `D${out + 3 + i} := uP.nCopy[${i}];`)].join('\n');
programs.P_PLAIN = { locals: [['uP', 'FB_PLAIN']], text: `${plain(460, 0)}\n${plain(470, 50)}` };
programs.P_LADDER = { locals: [['uG', 'FB_GIVE']], text: ladder };
// 停電保持。D1008〜D1031 と ZR100〜ZR115 はラッチ範囲、D1220 は範囲の外。最初の 1 回だけ書く
programs.P_KEEP2 = { text: `IF nDone2 = 0 THEN
nDone2 := 1;
sKeep.PX := 51;
sKeep.PY := 52;
sKeeps[1].PX := 53;
sKeeps[1].PY := 54;
nKeepZr[0] := 55;
nKeepZr[1] := 56;
sKeepZr.PX := 57;
sKeepZr.PY := 58;
ZR130 := 59;
sLose.PX := 61;
sLose.PY := 62;
END_IF;
nCount2 := nCount2 + 1;` };
const globals = [{ name: 'G_ARGS', vars }, { name: 'G_KEEP2', retain: true, vars: [['sKeep', 'SPOT', '', { PX: 'D1016', PY: 'D1017' }], ['nDone2', 'INT', '', 'D1018'], ['nCount2', 'INT', '', 'D1019'],
  ['sKeeps', 'ARRAY[0..1] OF SPOT', '', { array: { wordAddress: 'D1020', wordOffset: '2', isBitDesignation: 'false' } }],
  ['nKeepZr', 'ARRAY[0..1] OF INT', '', 'ZR100'], ['sKeepZr', 'SPOT', '', { PX: 'ZR102', PY: 'ZR103' }]] }, { name: 'G_LOSE2', vars: [['sLose', 'SPOT', '', { PX: 'D1220', PY: 'D1221' }]] }];
writeProject({ name: 'MacroArrays', resource: 'MAIN', struct: { name: 'SPOT', members: [['PX', 'INT'], ['PY', 'INT']] }, globals, functionBlocks, programs: (process.argv[2] = `${dir}/macro-fb-arrays.xml`, process.argv.length = 3, programs) });

const csv = (name, rows) => {
  const lines = [[name], ['機種情報', 'RCPU R08ENCPU'], ['ステップ番号', '行間ステートメント', '命令', 'I/O(デバイス)', '空欄', 'PIステートメント', 'ノート']];
  let step = 0;
  for (const [op, ...args] of rows) { lines.push([`${step++}`, '', op, args[0] ?? '', '', '', '']); for (const arg of args.slice(1)) lines.push(['', '', '', arg, '', '', '']); }
  writeFileSync(`${dir}/取込_${name}.csv`, Buffer.from(`\ufeff${lines.map((l) => l.map((c) => `"${c}"`).join('\t')).join('\r\n')}\r\n`, 'utf16le'));
};
const always = (list) => [...list.flatMap((m) => [['LD', 'SM400'], ['MOV', ...m]]), ['END']];
csv('FB_ML', always(moves(own.ML[2])).slice(0, -1));
csv('FB_SL', always(moves(own.SL[2])).slice(0, -1)); // FB の本文に END は無い
// 呼出し（FB の行）は、D500 への転送の後に画面で足す。nGiven に D495、nNext に D510 を結ぶ
csv('P_LADDER', [['LD', 'SM400'], ['INC', 'D495'], ['LD', 'SM400'], ['MOV', 'uG.nNext', 'D500'], ['LD', 'SM400'], ['MOV', 'uG.nNext', 'D501'], ['LD', 'SM400'], ['MOV', 'uG.sDst.PY', 'D502'],
  ['LD', 'SM400'], ['MOV', 'uG.Nums[2]', 'D503'], ['LD', 'uG.bOdd'], ['OUT', 'M100'], ['LD', 'uG.nNext.0'], ['OUT', 'M101'], ['LD', 'SM400'], ['MOV', 'K4M100', 'D504'], ['LD', 'SM400'], ['MOV', 'D495', 'D505'], ['END']]);
