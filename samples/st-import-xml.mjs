// ラベル・構造体・ST のプログラムを、GX Works3 へ取り込む IEC 61131-10 XML にする。見本の build.mjs が使う。
// コマンド行は 出力.xml [書き出すプログラム名...]
import { writeFileSync } from 'node:fs';

const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
const data = (kind, body) => `<Data name="http://www.mitsubishielectric.com/xml/${kind}" handleUnknown="implementation">${body}</Data>`;
// 構造体の番地は { メンバー: 番地 か、中の構造体の { ... } }。構造体の配列は { array: { wordAddress, wordOffset, bitAddress, bitOffset, isBitDesignation } }
const memberAddresses = (own) => own.array ? `<Array ${Object.entries(own.array).map(([key, value]) => `${key}="${value}"`).join(' ')}/>` : Object.entries(own).map(([name, at]) => typeof at === 'string'
  ? `<Member name="${name}" address="${at}"/>` : `<Member name="${name}"><Struct>${memberAddresses(at)}</Struct></Member>`).join('');
// 変数は [名前, 型, 初期値, 番地, 外部機器からのアクセス]
const variable = ([name, type, init, at, external], line, tag, order) => `<${tag} name="${name}"${order ? ` orderWithinParamSet="${line}"` : ''}><AddData>${data('VariableLineNumber', `<VariableLineNumber number="${line}"/>`)}${external ? data('VariableExternalDeviceAccess', '<VariableExternalDeviceAccess isAccess="true"/>') : ''}${at && typeof at === 'object' ? data('VariableStructDeviceAssignment', `<VariableStructDeviceAssignment>${memberAddresses(at)}</VariableStructDeviceAssignment>`) : ''}</AddData>`
  + `<Type><TypeName>${type}</TypeName></Type>${init ? `<InitialValue><SimpleValue value="${init}"/></InitialValue>` : ''}${typeof at === 'string' && at ? `<Address address="${at}"/>` : ''}</${tag}>`;

// 本文は ST の文字列か、LD・FBD の { language, body }（body は XML の回路）
const mainBody = (text) => typeof text === 'object' ? `<MainBody><BodyContent xsi:type="${text.language}">${text.body}</BodyContent></MainBody>` : `<MainBody><AddData>${data('BodyProperties', '<BodyProperties orderWithinBodyProperties="1" workSheetName="STSheet" executeOrder="1"/>')}</AddData><BodyContent xsi:type="ST"><ST>${esc(text)}</ST></BodyContent></MainBody>`;
const locals = (vars = [], start = 1, retain = false, access = 'private', constant = false) => vars.length
  ? `<Vars constant="${constant}" retain="${retain}" accessSpecifier="${access}">${vars.map((v, i) => variable(v, start + i, 'Variable')).join('\n')}</Vars>` : '';
// FB のファイルは型ごとに分ける
const fbFile = (type) => type ? `FB_${type.slice(0, 3).toUpperCase()}` : 'FBFILE';
// FB。type（macro・subroutine）を書かなければ functionBlockType。{ name, type, inouts, inputs, outputs, retainedOutputs, locals, retained, publics, retainedPublics, constants, text }
function functionBlock({ name, type, text, ...own }) {
  let line = 1;
  const next = (key, make) => {
    const vars = own[key] ?? [];
    const start = line;
    line += vars.length;
    return vars.length ? make(vars, start) : '';
  };
  const ports = (key, tag, retain) => next(key, (vars, start) =>
    `<${tag}${retain ? ' retain="true"' : ''}>${vars.map((v, i) => variable(v, start + i, 'Variable', true)).join('\n')}</${tag}>`);
  const inner = (key, retain, access, constant) => next(key, (vars, start) => locals(vars, start, retain, access, constant));
  return `<FunctionBlock name="${name}"><AddData>${data('FbPouFile', `<FbPouFile name="${fbFile(type)}"/>`)}</AddData>`
    + `<Parameters>${ports('inouts', 'InoutVars')}${ports('inputs', 'InputVars')}${ports('outputs', 'OutputVars')}${ports('retainedOutputs', 'OutputVars', true)}</Parameters>`
    + `${inner('locals')}${inner('retained', true)}${inner('publics', false, 'public')}${inner('retainedPublics', true, 'public')}${inner('constants', false, 'private', true)}${mainBody(text)}</FunctionBlock>`;
}

// ファンクション。{ name, result, inputs, outputs, locals, text }
function functionPou({ name, result, inputs = [], outputs = [], locals: own = [], text }) {
  return `<Function name="${name}"><AddData>${data('FunPouProperties', '<FunPouProperties isEnEno="false"/>')}${data('FunPouFile', '<FunPouFile name="FUNFILE"/>')}</AddData>`
    + `<ResultType><TypeName>${result}</TypeName></ResultType>`
    + `<Parameters><InputVars>${inputs.map((v, i) => variable(v, i + 1, 'Variable', true)).join('\n')}</InputVars>${outputs.length ? `<OutputVars>${outputs.map((v, i) => variable(v, inputs.length + 1 + i, 'Variable', true)).join('\n')}</OutputVars>` : ''}</Parameters>`
    + `${own.length ? `<TempVars constant="false" retain="false">${own.map((v, i) => variable(v, inputs.length + outputs.length + 1 + i, 'Variable')).join('\n')}</TempVars>` : ''}${mainBody(text)}</Function>`;
}

/** struct は 1 つか、使う順の配列。programs は { 名前: 本文 } か { 名前: { locals, retained, constants, text } }。
 * 別のプログラムファイルに置くものには file と execution（initial・scan・fixedScan・event・standby・noExecution）も書く。省くと resource の scan。 */
export function writeProject({ name: project, resource, struct, globals = [], functionBlocks = [], functionBlockType = 'macro', functions = [], programs }) {
  const only = process.argv.slice(3);
  const chosen = Object.entries(programs).filter(([name]) => !only.length || only.includes(name));
  const files = new Map([[resource, { type: 'scan', names: [] }]]);
  for (const [name, { file = resource, execution = 'scan' }] of chosen) {
    if (!files.has(file)) files.set(file, { type: execution, names: [] });
    files.get(file).names.push(name);
  }
  writeFileSync(process.argv[2], `<?xml version="1.0" encoding="utf-8"?>
<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" schemaVersion="1.000">
<FileHeader companyName="GX3 Simulator" productName="GX Works3" productVersion="1.130"/>
<ContentHeader name="${project}" creationDateTime="2026-12-17T00:00:00Z"/>
<Types><GlobalNamespace>${functionBlocks.length || functions.length ? `
<AddData>${functionBlocks.length ? data('FbFiles', `<FbFiles>${[...new Set(functionBlocks.map(({ type }) => type))].map((type) => `<FbFile name="${fbFile(type)}" functionBlockType="${type ?? functionBlockType}"/>`).join('')}</FbFiles>`) : ''}${functions.length ? data('FunFiles', '<FunFiles><FunFile name="FUNFILE"/></FunFiles>') : ''}</AddData>` : ''}
${[struct].flat().map(({ name, members }) => `<DataTypeDecl name="${name}"><UserDefinedTypeSpec xsi:type="StructTypeSpec">${members.map((m, i) => variable(m, i + 1, 'Member')).join('\n')}</UserDefinedTypeSpec></DataTypeDecl>`).join('\n')}
${[...functions.map(functionPou), ...functionBlocks.map(functionBlock), ...chosen.map(([name, program]) => `<Program name="${name}">${locals(program.locals)}${locals(program.retained, (program.locals?.length ?? 0) + 1, true)}${locals(program.constants, (program.locals?.length ?? 0) + (program.retained?.length ?? 0) + 1, false, 'private', true)}${mainBody(program.text ?? program)}</Program>`)].join('\n')}
</GlobalNamespace></Types>
<Instances><Configuration name="${project}">${[...files].map(([file, { type, names }]) => `<Resource name="${file}" resourceTypeName="prgFile">
<AddData>${data('ResourceExecutionType', `<ResourceExecutionType type="${type}"/>`)}</AddData>
${names.map((name, i) => `<ProgramInstance name="${name}" typeName="pou" evaluationOrder="${i + 1}"/>`).join('\n')}
</Resource>`).join('\n')}
${globals.map((g) => `<GlobalVars constant="${!!g.constant}" retain="${!!g.retain}"><AddData>${data('GlobalVarsProperties', `<GlobalVarsProperties name="${g.name}"/>`)}</AddData>${g.vars.map((v, i) => variable(v, i + 1, 'Variable')).join('\n')}</GlobalVars>`).join('\n')}
</Configuration></Instances>
</Project>
`);
}
