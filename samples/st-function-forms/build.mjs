// ST の式の中で呼ぶファンクションの見本：デバイスを読み書きするファンクションと、出力引数のあるファンクション。
// node samples/st-function-forms/build.mjs <出力.xml>
// GX Works3 で取り込んで全変換し、samples/st-function-forms.gx3 にする。
// 1 件ごとに D100 を 10 に戻し、結果の 3 つと、その後の D100 を D300 から 4 語ずつ残す。D990 は進んだスキャン、D991 は SD0。
import { writeProject } from '../st-import-xml.mjs';
const int = (...n) => n.map((v) => [v, 'INT']);
const functions = [
  // D100 に足して、足した後の値を返す
  { name: 'FN_BUMP', result: 'INT', inputs: int('nAdd'), text: 'D100 := D100 + nAdd;\nFN_BUMP := D100;' },
  { name: 'FN_TWO', result: 'INT', inputs: int('nA', 'nB'), text: 'FN_TWO := nA * 100 + nB;' },
  { name: 'FN_THREE', result: 'INT', inputs: int('nA', 'nB', 'nC'), text: 'FN_THREE := nA * 100 + nB * 10 + nC;' },
  { name: 'FN_BITS', result: 'BOOL', inputs: [['vbOn', 'BOOL']], text: 'M100 := vbOn;\nD110.3 := NOT vbOn;\nD110.5 := M100;\nFN_BITS := M101 AND D110.5;' },
  { name: 'FN_DEV', result: 'DINT', inputs: int('nSeed'), locals: [['vnK', 'INT'], ['vrE', 'REAL']],
    text: ['D120:D := INT_TO_DINT(nSeed) * 100000;', 'W10 := nSeed + 1;', 'D124:E := INT_TO_REAL(nSeed) / 4.0;', 'vrE := D124:E;', 'D126 := REAL_TO_INT(vrE * 8.0);', 'K4M120 := nSeed;', 'D127 := K2M124;',
      'Z3 := nSeed;', 'D200Z3 := 77;', 'D128 := D200Z3 + Z3;', 'FOR vnK := 0 TO 3 DO', 'D130 := D130 + vnK;', 'END_FOR;', 'IF SM400 THEN', 'D131 := D131 + 1;', 'ELSE', 'D131 := -1;', 'END_IF;',
      'WHILE D132 < nSeed DO', 'D132 := D132 + 2;', 'END_WHILE;', 'CASE D126 OF', '10: D133 := 1;', '14: D133 := 2;', 'ELSE', 'D133 := 3;', 'END_CASE;', 'FN_DEV := D120:D + D128;'].join('\n') },
  // デバイスを書くファンクションを、ファンクションの中から呼ぶ
  { name: 'FN_NEST', result: 'INT', inputs: int('nA'), locals: int('nT'), text: 'nT := D100 + FN_BUMP(nA);\nFN_NEST := nT * 100 + FN_BUMP(1);' },
  { name: 'FN_OUT', result: 'INT', inputs: int('nA', 'nB'), outputs: int('nSum', 'nDiff'), text: 'nSum := nA + nB;\nnDiff := nA - nB;\nFN_OUT := nSum * 100 + nDiff;' },
  { name: 'FN_TYPES', result: 'BOOL', inputs: int('nA'), outputs: [['bO', 'BOOL'], ['wO', 'WORD'], ['vdO', 'DINT'], ['rO', 'REAL'], ['uO', 'DWORD']],
    text: 'bO := nA > 3;\nwO := INT_TO_WORD(nA);\nvdO := INT_TO_DINT(nA) * 100000;\nrO := INT_TO_REAL(nA) / 4.0;\nuO := DINT_TO_DWORD(vdO);\nFN_TYPES := NOT bO;' },
  { name: 'FN_KEEP', result: 'INT', inputs: int('nA'), outputs: int('nO'), text: 'IF nA > 0 THEN\nnO := nA;\nEND_IF;\nFN_KEEP := nA + 1;' },
  { name: 'FN_OUTDEV', result: 'INT', inputs: int('nA'), outputs: int('nO'), text: 'nO := D100;\nD100 := D100 + nA;\nFN_OUTDEV := D100;' },
  { name: 'FN_INNER', result: 'INT', inputs: int('nA'), outputs: int('nO'), locals: int('nP', 'nQ'), text: 'nO := FN_OUT(nA, 1, nP, nQ) + nP;\nFN_INNER := nP * 10 + nQ + FN_KEEP(nA, nP) + nP;' },
  { name: 'FN_TEXT', result: 'INT', inputs: int('nA'), outputs: [['sO', 'STRING[32]']], text: 'sO := INT_TO_STRING(nA);\nFN_TEXT := nA + 1;' },
  { name: 'FN_IDX', result: 'INT', inputs: int('nA'), locals: [['vaW', 'ARRAY[0..5] OF INT'], ['vnK', 'INT']], text: 'FOR vnK := 0 TO 5 DO\nvaW[vnK] := vnK * 10;\nEND_FOR;\nvaW[D100 - 9] := nA;\nD108 := D108 + 1;\nvaW[D108] := D100;\nFN_IDX := vaW[1] * 100 + vaW[D108];' },
];
const body = 'nQ := D100 + FN_OUT(nI, D100, nW, vnV) + FN_BUMP(vnV);';
const functionBlocks = ['macro', 'subroutine'].map((type) => ({ name: `FB_${type.slice(0, 3).toUpperCase()}`, type, inputs: int('nI'), outputs: int('nQ', 'nW'), locals: int('vnV'), text: body }));
// 1 件ずつ、D100 を 10 に戻してから動かす。結果は D300 から 4 語ずつ：値 3 つと、その後の D100
const cases = [
  // 呼出しと、デバイスを読む順
  ['nR := D100 + FN_BUMP(1);'], ['nR := FN_BUMP(1) + D100;'], ['nR := (D100 + 1) + FN_BUMP(1);'], ['nR := FN_BUMP(1) + (D100 + 1);'], ['nR := D100 * 100 + FN_BUMP(1);'], ['nR := FN_BUMP(1) * 100 + FN_BUMP(2);'],
  ['nR := D100 - (FN_BUMP(1) - D100 * 3);'],
  ['nR := FN_TWO(D100, FN_BUMP(1));'], ['nR := FN_TWO(FN_BUMP(1), D100);'], ['nR := FN_TWO(D100 + 1, FN_BUMP(1));'], ['nR := FN_THREE(FN_BUMP(1), D100 + 1, FN_BUMP(1));'], ['nR := FN_THREE(D100, FN_BUMP(1), D100);'],
  ['nR := MAX(D100, FN_BUMP(1));'], ['nR := MIN(D100, FN_BUMP(1));'], ['nR := LIMIT(D100, FN_BUMP(1), D100 + 3);'], ['nR := SEL(D100 = 10, 1, FN_BUMP(1));'], ['nR := SEL(D100 = 10, FN_BUMP(1), 2);'],
  ['IF (D100 = 10) AND (FN_BUMP(1) = 11) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'], ['IF (FN_BUMP(1) = 11) AND (D100 = 10) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'],
  ['IF (D100 = 10) OR (FN_BUMP(1) = 11) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'], ['IF (D100 = 99) AND (FN_BUMP(1) = 11) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'],
  ['IF D100 = FN_BUMP(1) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'],
  ['IF FN_BUMP(1) = 99 THEN', 'nR := 1;', 'ELSIF FN_BUMP(1) = 12 THEN', 'nR := 2;', 'ELSIF FN_BUMP(1) = 13 THEN', 'nR := 3;', 'END_IF;'],
  ['CASE FN_BUMP(2) OF', '10: nR := 1;', '12: nR := FN_BUMP(5);', 'END_CASE;'], ['WHILE FN_BUMP(1) < 15 DO', 'nR := nR + 1;', 'END_WHILE;'], ['REPEAT', 'nR := nR + 1;', 'UNTIL FN_BUMP(1) > 15', 'END_REPEAT;'],
  ['FOR vnI := FN_BUMP(1) TO 30 - FN_BUMP(2) DO', 'nR := nR + 1;', 'END_FOR;', 'nS := vnI;'],
  ['vaN[D100 - 10] := FN_BUMP(1);', 'nR := vaN[0];', 'nS := vaN[1];'], ['vaN[FN_BUMP(1) - 9] := D100;', 'nR := vaN[2];'], ['nR := vaN[FN_BUMP(1) - 9] + D100;'], ['nR := vaN[D100 - 10] + FN_BUMP(1);'],
  ['vbA := M100 AND FN_BITS(TRUE);', 'nR := BOOL_TO_INT(vbA);', 'nS := D110;'], ['vbA := FN_BITS(TRUE) AND M100;', 'nR := BOOL_TO_INT(vbA);', 'nS := D110;'], ['vbA := FN_BITS(FALSE) OR NOT M100;', 'nR := BOOL_TO_INT(vbA);', 'nS := D110;'],
  ['nR := FN_NEST(3);'], ['nR := D100 + FN_NEST(3) + D100;'], ['D290:D := FN_DEV(5);', 'nR := D290;', 'nS := D291;'], ['D290:D := FN_DEV(7) + D120:D;', 'nR := D290;', 'nS := D291;'],
  // 出力引数
  ['nR := FN_OUT(7, 2, nS, nT);'], ['nR := FN_OUT(7, 2, nS, nT) + 1;'], ['nR := FN_OUT(1, 2, nS, nT) + FN_OUT(3, 4, vnA, vnB);', 'nS := vnA;'], ['nR := FN_OUT(1, 2, nS, nT) + FN_OUT(3, 4, nS, nT);'],
  ['nR := nS + FN_OUT(7, 2, nS, nT);'], ['nR := FN_OUT(7, 2, nS, nT) + nS;'], ['nS := 5;', 'nR := FN_OUT(nS, 2, nS, nT) + nS;'], ['nS := 5;', 'nR := (nS + 1) + FN_OUT(7, 2, nS, nT);'], ['nR := FN_TWO(FN_OUT(7, 2, nS, nT), nS);'], ['nR := FN_TWO(nS, FN_OUT(7, 2, nS, nT));'],
  ['nR := FN_OUT(FN_OUT(7, 2, nS, nT), nS, nT, vnA);'], ['nR := FN_OUT(D100, FN_BUMP(1), nS, nT);'],
  ['IF FN_OUT(7, 2, nS, nT) > 900 THEN', 'nR := nS + 1;', 'END_IF;'], ['IF (nS = 0) AND (FN_OUT(7, 2, nS, nT) > 900) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'],
  ['WHILE FN_OUT(nR, 3, nS, nT) < 1000 DO', 'nR := nR + 1;', 'END_WHILE;'], ['CASE FN_OUT(0, 2, nS, nT) OF', '198: nR := nS;', 'END_CASE;'],
  ['nR := FN_OUT(7, 2, vaN[1], vaN[nR + 2]);', 'nS := vaN[1];', 'nT := vaN[2];'], ['vnA := 1;', 'nR := FN_OUT(2, 1, vnA, vaN[vnA]);', 'nS := vaN[1];', 'nT := vaN[3];'], ['vnA := 1;', 'nR := FN_OUT(2, 1, vnA, vaN[vnA - 1]) + vnA;', 'nS := vaN[0];', 'nT := vaN[2];'],
  ['nR := FN_OUT(7, 2, D280, D281);', 'nS := D280;', 'nT := D281;'], ['nR := FN_OUT(nA := 7, nB := 2, nSum => nS, nDiff => nT);'], ['nR := FN_OUT(nB := 7, nA := 2, nDiff => nS, nSum => nT) + 1;'],
  ['vbA := FN_TYPES(5, vbB, vwA, vdA, vrA, vuA);', 'nR := BOOL_TO_INT(vbA) * 10 + BOOL_TO_INT(vbB);', 'nS := WORD_TO_INT(vwA) * 1000 + REAL_TO_INT(vrA * 100.0);', 'D290:D := vdA + DWORD_TO_DINT(vuA);', 'nT := D290;'],
  ['IF NOT FN_TYPES(2, M102, D282, D284:D, D286:E, vuA) AND NOT M102 THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;', 'nS := D282;', 'nT := D285;'],
  ['nR := FN_OUTDEV(3, nS) + D100;'], ['nR := D100 + FN_OUTDEV(3, nS);'], ['nR := FN_OUTDEV(3, D100);'], ['nR := FN_INNER(4, nS) + nS;'], ['nR := FN_KEEP(6, nS);', 'nT := FN_KEEP(8, nS) + nS;'],
  // 左右が入れ替わる形
  ['IF ((D100 = 10) AND (FN_BUMP(1) = 11)) AND (D100 = 11) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'], ['IF (D100 = 10) XOR (FN_BUMP(1) = 11) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'],
  ['IF (D100 = 10) AND (FN_OUT(7, 2, nS, nT) > 900) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'], ['IF (nS = 0) AND (FN_OUT(1, 2, nS, nT) = 299) AND (nS = 3) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'],
  ['IF (nS + 1 = 1) OR (FN_OUT(7, 2, nS, nT) = 1) THEN', 'nR := 1;', 'ELSE', 'nR := 2;', 'END_IF;'], ['vbA := (D100 > 10) AND NOT (FN_BUMP(1) = 12);', 'nR := BOOL_TO_INT(vbA);'],
  ['nR := (D100 + FN_BUMP(1)) * (D100 - FN_BUMP(2) * 2);'], ['nR := -FN_BUMP(1) + D100 / FN_BUMP(2) + D100 MOD 7;'], ['WHILE (D100 < 15) AND (FN_BUMP(1) > 0) DO', 'nR := nR + 1;', 'END_WHILE;'],
  // 文字列の出力、出力の省略、添字、FB の中
  ['nR := FN_TEXT(1234, vsA) + 1;', 'nS := STRING_TO_INT(vsA);'], ['nR := FN_OUT(nA := 7, nB := 2, nDiff => nS) + 1;'], ['nR := FN_IDX(2);', 'nS := FN_IDX(D100) + D100;'],
  ['fbM(nI := 3, nQ => nR, nW => nS);', 'nT := fbM.nQ;'], ['fbS(nI := 4, nQ => nR, nW => nS);', 'nT := fbS.nQ;'], ['fbS(nI := FN_BUMP(2), nQ => nR, nW => nS);', 'nT := D100 + FN_BUMP(1);'],
];
const text = ['IF NOT vbI THEN', 'vbI := TRUE;', 'M101 := TRUE;'];
cases.forEach((lines, k) => { const at = 300 + 4 * k; text.push(`nR := 0; nS := 0; nT := 0; D100 := 10; D108 := 1; M100 := FALSE; vaN[0] := 1; vaN[1] := 2; vaN[2] := 3; vaN[3] := 4;`, ...lines, `D${at} := nR; D${at + 1} := nS; D${at + 2} := nT; D${at + 3} := D100;`); });
text.push('D991 := SD0;', 'END_IF;', 'D990 := D990 + 1;');
writeProject({ name: 'Capture21', resource: 'MAIN', struct: [], functions, functionBlocks,
  programs: { P21: { locals: [['vbI', 'BOOL'], ...int('nR', 'nS', 'nT', 'vnI', 'vnA', 'vnB'), ['vaN', 'ARRAY[0..3] OF INT'], ['vbA', 'BOOL'], ['vbB', 'BOOL'], ['vwA', 'WORD'], ['vdA', 'DINT'], ['vrA', 'REAL'], ['vuA', 'DWORD'], ['vsA', 'STRING[32]'], ['fbM', 'FB_MAC'], ['fbS', 'FB_SUB']], text: text.join('\n') } } });
