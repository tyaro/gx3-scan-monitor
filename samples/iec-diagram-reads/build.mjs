// LD・FBD の本文から、FB のインスタンスの出力を読む IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-diagram-reads/build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const from = (id) => `<ConnectionPointIn><Connection refConnectionPointOutId="${id}"/></ConnectionPointIn>`;
const out = (id) => `<ConnectionPointOut connectionPointOutId="${id}"/>`;
const source = (name, id) => `<FbdObject xsi:type="DataSource" identifier="${name}">${out(id)}</FbdObject>`;
const sink = (name, id) => `<FbdObject xsi:type="DataSink" identifier="${name}">${from(id)}</FbdObject>`;
const block = (type, instance, inputs, outputs = {}) => `<FbdObject xsi:type="Block" typeName="${type}" instanceName="${instance}">`
  + `<InputVariables>${Object.entries(inputs).map(([pin, id]) => `<InputVariable parameterName="${pin}">${from(id)}</InputVariable>`).join('')}</InputVariables>`
  + `<OutputVariables>${Object.entries(outputs).map(([pin, id]) => `<OutputVariable parameterName="${pin}">${out(id)}</OutputVariable>`).join('')}</OutputVariables></FbdObject>`;
const rail = `<LdObject xsi:type="LeftPowerRail">${out(90)}</LdObject>`;
const contact = (name, id) => `<LdObject xsi:type="Contact" operand="${name}">${from(90)}${out(id)}</LdObject>`;
const coil = (name, id) => `<LdObject xsi:type="Coil" operand="${name}">${from(id)}</LdObject>`;
const diagram = (language, ...groups) => ({ language, body: groups.map((parts, i) => {
  const tag = language === 'LD' ? 'Rung' : 'Network';
  return `<${tag} evaluationOrder="${i + 1}">${parts.join('')}</${tag}>`;
}).join('') });
const move = (name, to) => [source(name, 1), sink(to, 1)];

const row = 'ARRAY[0..2] OF INT';
const gives = (key, type) => ({ name: `FB_G${key}`, type,
  inputs: [['nGiven', 'INT']], outputs: [['bOdd', 'BOOL'], ['nNext', 'INT'], ['sDst', 'SPOT'], ['Nums', row]],
  text: `bOdd := nGiven.0;
nNext := nGiven + 1;
sDst.PX := nGiven + 10;
sDst.PY := nGiven + 20;
Nums[0] := nGiven + 30;
Nums[2] := nGiven + 40;` });
const reads = (unit, at) => [
  move(`${unit}.nNext`, `D${at}`), move(`${unit}.sDst.PY`, `D${at + 1}`), move(`${unit}.Nums[2]`, `D${at + 2}`), move(`${unit}.Nums[0]`, `D${at + 3}`)];

writeProject({
  name: 'IecDiagramReads',
  resource: 'MAIN',
  struct: { name: 'SPOT', members: [['PX', 'INT'], ['PY', 'INT']] },
  globals: [{ name: 'G_READS', vars: [
    ['nScan', 'INT', '', 'D100'], ['bFirst', 'BOOL'],
    ['nRow', row, '', 'D170'], ['nSeen', row, '', 'D175'], ['sSeen', 'SPOT', '', { PX: 'D180', PY: 'D181' }],
  ] }],
  functionBlocks: [
    gives('M', 'macro'), gives('S', 'subroutine'),
    { name: 'FB_COPY', type: 'subroutine', inputs: [['sSrc', 'SPOT'], ['nTbl', row]], outputs: [['sDst', 'SPOT'], ['nCopy', row]], text: `sDst := sSrc;
nCopy := nTbl;` },
    // 中の FB の出力を、LD の本文から読む
    { name: 'FB_OUTER', type: 'subroutine', inputs: [['nGiven', 'INT']], outputs: [['nBack', 'INT']], locals: [['uIn', 'FB_GS']],
      text: diagram('LD', [source('nGiven', 1), block('FB_GS', 'uIn', { nGiven: 1 })], move('uIn.nNext', 'nBack')) },
    { name: 'FB_SPOIL', type: 'subroutine', inputs: [['nGiven', 'INT']], text: `nRow[0] := nGiven;
nRow[2] := nGiven;` },
  ],
  programs: {
    P_SET: { text: `nScan := nScan + 1;
bFirst := nScan = 1;
nRow[0] := nScan;
nRow[2] := nScan + 1;` },
    P_LD: { locals: [['uM', 'FB_GM'], ['uS', 'FB_GS'], ['uHold', 'FB_GM'], ['uOut', 'FB_OUTER']], text: diagram('LD',
      // マクロ型の nNext は D111 に結ぶので、インスタンスには入らない（D110・D112 は 0 のまま）
      move('uM.nNext', 'D110'),
      [source('nScan', 1), block('FB_GM', 'uM', { nGiven: 1 }, { nNext: 2 }), sink('D111', 2)],
      [source('nScan', 1), block('FB_GS', 'uS', { nGiven: 1 })],
      [rail, contact('uM.bOdd', 1), coil('M0', 1)],
      [rail, contact('uS.nNext.0', 1), coil('M1', 1)],
      ...reads('uM', 112), ...reads('uS', 116),
      // EN が OFF になった後は、インスタンスも送り先も前の値のまま。結んだ nNext はインスタンスに入らない
      [rail, contact('bFirst', 1), source('nScan', 2), block('FB_GM', 'uHold', { EN: 1, nGiven: 2 }, { nNext: 3 }), sink('D120', 3)],
      move('uHold.nNext', 'D121'), move('uHold.sDst.PX', 'D122'),
      [source('nScan', 1), block('FB_OUTER', 'uOut', { nGiven: 1 }, { nBack: 2 }), sink('D123', 2)]) },
    P_FBD: { locals: [['uM', 'FB_GM'], ['uCopy', 'FB_COPY'], ['uSpoil', 'FB_SPOIL'], ['uLate', 'FB_COPY']], text: diagram('FBD',
      [source('nScan', 1), block('FB_GM', 'uM', { nGiven: 1 })],
      ...reads('uM', 130),
      // 構造体と配列の全体
      [source('uM.sDst', 1), source('uM.Nums', 2), block('FB_COPY', 'uCopy', { sSrc: 1, nTbl: 2 }, { sDst: 3, nCopy: 4 }), sink('sSeen', 3), sink('nSeen', 4)],
      // 配列は変数の所で読む。その後で FB_SPOIL が元の配列を書き換える
      [source('uM.sDst', 1), source('nRow', 2), source('99', 3), block('FB_SPOIL', 'uSpoil', { nGiven: 3 }), block('FB_COPY', 'uLate', { sSrc: 1, nTbl: 2 })],
      move('uLate.nCopy[0]', 'D140'), move('uLate.nCopy[2]', 'D141')) },
  },
});
