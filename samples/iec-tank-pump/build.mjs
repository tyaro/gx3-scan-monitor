// A tank level and a pump, as the PLCopen XML that is trialled: ST, LD and FBD programs, FBs and functions.
// Usage: node samples/iec-tank-pump/build.mjs <output.xml>
import { writeFileSync } from "node:fs";

const type = (name) => `<Type><TypeName>${name}</TypeName></Type>`;
let order = 0;
const pins = (tag, list) => list.length ? `<${tag}>${list.map(([name, ty]) =>
  `<Variable name="${name}" orderWithinParamSet="${++order}">${type(ty)}</Variable>`).join("")}</${tag}>` : "";
const vars = (list) => list.length ? `<Vars accessSpecifier="private">${list.map(([name, ty]) =>
  `<Variable name="${name}">${type(ty)}</Variable>`).join("")}</Vars>` : "";
const text = (st) => st.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
const pou = (tag, name, { result, inputs = [], outputs = [], locals = [], language, body }) => {
  order = 0;
  const params = tag === "Program" ? "" : `<Parameters>${pins("InputVars", inputs)}${pins("OutputVars", outputs)}</Parameters>`;
  const content = language === "ST" ? `<ST>${text(body)}</ST>` : body;
  return `<${tag} name="${name}">${result ? `<ResultType><TypeName>${result}</TypeName></ResultType>` : ""}${params}${vars(locals)}` +
    `<MainBody><BodyContent xsi:type="${language}">${content}</BodyContent></MainBody></${tag}>`;
};

const from = (...ids) => `<ConnectionPointIn>${ids.map((id) => `<Connection refConnectionPointOutId="${id}" />`).join("")}</ConnectionPointIn>`;
const out = (id) => `<ConnectionPointOut connectionPointOutId="${id}" />`;
const rail = (id) => `<LdObject xsi:type="LeftPowerRail">${out(id)}</LdObject>`;
const contact = (operand, id, inputs, negated = false) =>
  `<LdObject xsi:type="Contact" operand="${operand}"${negated ? ' negated="true"' : ""}>${from(...inputs)}${out(id)}</LdObject>`;
const coil = (operand, ...inputs) => `<LdObject xsi:type="Coil" operand="${operand}">${from(...inputs)}</LdObject>`;
const source = (operand, id) => `<FbdObject xsi:type="DataSource" identifier="${operand}">${out(id)}</FbdObject>`;
const sink = (operand, id) => `<FbdObject xsi:type="DataSink" identifier="${operand}">${from(id)}</FbdObject>`;
const block = (name, inputs, [formal, id], instance) =>
  `<FbdObject xsi:type="Block" typeName="${name}"${instance ? ` instanceName="${instance}"` : ""}>` +
  `<InputVariables>${inputs.map(([pin, at]) => `<InputVariable parameterName="${pin}">${from(at)}</InputVariable>`).join("")}</InputVariables>` +
  `<OutputVariables><OutputVariable parameterName="${formal}">${out(id)}</OutputVariable></OutputVariables></FbdObject>`;
const sheets = (tag) => (list) => list.map((body, at) => `<${tag} evaluationOrder="${at + 1}">${body.join("")}</${tag}>`).join("");
const rungs = sheets("Rung");
const networks = sheets("Network");

const pous = [
  pou("Function", "ScaleLevel", {
    result: "INT", inputs: [["Raw", "INT"]], language: "ST", body: "ScaleLevel := Raw / 4;",
  }),
  pou("FunctionBlock", "JudgeLevel", {
    inputs: [["Level", "INT"]], outputs: [["Stage", "INT"], ["Peak", "INT"]], locals: [["KeepPeak", "INT"]], language: "ST",
    body: `IF Level > 80 THEN Stage := 3; ELSIF Level >= 20 THEN Stage := 2; ELSE Stage := 1; END_IF;
IF Level > KeepPeak THEN KeepPeak := Level; END_IF;
Peak := KeepPeak;`,
  }),
  pou("FunctionBlock", "HoldDemand", {
    inputs: [["Demand", "BOOL"], ["Cut", "BOOL"]], outputs: [["Running", "BOOL"]], language: "LD",
    body: rungs([[rail(1), contact("Demand", 2, [1]), contact("Running", 3, [1]), contact("Cut", 4, [2, 3], true), coil("Running", 4)]]),
  }),
  pou("Function", "AddMargin", {
    inputs: [["InValue", "INT"]], outputs: [["OutValue", "INT"]], language: "FBD",
    body: networks([[source("InValue", 1), source("10", 2), block("ADD", [["IN1", 1], ["IN2", 2]], ["ADD", 3]), sink("OutValue", 3)]]),
  }),
  pou("Function", "DropFromPeak", {
    inputs: [["Peak", "INT"], ["Level", "INT"]], outputs: [["OutValue", "INT"]], language: "ST", body: "OutValue := Peak - Level;",
  }),
  pou("FunctionBlock", "SumUp", {
    inputs: [["InValue", "INT"]], outputs: [["OutValue", "INT"]], locals: [["Total", "INT"]], language: "FBD",
    body: networks([
      [source("Total", 1), source("InValue", 2), block("ADD", [["IN1", 1], ["IN2", 2]], ["ADD", 3]), sink("Total", 3)],
      [source("Total", 1), sink("OutValue", 1)],
    ]),
  }),
  pou("Program", "MeasureTank", {
    locals: [["Judge", "JudgeLevel"]], language: "ST",
    body: `D6100 := ScaleLevel(D6000);
Judge(Level := D6100, Stage => D6101, Peak => D6102);
M6010 := D6100 < 20;
M6011 := D6100 > 80;
M6012 := D6100 <> D6102;
M6013 := D6000 <= 100;`,
  }),
  pou("Program", "ControlPump", {
    locals: [["Hold", "HoldDemand"]], language: "LD",
    body: rungs([
      [rail(1), contact("M6000", 2, [1]), contact("M6020", 3, [1]), contact("M6001", 4, [2, 3], true), contact("M6011", 5, [4], true), coil("M6020", 5)],
      [source("M6010", 1), source("M6011", 2), block("HoldDemand", [["Demand", 1], ["Cut", 2]], ["Running", 3], "Hold"), sink("M6021", 3)],
      [rail(1), contact("M6021", 2, [1]), source("D6110", 3), source("1", 4),
        block("ADD", [["EN", 2], ["IN1", 3], ["IN2", 4]], ["ADD", 5]), sink("D6110", 5)],
    ]),
  }),
  pou("Program", "ReportTank", {
    locals: [["Tally", "SumUp"]], language: "FBD",
    body: networks([
      [source("D6100", 1), block("AddMargin", [["InValue", 1]], ["OutValue", 2]), sink("D6120", 2)],
      [source("D6102", 1), source("D6100", 2), block("DropFromPeak", [["Peak", 1], ["Level", 2]], ["OutValue", 3]), sink("D6121", 3)],
      [source("D6101", 1), block("SumUp", [["InValue", 1]], ["OutValue", 2], "Tally"), sink("D6122", 2)],
    ]),
  }),
];
const file = (name, program) => `<Resource name="${name}" resourceTypeName="prgFile"><AddData><Data name="http://www.mitsubishielectric.com/xml/ResourceExecutionType" handleUnknown="implementation"><ResourceExecutionType type="scan" /></Data></AddData><ProgramInstance name="${program}" typeName="pou" evaluationOrder="1" /></Resource>`;
const xml = `<?xml version="1.0" encoding="utf-8"?>
<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" schemaVersion="1.000">
<FileHeader companyName="GX3 Simulator" productName="GX3 Simulator" productVersion="1.000" />
<ContentHeader name="TankPump" creationDateTime="2026-12-27T00:00:00Z" />
<Types><GlobalNamespace>
${pous.join("\n")}
</GlobalNamespace></Types>
<Instances><Configuration name="TankPump">
${[["MeasureFile", "MeasureTank"], ["PumpFile", "ControlPump"], ["ReportFile", "ReportTank"]].map((own) => file(...own)).join("\n")}
</Configuration></Instances>
</Project>
`;
writeFileSync(process.argv[2], xml);
