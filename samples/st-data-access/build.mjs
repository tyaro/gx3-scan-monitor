// st-data-access.gx3 の中身（ラベル・構造体・ST）を、GX Works3 へ取り込む IEC 61131-10 XML にする。
// 使い方: node samples/st-data-access/build.mjs 出力.xml
import { writeFileSync } from 'node:fs';

const struct = { name: 'ItemData', members: [['ID', 'WORD'], ['FLAG', 'BOOL'], ['TOTAL', 'DINT'], ['RATE', 'REAL'],
  ['SLOT', 'ARRAY[0..3] OF INT'], ['MARK', 'ARRAY[1..4] OF WORD']] };
const globals = [
  { name: 'G_CONST', constant: true, vars: [['UPPER_C', 'INT', '200'], ['MINUS_C', 'INT', '-5'], ['BIG_C', 'DINT', '70000'],
    ['FACTOR_C', 'REAL', '1.5'], ['ENABLE_C', 'BOOL', 'TRUE'], ['PATTERN_C', 'WORD', '16#F0F0'], ['POS_C', 'INT', '3']] },
  { name: 'G_DEVICE', vars: [['LinkIn', 'ARRAY[0..7] OF INT', , 'W100'], ['LinkOut', 'ARRAY[1..8] OF WORD', , 'W200'],
    ['LinkCopy', 'ARRAY[0..7] OF INT', , 'W300'], ['DataReg', 'ARRAY[0..9] OF INT', , 'D1000'],
    ['BlockTo', 'ARRAY[0..9] OF WORD', , 'D1100'],
    ['BitReg', 'ARRAY[0..7] OF BOOL', , 'M100'], ['DintReg', 'ARRAY[0..3] OF DINT', , 'D1200'], ['RealReg', 'ARRAY[1..2] OF REAL', , 'D1300']] },
  { name: 'G_WORK', vars: [['ITEMS', 'ARRAY[0..2] OF ItemData'], ['BlockFrom', 'ARRAY[0..9] OF WORD'],
    ['WordA', 'WORD'], ['WordB', 'WORD'], ['WordC', 'WORD'], ['IntA', 'INT'], ['IntB', 'INT'], ['DintA', 'DINT'], ['RealA', 'REAL'], ['FlagA', 'BOOL'],
    ['StartValue', 'INT', '77']] },
];
const programs = {
  ST_CONST: `IntA := UPPER_C;
D0 := INT_TO_WORD(IntA);
IntA := MINUS_C;
D1 := INT_TO_WORD(IntA);
DintA := BIG_C;
D2:D := DintA;
RealA := FACTOR_C;
D4:E := RealA;
FlagA := ENABLE_C;
M10 := FlagA;
WordA := PATTERN_C;
D6 := WordA;
IntA := UPPER_C + 1;
D7 := INT_TO_WORD(IntA);
IF IntA > UPPER_C THEN
    D8 := 1;
END_IF;
DataReg[POS_C] := 33;`,
  ST_ALIAS: `FOR IntA := 0 TO 7 DO
    LinkCopy[IntA] := LinkIn[IntA];
    LinkOut[IntA + 1] := INT_TO_WORD(LinkIn[IntA]);
END_FOR;
LinkIn[2] := 22;
D10 := LinkOut[3];
BitReg[2] := TRUE;
IntB := 5;
BitReg[IntB] := TRUE;
M120 := BitReg[IntB];
DintReg[1] := 70000;
DintReg[IntB - 3] := DintReg[1] + 1;
RealReg[2] := 2.5;
D11 := INT_TO_WORD(StartValue);`,
  ST_MEMBER: `IntA := 2;
ITEMS[1].ID := 11;
ITEMS[IntA].ID := 12;
ITEMS[IntA - 2].ID := 10;
ITEMS[1].FLAG := TRUE;
ITEMS[IntA].TOTAL := 70000;
ITEMS[IntA].RATE := 2.5;
ITEMS[1].SLOT[2] := 102;
ITEMS[IntA].SLOT[1] := 201;
IntB := 3;
ITEMS[1].SLOT[IntB] := 103;
ITEMS[IntA].SLOT[IntB] := 203;
ITEMS[IntA - 1].SLOT[IntB - 3] := 100;
ITEMS[IntA].MARK[4] := 16#8004;
D20 := ITEMS[0].ID;
D21 := ITEMS[1].ID;
D22 := ITEMS[IntA].ID;
M20 := ITEMS[1].FLAG;
D24:D := ITEMS[IntA].TOTAL;
D26:E := ITEMS[IntA].RATE;
D28 := INT_TO_WORD(ITEMS[1].SLOT[2]);
D29 := INT_TO_WORD(ITEMS[IntA].SLOT[1]);
D30 := INT_TO_WORD(ITEMS[1].SLOT[IntB]);
D31 := INT_TO_WORD(ITEMS[IntA].SLOT[IntB]);
D32 := INT_TO_WORD(ITEMS[IntA - 1].SLOT[IntB - 3]);
D33 := ITEMS[IntA].MARK[4];
IF ITEMS[IntA].SLOT[IntB] > 200 THEN
    D34 := 1;
END_IF;
IF ITEMS[1].FLAG THEN
    D35 := 1;
END_IF;
D36 := INT_TO_WORD(ITEMS[IntA].SLOT[IntB] + ITEMS[1].SLOT[2]);
ITEMS[1].ID.3 := FALSE;
M21 := ITEMS[IntA].ID.2;`,
  ST_UWORD: `WordA := 16#FFFE;
WordB := 3;
WordC := WordA + WordB;
D40 := WordC;
WordC := WordB - WordA;
D41 := WordC;
WordC := WordA * WordB;
D42 := WordC;
WordC := WordA / WordB;
D43 := WordC;
WordC := WordA MOD WordB;
D44 := WordC;
M40 := WordA > WordB;
M41 := WordA < WordB;
M42 := WordA >= WordB;
M43 := WordA <= WordB;
M44 := WordA = WordB;
M45 := WordA <> WordB;
IF WordA > WordB THEN
    D45 := 1;
END_IF;
IF WordA <> WordB THEN
    D46 := 1;
END_IF;
IF (WordA >= WordB) AND (WordB < WordA) THEN
    D47 := 1;
END_IF;
D48 := WordA + 5;
D49 := (WordA - WordB) / 2;`,
  ST_WLOGIC: `WordA := 16#F0F3;
WordB := 16#3C05;
WordC := WordA AND WordB;
D50 := WordC;
WordC := WordA OR WordB;
D51 := WordC;
WordC := WordA XOR WordB;
D52 := WordC;
WordC := NOT WordA;
D53 := WordC;
WordC := (WordA AND 16#00FF) OR (WordB AND 16#FF00);
D54 := WordC;
IF (WordA AND 16#0001) <> 0 THEN
    D55 := 1;
END_IF;
D56 := NOT (WordA OR WordB);
M50 := FlagA XOR M51;`,
  ST_ELEMBIT: `IntB := 4;
BlockFrom[2] := 0;
BlockFrom[2].0 := TRUE;
BlockFrom[2].F := TRUE;
D60 := BlockFrom[2];
BlockFrom[IntB] := 16#0100;
BlockFrom[IntB].1 := TRUE;
D61 := BlockFrom[IntB];
M60 := BlockFrom[2].F;
M61 := BlockFrom[IntB].8;
IF BlockFrom[IntB + 0].1 THEN
    D62 := 1;
END_IF;
LinkIn[7].4 := TRUE;
M62 := LinkIn[7].4;`,
  ST_BLOCK: `FOR IntA := 0 TO 9 DO
    BlockFrom[IntA] := INT_TO_WORD(IntA + 500);
END_FOR;
BMOV(TRUE, BlockFrom[0], 10, BlockTo[0]);
BMOV(TRUE, D1100, 4, D1120);
IntA := 2;
IntB := 3;
BMOV(TRUE, BlockFrom[IntA], IntB, BlockTo[IntA + 4]);
BMOV(M70, BlockFrom[0], 2, D1130);
BMOV(TRUE, LinkIn[2], 2, D1140);
FMOV(TRUE, 7, 3, D1150);`,
};
const only = process.argv.slice(3);
const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
const data = (kind, body) => `<Data name="http://www.mitsubishielectric.com/xml/${kind}" handleUnknown="implementation">${body}</Data>`;
const variable = ([name, type, init, at], line, tag) => `<${tag} name="${name}"><AddData>${data('VariableLineNumber', `<VariableLineNumber number="${line}"/>`)}</AddData>`
  + `<Type><TypeName>${type}</TypeName></Type>${init ? `<InitialValue><SimpleValue value="${init}"/></InitialValue>` : ''}${at ? `<Address address="${at}"/>` : ''}</${tag}>`;
const chosen = Object.entries(programs).filter(([name]) => !only.length || only.includes(name));

writeFileSync(process.argv[2], `<?xml version="1.0" encoding="utf-8"?>
<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" schemaVersion="1.000">
<FileHeader companyName="GX3 Simulator" productName="GX Works3" productVersion="1.130"/>
<ContentHeader name="StDataAccess" creationDateTime="2026-12-17T00:00:00Z"/>
<Types><GlobalNamespace>
<DataTypeDecl name="${struct.name}"><UserDefinedTypeSpec xsi:type="StructTypeSpec">${struct.members.map((m, i) => variable(m, i + 1, 'Member')).join('\n')}</UserDefinedTypeSpec></DataTypeDecl>
${chosen.map(([name, text]) => `<Program name="${name}"><MainBody><AddData>${data('BodyProperties', '<BodyProperties orderWithinBodyProperties="1" workSheetName="STSheet" executeOrder="1"/>')}</AddData><BodyContent xsi:type="ST"><ST>${esc(text)}</ST></BodyContent></MainBody></Program>`).join('\n')}
</GlobalNamespace></Types>
<Instances><Configuration name="StDataAccess"><Resource name="ST_DATA" resourceTypeName="prgFile">
<AddData>${data('ResourceExecutionType', '<ResourceExecutionType type="scan"/>')}</AddData>
${chosen.map(([name], i) => `<ProgramInstance name="${name}" typeName="pou" evaluationOrder="${i + 1}"/>`).join('\n')}
</Resource>
${globals.map((g) => `<GlobalVars constant="${!!g.constant}" retain="false"><AddData>${data('GlobalVarsProperties', `<GlobalVarsProperties name="${g.name}"/>`)}</AddData>${g.vars.map((v, i) => variable(v, i + 1, 'Variable')).join('\n')}</GlobalVars>`).join('\n')}
</Configuration></Instances>
</Project>
`);
