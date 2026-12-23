// ラベル・構造体・ST のプログラムを、GX Works3 へ取り込む IEC 61131-10 XML にする。見本の build.mjs が使う。
// コマンド行は 出力.xml [書き出すプログラム名...]
import { writeFileSync } from 'node:fs';

const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
const data = (kind, body) => `<Data name="http://www.mitsubishielectric.com/xml/${kind}" handleUnknown="implementation">${body}</Data>`;
const variable = ([name, type, init, at], line, tag, order) => `<${tag} name="${name}"${order ? ` orderWithinParamSet="${line}"` : ''}><AddData>${data('VariableLineNumber', `<VariableLineNumber number="${line}"/>`)}</AddData>`
  + `<Type><TypeName>${type}</TypeName></Type>${init ? `<InitialValue><SimpleValue value="${init}"/></InitialValue>` : ''}${at ? `<Address address="${at}"/>` : ''}</${tag}>`;

const mainBody = (text) => `<MainBody><AddData>${data('BodyProperties', '<BodyProperties orderWithinBodyProperties="1" workSheetName="STSheet" executeOrder="1"/>')}</AddData><BodyContent xsi:type="ST"><ST>${esc(text)}</ST></BodyContent></MainBody>`;
const locals = (vars = [], start = 1, retain = false) => vars.length
  ? `<Vars constant="false" retain="${retain}" accessSpecifier="private">${vars.map((v, i) => variable(v, start + i, 'Variable')).join('\n')}</Vars>` : '';
// マクロ型の FB。{ name, inouts, inputs, outputs, retainedOutputs, locals, retained, text }
function functionBlock({ name, inouts = [], inputs = [], outputs = [], retainedOutputs = [], locals: own = [], retained = [], text }) {
  const ports = (tag, vars, start, retain) => vars.length
    ? `<${tag}${retain ? ' retain="true"' : ''}>${vars.map((v, i) => variable(v, start + i, 'Variable', true)).join('\n')}</${tag}>` : '';
  const first = inouts.length + inputs.length + outputs.length + retainedOutputs.length + 1;
  return `<FunctionBlock name="${name}"><AddData>${data('FbPouFile', '<FbPouFile name="FBFILE"/>')}</AddData>`
    + `<Parameters>${ports('InoutVars', inouts, 1)}${ports('InputVars', inputs, inouts.length + 1)}${ports('OutputVars', outputs, inouts.length + inputs.length + 1)}${ports('OutputVars', retainedOutputs, inouts.length + inputs.length + outputs.length + 1, true)}</Parameters>`
    + `${locals(own, first)}${locals(retained, first + own.length, true)}${mainBody(text)}</FunctionBlock>`;
}

// ファンクション。{ name, result, inputs, locals, text }
function functionPou({ name, result, inputs = [], locals: own = [], text }) {
  return `<Function name="${name}"><AddData>${data('FunPouProperties', '<FunPouProperties isEnEno="false"/>')}${data('FunPouFile', '<FunPouFile name="FUNFILE"/>')}</AddData>`
    + `<ResultType><TypeName>${result}</TypeName></ResultType>`
    + `<Parameters><InputVars>${inputs.map((v, i) => variable(v, i + 1, 'Variable', true)).join('\n')}</InputVars></Parameters>`
    + `${own.length ? `<TempVars constant="false" retain="false">${own.map((v, i) => variable(v, inputs.length + 1 + i, 'Variable')).join('\n')}</TempVars>` : ''}${mainBody(text)}</Function>`;
}

/** programs は { 名前: 本文 } か { 名前: { locals, retained, text } }。 */
export function writeProject({ name: project, resource, struct, globals, functionBlocks = [], functions = [], programs }) {
  const only = process.argv.slice(3);
  const chosen = Object.entries(programs).filter(([name]) => !only.length || only.includes(name));
  writeFileSync(process.argv[2], `<?xml version="1.0" encoding="utf-8"?>
<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" schemaVersion="1.000">
<FileHeader companyName="GX3 Simulator" productName="GX Works3" productVersion="1.130"/>
<ContentHeader name="${project}" creationDateTime="2026-12-17T00:00:00Z"/>
<Types><GlobalNamespace>${functionBlocks.length || functions.length ? `
<AddData>${functionBlocks.length ? data('FbFiles', '<FbFiles><FbFile name="FBFILE" functionBlockType="macro"/></FbFiles>') : ''}${functions.length ? data('FunFiles', '<FunFiles><FunFile name="FUNFILE"/></FunFiles>') : ''}</AddData>` : ''}
<DataTypeDecl name="${struct.name}"><UserDefinedTypeSpec xsi:type="StructTypeSpec">${struct.members.map((m, i) => variable(m, i + 1, 'Member')).join('\n')}</UserDefinedTypeSpec></DataTypeDecl>
${[...functions.map(functionPou), ...functionBlocks.map(functionBlock), ...chosen.map(([name, program]) => `<Program name="${name}">${locals(program.locals)}${locals(program.retained, (program.locals?.length ?? 0) + 1, true)}${mainBody(program.text ?? program)}</Program>`)].join('\n')}
</GlobalNamespace></Types>
<Instances><Configuration name="${project}"><Resource name="${resource}" resourceTypeName="prgFile">
<AddData>${data('ResourceExecutionType', '<ResourceExecutionType type="scan"/>')}</AddData>
${chosen.map(([name], i) => `<ProgramInstance name="${name}" typeName="pou" evaluationOrder="${i + 1}"/>`).join('\n')}
</Resource>
${globals.map((g) => `<GlobalVars constant="${!!g.constant}" retain="${!!g.retain}"><AddData>${data('GlobalVarsProperties', `<GlobalVarsProperties name="${g.name}"/>`)}</AddData>${g.vars.map((v, i) => variable(v, i + 1, 'Variable')).join('\n')}</GlobalVars>`).join('\n')}
</Configuration></Instances>
</Project>
`);
}
