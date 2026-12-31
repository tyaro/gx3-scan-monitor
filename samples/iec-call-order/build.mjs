// ST の式の中で呼ぶ関数が、同じ式で読むデバイスや変数を書き換えるときの IEC 61131-10 XML を作る。
// 使い方: node samples/iec-call-order/build.mjs 出力.xml
// 1 件ごとに D100 を 10 に戻し、結果の 3 つと、その後の D100 を D300 から 4 語ずつ残す（cases.mjs の cases）。
// operands は D600 から、nR・nS・D100・gaN[1] を残す。FN_ALL などは、式が読む要素・メンバー・ビットを番地で書き換える。
import { writeProject } from '../st-import-xml.mjs';
import { cases, operands } from './cases.mjs';

const int = (...names) => names.map((name) => [name, 'INT']);
const reset = 'nR := 0; nS := 0; nT := 0; D100 := 10; M100 := FALSE; M101 := TRUE; vaN[0] := 1; vaN[1] := 2; vaN[2] := 3; vaN[3] := 4;';
const resetOperands = 'nR := 0; nS := 0; nI := 1; D100 := 10; D101 := 500; M100 := FALSE; M101 := TRUE; M102 := FALSE; D110 := 0; gaN[0] := 5; gaN[1] := 10; gaN[2] := 20; gaN[3] := 30; gsP.PX := 10; gsP.PY := 20; gnI := 1; Z1 := 10;';
const pair = { inputs: int('nA', 'nB'), outputs: int('nO'), text: 'nO := nA * 100 + nB;' };
writeProject({
  name: 'IecCallOrder', resource: 'MAIN',
  struct: [{ name: 'SPOT', members: int('PX', 'PY') }],
  globals: [{ name: 'G_ORDER', vars: [['gaN', 'ARRAY[0..3] OF INT', '', 'D120'], ['gsP', 'SPOT', '', { PX: 'D130', PY: 'D131' }], ['gnI', 'INT', '', 'D150']] }],
  functionBlocks: [{ name: 'FB_OM', type: 'macro', ...pair }, { name: 'FB_OS', type: 'subroutine', ...pair }],
  functions: [
    { name: 'FN_BUMP', result: 'INT', inputs: int('nAdd'), text: 'D100 := D100 + nAdd;\nFN_BUMP := D100;' },
    { name: 'FN_TWO', result: 'INT', inputs: int('nA', 'nB'), text: 'FN_TWO := nA * 100 + nB;' },
    { name: 'FN_THREE', result: 'INT', inputs: int('nA', 'nB', 'nC'), text: 'FN_THREE := nA * 100 + nB * 10 + nC;' },
    { name: 'FN_BITS', result: 'BOOL', inputs: [['vbOn', 'BOOL']], text: 'M100 := vbOn;\nD110.3 := NOT vbOn;\nD110.5 := M100;\nFN_BITS := M101 AND D110.5;' },
    { name: 'FN_NEST', result: 'INT', inputs: int('nA'), locals: int('nT'), text: 'nT := D100 + FN_BUMP(nA);\nFN_NEST := nT * 100 + FN_BUMP(1);' },
    { name: 'FN_OUT', result: 'INT', inputs: int('nA', 'nB'), outputs: int('nSum', 'nDiff'), text: 'nSum := nA + nB;\nnDiff := nA - nB;\nFN_OUT := nSum * 100 + nDiff;' },
    { name: 'FN_KEEP', result: 'INT', inputs: int('nA'), outputs: int('nO'), text: 'IF nA > 0 THEN\nnO := nA;\nEND_IF;\nFN_KEEP := nA + 1;' },
    { name: 'FN_OUTDEV', result: 'INT', inputs: int('nA'), outputs: int('nO'), text: 'nO := D100;\nD100 := D100 + nA;\nFN_OUTDEV := D100;' },
    { name: 'FN_OUTALL', result: 'INT', inputs: int('nA'), outputs: int('nO'), text: 'nO := D100;\nD100 := D100 + nA;\nM100 := NOT M100;\nFN_OUTALL := D100;' },
    { name: 'FN_ALL', result: 'INT', inputs: int('nAdd'), text: 'D100 := D100 + nAdd;\nD121 := D121 + nAdd;\nD130 := D130 + nAdd;\nM100 := NOT M100;\nD110.3 := NOT D110.3;\nFN_ALL := D100;' },
    { name: 'FN_FLAG', result: 'BOOL', inputs: int('nAdd'), text: 'D100 := D100 + nAdd;\nM100 := NOT M100;\nFN_FLAG := D100 = 11;' },
    { name: 'FN_ZED', result: 'INT', inputs: int('nAdd'), text: 'Z1 := Z1 + nAdd;\nFN_ZED := 7;' },
    { name: 'FN_STEP', result: 'INT', inputs: int('nAdd'), text: 'D150 := D150 + nAdd;\nFN_STEP := 7;' },
    { name: 'FN_INNER', result: 'INT', inputs: int('nA'), outputs: int('nO'), locals: int('nP', 'nQ'),
      text: 'nO := FN_OUT(nA := nA, nB := 1, nSum => nP, nDiff => nQ) + nP;\nFN_INNER := nP * 10 + nQ + FN_KEEP(nA := nA, nO => nP) + nP;' },
  ],
  programs: { P: {
    locals: [...int('nR', 'nS', 'nT', 'vnA', 'vnB'), ['vaN', 'ARRAY[0..3] OF INT'], ['vbA', 'BOOL']],
    text: cases.map(({ text, first }) => `${reset}\n${text}\nD${first} := nR; D${first + 1} := nS; D${first + 2} := nT; D${first + 3} := D100;`).join('\n'),
  }, OPERANDS: {
    locals: [...int('nR', 'nS', 'nI'), ['uOm', 'FB_OM'], ['uOs', 'FB_OS']],
    text: operands.map(({ text, first }) => `${resetOperands}\n${text}\nD${first} := nR; D${first + 1} := nS; D${first + 2} := D100; D${first + 3} := gaN[1];`).join('\n'),
  } },
});
