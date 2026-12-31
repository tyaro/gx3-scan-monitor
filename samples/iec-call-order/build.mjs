// ST の式の中で呼ぶ関数が、同じ式で読むデバイスや変数を書き換えるときの IEC 61131-10 XML を作る。
// 使い方: node samples/iec-call-order/build.mjs 出力.xml
// 1 件ごとに D100 を 10 に戻し、結果の 3 つと、その後の D100 を D300 から 4 語ずつ残す（cases.mjs）。
import { writeProject } from '../st-import-xml.mjs';
import { cases } from './cases.mjs';

const int = (...names) => names.map((name) => [name, 'INT']);
const reset = 'nR := 0; nS := 0; nT := 0; D100 := 10; M100 := FALSE; M101 := TRUE; vaN[0] := 1; vaN[1] := 2; vaN[2] := 3; vaN[3] := 4;';
writeProject({
  name: 'IecCallOrder', resource: 'MAIN', struct: [], functionBlocks: [],
  functions: [
    { name: 'FN_BUMP', result: 'INT', inputs: int('nAdd'), text: 'D100 := D100 + nAdd;\nFN_BUMP := D100;' },
    { name: 'FN_TWO', result: 'INT', inputs: int('nA', 'nB'), text: 'FN_TWO := nA * 100 + nB;' },
    { name: 'FN_THREE', result: 'INT', inputs: int('nA', 'nB', 'nC'), text: 'FN_THREE := nA * 100 + nB * 10 + nC;' },
    { name: 'FN_BITS', result: 'BOOL', inputs: [['vbOn', 'BOOL']], text: 'M100 := vbOn;\nD110.3 := NOT vbOn;\nD110.5 := M100;\nFN_BITS := M101 AND D110.5;' },
    { name: 'FN_NEST', result: 'INT', inputs: int('nA'), locals: int('nT'), text: 'nT := D100 + FN_BUMP(nA);\nFN_NEST := nT * 100 + FN_BUMP(1);' },
    { name: 'FN_OUT', result: 'INT', inputs: int('nA', 'nB'), outputs: int('nSum', 'nDiff'), text: 'nSum := nA + nB;\nnDiff := nA - nB;\nFN_OUT := nSum * 100 + nDiff;' },
    { name: 'FN_KEEP', result: 'INT', inputs: int('nA'), outputs: int('nO'), text: 'IF nA > 0 THEN\nnO := nA;\nEND_IF;\nFN_KEEP := nA + 1;' },
    { name: 'FN_OUTDEV', result: 'INT', inputs: int('nA'), outputs: int('nO'), text: 'nO := D100;\nD100 := D100 + nA;\nFN_OUTDEV := D100;' },
    { name: 'FN_INNER', result: 'INT', inputs: int('nA'), outputs: int('nO'), locals: int('nP', 'nQ'),
      text: 'nO := FN_OUT(nA := nA, nB := 1, nSum => nP, nDiff => nQ) + nP;\nFN_INNER := nP * 10 + nQ + FN_KEEP(nA := nA, nO => nP) + nP;' },
  ],
  programs: { P: {
    locals: [...int('nR', 'nS', 'nT', 'vnA', 'vnB'), ['vaN', 'ARRAY[0..3] OF INT'], ['vbA', 'BOOL']],
    text: cases.map(({ text, first }) => `${reset}\n${text}\nD${first} := nR; D${first + 1} := nS; D${first + 2} := nT; D${first + 3} := D100;`).join('\n'),
  } },
});
