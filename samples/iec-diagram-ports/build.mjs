// LD・FBD から、配列と構造体の全体を FB の入力・出力に結ぶ IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-diagram-ports/build.mjs 出力.xml [プログラム名...]
import { writeProject } from '../st-import-xml.mjs';

const from = (id) => `<ConnectionPointIn><Connection refConnectionPointOutId="${id}"/></ConnectionPointIn>`;
const out = (id) => `<ConnectionPointOut connectionPointOutId="${id}"/>`;
const source = (name, id) => `<FbdObject xsi:type="DataSource" identifier="${name}">${out(id)}</FbdObject>`;
const sink = (name, id) => `<FbdObject xsi:type="DataSink" identifier="${name}">${from(id)}</FbdObject>`;
const block = (type, instance, inputs, outputs) => `<FbdObject xsi:type="Block" typeName="${type}" instanceName="${instance}">`
  + `<InputVariables>${Object.entries(inputs).map(([pin, id]) => `<InputVariable parameterName="${pin}">${from(id)}</InputVariable>`).join('')}</InputVariables>`
  + `<OutputVariables>${Object.entries(outputs).map(([pin, id]) => `<OutputVariable parameterName="${pin}">${out(id)}</OutputVariable>`).join('')}</OutputVariables></FbdObject>`;
const rail = `<LdObject xsi:type="LeftPowerRail">${out(90)}</LdObject>`;
const contact = (name, id) => `<LdObject xsi:type="Contact" operand="${name}">${from(90)}${out(id)}</LdObject>`;
const diagram = (language, ...groups) => ({ language, body: groups.map((parts, i) => {
  const tag = language === 'LD' ? 'Rung' : 'Network';
  return `<${tag} evaluationOrder="${i + 1}">${parts.join('')}</${tag}>`;
}).join('') });

const row = 'ARRAY[0..3] OF INT';
const ports = { inputs: [['nTbl', row], ['nPlus', 'INT']], outputs: [['nTotal', 'INT'], ['nCopy', row]] };
const table = (key, type) => ({ name: `FB_T${key}`, type, ...ports, text: `nTotal := nTbl[0] + nTbl[3] + nPlus;
nCopy[0] := nTbl[1];
nCopy[3] := nTbl[2] + nPlus;` });
const call = (type, instance, plus, total, copy) => [source('nSrc', 1), source(plus, 2),
  block(type, instance, { nTbl: 1, nPlus: 2 }, { nTotal: 3, nCopy: 4 }), sink(total, 3), sink(copy, 4)];

writeProject({
  name: 'IecDiagramPorts',
  resource: 'MAIN',
  struct: { name: 'SPOT', members: [['PX', 'INT'], ['PY', 'INT']] },
  globals: [{ name: 'G_ROWS', vars: [
    ['nSrc', row, '', 'D100'], ['nLd', row, '', 'D110'], ['nFbd', row, '', 'D120'], ['nFbdS', row, '', 'D130'], ['nNext', row, '', 'D140'],
    ['nOff', row, '', 'D150'], ['nBoxLd', row, '', 'D160'], ['nBoxSt', row, '', 'D170'],
    ['sFrom', 'ARRAY[0..1] OF SPOT'], ['sInto', 'SPOT', '', { PX: 'D180', PY: 'D181' }],
    ['bNever', 'BOOL'],
  ] }],
  functionBlocks: [
    table('M', 'macro'), table('S', 'subroutine'),
    { name: 'FB_SPOT', type: 'subroutine', inputs: [['sSrc', 'SPOT']], outputs: [['sDst', 'SPOT']], text: `sDst.PX := sSrc.PY;
sDst.PY := sSrc.PX + 1;` },
    // 本文も LD
    { name: 'FB_BOX', type: 'subroutine', inputs: [['nTbl', row]], outputs: [['nCopy', row]],
      text: diagram('LD', [source('nTbl[3]', 1), sink('nCopy[0]', 1)], [source('nTbl[0]', 1), sink('nCopy[3]', 1)]) },
  ],
  programs: {
    P_SET: { locals: [['uBox', 'FB_BOX']], text: `nSrc[0] := 11;
nSrc[1] := 22;
nSrc[2] := 33;
nSrc[3] := 44;
sFrom[1].PX := 5;
sFrom[1].PY := 6;
nOff[0] := 1;
nOff[1] := 2;
uBox(nTbl := nSrc, nCopy => nBoxSt);` },
    P_LD: { locals: [['uLd', 'FB_TM'], ['uOff', 'FB_TM'], ['uBox', 'FB_BOX']], text: diagram('LD',
      call('FB_TM', 'uLd', '7', 'D115', 'nLd'),
      // EN が OFF の間は、出力も書かない
      [rail, contact('bNever', 5), source('nSrc', 1), source('8', 2),
        block('FB_TM', 'uOff', { EN: 5, nTbl: 1, nPlus: 2 }, { nCopy: 4 }), sink('nOff', 4)],
      [source('nSrc', 1), block('FB_BOX', 'uBox', { nTbl: 1 }, { nCopy: 2 }), sink('nBoxLd', 2)]) },
    P_FBD: { locals: [['uFbd', 'FB_TM'], ['uFbdS', 'FB_TS'], ['uOne', 'FB_TS'], ['uTwo', 'FB_TS'], ['uSpot', 'FB_SPOT']], text: diagram('FBD',
      call('FB_TM', 'uFbd', '9', 'D125', 'nFbd'),
      call('FB_TS', 'uFbdS', '9', 'D135', 'nFbdS'),
      // 出力の配列を、次の FB の入力に直に結ぶ
      [source('nSrc', 1), source('1', 2), block('FB_TS', 'uOne', { nTbl: 1, nPlus: 2 }, { nCopy: 3 }),
        block('FB_TS', 'uTwo', { nTbl: 3, nPlus: 2 }, { nTotal: 4, nCopy: 5 }), sink('D145', 4), sink('nNext', 5)],
      [source('sFrom[1]', 1), block('FB_SPOT', 'uSpot', { sSrc: 1 }, { sDst: 2 }), sink('sInto', 2)]) },
  },
});
