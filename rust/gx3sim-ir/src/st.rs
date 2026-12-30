//! ST program worksheets of gx3reader.trial v2. Nodes and MIL bindings use
//! the original source offsets, including distinct ranges for typed devices.
use crate::{Key, LabelShape, Plan};
use serde::{Deserialize, Deserializer};
use std::collections::{BTreeMap, BTreeSet};

pub const BODY_VERSION: &str = "st-fb-bodies-provisional-1";

#[derive(Debug, Deserialize)]
pub struct StSheet {
    pub key: Key,
    #[serde(default, deserialize_with = "present")]
    pub body: Option<StBody>,
    #[serde(default, deserialize_with = "present")]
    pub stop: Option<String>,
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    reader: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(reader).map(Some)
}

#[derive(Debug, Deserialize)]
pub struct StBody {
    pub name: String,
    pub table: String,
    pub version: String,
    pub models: StModels,
    pub statements: Vec<StNode>,
    pub operators: StOperatorBindings,
    pub calls: Option<StCallBindings>,
    pub labels: Vec<(i64, i64, String)>,
    pub members: Vec<(i64, i64, String)>,
    pub devices: Vec<(i64, i64, String)>,
    pub shapes: BTreeMap<String, LabelShape>,
    #[serde(default)]
    pub string32_labels: Vec<String>,
    #[serde(default)]
    pub string_limits: BTreeMap<String, usize>,
    /// The character offset of each source line, to name a line in an error.
    #[serde(default)]
    pub lines: Vec<i64>,
    /// An FB of the macro type: GX Works3 expands this body at each call, on the arguments themselves.
    #[serde(default)]
    pub macro_type: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StModels {
    pub operator: String,
    pub control: String,
    pub call: String,
    pub constant: String,
    pub empty: String,
    pub function: String,
}

/// An ST expression call has its own function-table bindings. Its local rows
/// are independent of the shared labels used by an FBD FUNCALL.
#[derive(Deserialize)]
struct StExpressionFunction {
    models: StModels,
    definition: StFunctionDefinition,
}

#[derive(Deserialize)]
struct StFunctionDefinition {
    pou_id: String,
    name: String,
    table: String,
    version: String,
    verification: String,
    rows: Vec<(i64, i64, i64)>,
    /// The members and the elements of the function's own structures.
    #[serde(default)]
    members: Vec<(i64, i64, String)>,
    /// The devices of the CPU that the body reads and writes.
    #[serde(default)]
    devices: Vec<(i64, i64, String)>,
    statements: Vec<StNode>,
    operators: StOperatorBindings,
    calls: Option<StCallBindings>,
    #[serde(default)]
    shapes: BTreeMap<String, LabelShape>,
    #[serde(default)]
    string_limits: BTreeMap<String, usize>,
    #[serde(default)]
    lines: Vec<i64>,
}

impl crate::fbd::StContext {
    pub fn expression_function(&self, pou: &str) -> Result<StBody, String> {
        let record = self
            .functions
            .get(pou)
            .ok_or_else(|| format!("ST function body_unavailable: {pou}"))?;
        let StExpressionFunction { models, definition } = serde_json::from_value(record.clone())
            .map_err(|e| format!("invalid ST expression function: {e}"))?;
        if definition.pou_id != pou
            || definition.version != models.function
            || definition.verification != "provisional_oracle"
            || definition.table.is_empty()
            || !definition.table.bytes().all(|c| c.is_ascii_digit())
        {
            return Err(format!("invalid ST expression function: {pou}"));
        }
        let table = definition.table;
        let labels = definition
            .rows
            .into_iter()
            .map(|(start, end, row)| (start, end, format!("_lid/{table}/{row}")))
            .collect();
        let body = StBody {
            name: definition.name,
            table,
            version: BODY_VERSION.into(),
            models,
            statements: definition.statements,
            operators: definition.operators,
            calls: definition.calls,
            labels,
            members: definition.members,
            devices: definition.devices,
            shapes: definition.shapes,
            string32_labels: Vec::new(),
            string_limits: definition.string_limits,
            lines: definition.lines,
            macro_type: false,
        };
        body.validate()?;
        Ok(body)
    }
}

pub type SourceEntry = (i64, String, i64, i64);

/// A call argument's source temporary has one writer, or an empty wire tuple.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ActualSource {
    Writer(SourceEntry),
    Empty([(); 0]),
}

#[derive(Clone, Debug, Deserialize)]
pub struct StNode {
    pub kind: String,
    pub start: i64,
    pub end: i64,
    pub value: String,
    pub children: Vec<StNode>,
}

#[derive(Debug, Deserialize)]
pub struct StOperatorBindings {
    pub status: String,
    pub operators: Vec<StOperatorBinding>,
    pub construct_operations: Vec<(i64, String, String)>,
    pub constructs: Vec<StConstructBinding>,
    pub assignments: Vec<StAssignmentBinding>,
    pub control: Option<StControlBindings>,
}

#[derive(Debug, Deserialize)]
pub struct StOperatorBinding {
    pub start: i64,
    pub end: i64,
    pub operator: String,
    pub arity: i64,
    pub status: String,
    pub reason: String,
    pub position: i64,
    pub operation: String,
    pub operand_kinds: Vec<String>,
    pub result: String,
    pub operand_types: Vec<String>,
    /// Where the operands of joined terms are read, for those that are read before a call which comes before
    /// `position`. 0 for the others.
    #[serde(default)]
    pub read_positions: Vec<i64>,
}

#[derive(Debug, Deserialize)]
pub struct StConstructBinding {
    pub statement_start: i64,
    pub statement_end: i64,
    pub role: String,
    pub start: i64,
    pub end: i64,
    pub status: String,
    pub reason: String,
    pub position: i64,
    pub operation: String,
    pub operand_kinds: Vec<String>,
    pub result: String,
    pub operand_types: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct StAssignmentBinding {
    pub start: i64,
    pub end: i64,
    pub status: String,
    pub reason: String,
    pub position: i64,
    pub operation: String,
    pub operand_types: Vec<String>,
    pub source_kind: String,
    pub condition_load: bool,
}

#[derive(Debug, Deserialize)]
pub struct StControlBindings {
    pub status: String,
    pub conditions: Vec<StConditionBinding>,
    pub transfers: Vec<StControlTransfer>,
    pub accumulator: StAccumulatorCheck,
}

#[derive(Debug, Deserialize)]
pub struct StConditionBinding {
    pub statement_start: i64,
    pub statement_end: i64,
    pub role: String,
    pub start: i64,
    pub end: i64,
    pub status: String,
    pub reason: String,
    pub marker: i64,
    pub load: i64,
    pub source_kind: String,
    pub writer: i64,
    pub operand_type: String,
}

#[derive(Debug, Deserialize)]
pub struct StControlTransfer {
    pub statement_start: i64,
    pub statement_end: i64,
    pub role: String,
    pub start: i64,
    pub end: i64,
    pub status: String,
    pub reason: String,
    pub position: i64,
    pub operation: String,
    pub operand_types: Vec<String>,
    pub source_kind: String,
}

#[derive(Debug, Deserialize)]
pub struct StAccumulatorCheck {
    pub status: String,
    pub instructions: i64,
    pub end_instructions: i64,
    pub conditional: Vec<(i64, String, String)>,
}

#[derive(Debug, Deserialize)]
pub struct StCallBindings {
    pub status: String,
    pub calls: Vec<StCallBinding>,
    pub implicit_frames: Vec<(i64, String)>,
    pub temporaries: Option<StTempFlow>,
    pub implicit_calls: Vec<StImplicitCall>,
}

#[derive(Debug, Deserialize)]
pub struct StCallBinding {
    #[serde(default)]
    pub fb_instance: String,
    #[serde(default)]
    pub fb_type: String,
    pub start: i64,
    pub end: i64,
    pub callee: String,
    pub status: String,
    pub reason: String,
    pub callee_table: String,
    pub frame_start: i64,
    pub funcall_position: i64,
    pub frame_end: i64,
    pub arguments: Vec<StArgumentBinding>,
    pub result_reads: Vec<(i64, String)>,
    pub formal_rows: Vec<i64>,
    pub result_uses: Vec<SourceEntry>,
    pub result_types: Vec<Vec<String>>,
    pub callee_pou: String,
    pub callee_origin: String,
    pub eno_reads: Vec<(i64, String)>,
    pub eno_types: Vec<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct StImplicitCall {
    pub funcall_position: i64,
    pub start: i64,
    pub end: i64,
    pub status: String,
    pub reason: String,
    pub callee_table: String,
    pub callee: String,
    pub frame_start: i64,
    pub frame_end: i64,
    pub input_rows: Vec<i64>,
    pub result_reads: Vec<(i64, String)>,
    pub input_types: Vec<Vec<String>>,
    pub result_types: Vec<Vec<String>>,
    pub callee_pou: String,
    pub callee_origin: String,
}

#[derive(Debug, Deserialize)]
pub struct StArgumentBinding {
    pub index: i64,
    pub kind: String,
    pub formal_name_written: String,
    pub start: i64,
    pub end: i64,
    pub direction: String,
    pub formal_row: i64,
    pub formal_name: String,
    pub formal_class: String,
    pub move_position: i64,
    #[serde(default)]
    pub post_move_position: Option<i64>,
    #[serde(default)]
    pub string_capacity: Option<usize>,
    pub actual_operand: String,
    pub actual_source: ActualSource,
    pub move_types: Vec<String>,
    /// The actual is a label, or an element of an array, declared as INT. The saved type A16 does not tell.
    #[serde(default)]
    pub signed: bool,
    /// EN saved as a contact, under which the result moves to its destination too.
    #[serde(default)]
    pub gates_result: bool,
}

#[derive(Debug, Deserialize)]
pub struct StTempFlow {
    pub status: String,
    pub reason: String,
    pub values: Vec<StTempValue>,
}

#[derive(Debug, Deserialize)]
pub struct StTempValue {
    pub temporary: String,
    pub writer_position: i64,
    pub writer_operation: String,
    pub start: i64,
    pub end: i64,
    pub readers: Vec<SourceEntry>,
    pub relation: String,
}

pub(crate) fn validate_program(sheets: &[StSheet], plan: &Plan) -> Result<(), String> {
    let mut missing: BTreeSet<&Key> = plan
        .sheets
        .iter()
        .filter(|sheet| sheet.language == "ST")
        .map(|sheet| &sheet.key)
        .collect();
    for sheet in sheets {
        if !missing.remove(&sheet.key) {
            return Err(format!("unexpected or duplicate ST sheet {:?}", sheet.key));
        }
        match (&sheet.body, &sheet.stop) {
            (Some(body), None) => body
                .validate()
                .map_err(|why| format!("ST sheet {:?}: {why}", sheet.key))?,
            (None, Some(_)) => (),
            _ => return Err(format!("ST sheet {:?} needs one body or stop", sheet.key)),
        }
    }
    if let Some(key) = missing.first() {
        return Err(format!("missing ST sheet {key:?}"));
    }
    Ok(())
}

fn check_range(start: i64, end: i64) -> Result<(), String> {
    if start > end {
        return Err(format!("invalid ST source span {start}..{end}"));
    }
    Ok(())
}

impl StNode {
    fn validate(&self) -> Result<(), String> {
        check_range(self.start, self.end)?;
        self.children.iter().try_for_each(Self::validate)
    }
}

/// The one-based line of a character offset, given the offset where each line starts.
pub fn line_at(lines: &[i64], offset: i64) -> Option<usize> {
    match lines.partition_point(|start| *start <= offset) {
        0 => None,
        line => Some(line),
    }
}

impl StBody {
    /// The one-based line of a character offset, when the reader recorded the lines.
    pub fn line(&self, offset: i64) -> Option<usize> {
        line_at(&self.lines, offset)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let models = &self.models;
        if self.version != BODY_VERSION
            || models.operator != "st-operators-provisional-1"
            || models.control != "st-control-provisional-1"
            || models.call != "st-calls-provisional-1"
            || models.constant != "st-constants-provisional-1"
            || models.empty != "st-empty-provisional-1"
            || models.function != "st-user-functions-provisional-1"
        {
            return Err("unsupported ST model versions".into());
        }
        self.statements.iter().try_for_each(StNode::validate)?;
        for table in [&self.labels, &self.members, &self.devices] {
            let mut seen = BTreeSet::new();
            for (start, end, _) in table {
                check_range(*start, *end)?;
                if !seen.insert((*start, *end)) {
                    return Err(format!("duplicate ST name binding at {start}..{end}"));
                }
            }
        }
        for item in &self.operators.operators {
            check_range(item.start, item.end)?;
        }
        for item in &self.operators.assignments {
            check_range(item.start, item.end)?;
        }
        for item in &self.operators.constructs {
            check_range(item.start, item.end)?;
            check_range(item.statement_start, item.statement_end)?;
        }
        if let Some(control) = &self.operators.control {
            for item in &control.conditions {
                check_range(item.start, item.end)?;
                check_range(item.statement_start, item.statement_end)?;
            }
            for item in &control.transfers {
                check_range(item.start, item.end)?;
                check_range(item.statement_start, item.statement_end)?;
            }
        }
        if let Some(calls) = &self.calls {
            for call in &calls.calls {
                check_range(call.start, call.end)?;
                for argument in &call.arguments {
                    check_range(argument.start, argument.end)?;
                }
            }
            for call in &calls.implicit_calls {
                check_range(call.start, call.end)?;
            }
            if let Some(temps) = &calls.temporaries {
                for value in &temps.values {
                    check_range(value.start, value.end)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn body() -> Value {
        json!({
            "name": "P", "table": "", "version": BODY_VERSION,
            "models": {"operator":"st-operators-provisional-1", "control":"st-control-provisional-1",
              "call":"st-calls-provisional-1", "constant":"st-constants-provisional-1",
              "empty":"st-empty-provisional-1", "function":"st-user-functions-provisional-1"},
            "statements":[{"kind":"name","start":3,"end":6,"value":"M11","children":[]}],
            "operators":{"status":"bound","operators":[],"construct_operations":[],"constructs":[],
                         "assignments":[],"control":null}, "calls":null,
            "labels":[],"members":[],"devices":[[3,6,"M11"]],"shapes":{}
        })
    }

    #[test]
    fn checks_prepared_body_or_stop_at_each_planned_key() {
        let plan: Plan =
            serde_json::from_value(json!({"sheets":[{"key":["st","1"],"language":"ST",
            "program_position":0,"block_position":0,"program_name":"P","block_name":"ST"}],
            "not_run":[],"other_languages":{},"skipped_programs":[]}))
            .unwrap();
        let decode = |value| serde_json::from_value::<Vec<StSheet>>(value).unwrap();
        let ready = decode(json!([{"key":["st","1"],"body":body()}]));
        validate_program(&ready, &plan).unwrap();
        assert_eq!(ready[0].body.as_ref().unwrap().statements[0].value, "M11");
        let stop = json!({"key":["st","1"],"stop":"st_body_unavailable"});
        validate_program(&decode(json!([stop.clone()])), &plan).unwrap();
        assert!(validate_program(&decode(json!([stop.clone(), stop])), &plan).is_err());
        assert!(validate_program(&[], &plan).is_err());
        assert!(validate_program(
            &decode(json!([{"key":["st","1"],"body":body(),"stop":"bad"}])),
            &plan
        )
        .is_err());
    }

    #[test]
    fn checks_st_model_versions_and_source_spans() {
        let mut value = body();
        value["models"]["operator"] = json!("st-operators-provisional-2");
        assert!(serde_json::from_value::<StBody>(value)
            .unwrap()
            .validate()
            .is_err());
        let mut value = body();
        value["devices"] = json!([[3, 6, "M11"], [3, 6, "M12"]]);
        assert!(serde_json::from_value::<StBody>(value)
            .unwrap()
            .validate()
            .is_err());
        let mut value = body();
        value["statements"][0]["children"] =
            json!([{"kind":"name","start":6,"end":3,"value":"","children":[]}]);
        assert!(serde_json::from_value::<StBody>(value)
            .unwrap()
            .validate()
            .is_err());
    }
}
