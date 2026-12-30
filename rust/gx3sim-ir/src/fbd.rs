//! The FBD section of gx3reader.trial v2. MIL positions identify frame
//! bindings and port moves inside a row. LD body references address the
//! separate LD row table. ST syntax is retained for its own consumer.
use crate::{Key, Plan, Row};
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub type Ports = Vec<(i64, String)>;
pub type PortMoves = Vec<(i64, String, usize)>;
pub type BlockKey = (i64, i64);
pub type AggregateShape = (Option<i64>, Vec<(i64, i64)>, Option<String>);

pub fn worksheet_trace_key(key: &Key) -> String {
    format!("fbd/{}/{}", key.0, key.1)
}

#[derive(Debug, Deserialize)]
pub struct FbdSection {
    pub sheets: Vec<FbdSheet>,
    pub returns: Vec<(BlockKey, String)>,
    pub functions: BTreeMap<String, FunctionBody>,
    pub fb_bodies: BTreeMap<String, FbBody>,
    pub ld_fbs: BTreeMap<String, LdFbBody>,
    pub ld_functions: BTreeMap<String, LdFunctionBody>,
    pub table_names: BTreeMap<String, String>,
    pub project_pous: Vec<String>,
    pub fb_instances: BTreeMap<String, String>,
    pub fb_languages: BTreeMap<String, Vec<String>>,
    pub ld_fb_types: Vec<String>,
    pub table_classes: BTreeMap<String, Ports>,
    pub library_fbs: BTreeMap<String, LibraryFb>,
    pub aggregates: Option<Aggregates>,
    pub st: StContext,
    pub model_versions: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct FbdSheet {
    pub key: Key,
    #[serde(flatten)]
    pub row: FbdRow,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FbdRow {
    pub entries: Vec<MilEntry>,
    pub binding: RowBinding,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum MilEntry {
    Instruction(MilInstruction),
    Annotation(MilAnnotation),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MilInstruction {
    pub position: usize,
    pub kind: String,
    pub operation: String,
    pub logic_type: String,
    pub condition: String,
    pub operands: Vec<String>,
    pub operand_types: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MilAnnotation {
    pub position: usize,
    pub annotation: String,
    pub parameters: Vec<(String, String)>,
}

impl MilEntry {
    pub fn position(&self) -> usize {
        match self {
            Self::Instruction(i) => i.position,
            Self::Annotation(a) => a.position,
        }
    }
    fn annotation(&self) -> Option<&str> {
        match self {
            Self::Annotation(a) => Some(&a.annotation),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct RowBinding {
    pub stop: Option<String>,
    pub functions: Vec<FunctionFrame>,
    pub fb_calls: Vec<FbCall>,
    pub ld_forms: Vec<LdForm>,
    #[serde(default)]
    pub inline_actions: BTreeMap<String, InlineAction>,
    #[serde(default)]
    pub trace_logic: Vec<LogicBlockTrace>,
}

/// Executable pin locations proven against the saved worksheet wiring.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LogicBlockTrace {
    pub node: u32,
    pub inputs: Vec<LogicPinRead>,
    pub result: usize,
    pub result_on_write: bool,
    pub store: usize,
    pub output: String,
    pub sinks: Vec<(usize, u32)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<CallOutput>,
    #[serde(default)]
    pub invocation: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CallOutput {
    pub pin: String,
    pub position: usize,
    pub sink: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<i64>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LogicPinRead {
    pub pin: String,
    pub position: usize,
    pub operand: usize,
    pub inverted: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InlineAction {
    pub source: String,
    pub body: Value,
}

impl InlineAction {
    pub fn decode_body(&self) -> Result<crate::st::StBody, String> {
        crate::st::StBody::deserialize(&self.body).map_err(|e| e.to_string())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct FunctionFrame {
    pub position: usize,
    pub pou_id: String,
    pub table: String,
    pub writes: Ports,
    pub reads: Ports,
    pub sources: PortMoves,
    pub targets: PortMoves,
    pub stop: Option<String>,
    pub model: Option<FunctionModel>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FunctionModel {
    pub name: String,
    pub kind: String,
    pub version: String,
    pub enable: bool,
    pub bound: bool,
    pub edge: Option<String>,
    pub inputs: Ports,
    pub outputs: Ports,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FbCall {
    pub position: usize,
    pub instance: String,
    pub kind: Option<String>,
    pub target: Option<String>,
    pub stop: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LdForm {
    pub position: usize,
    pub operation: String,
    pub model: String,
    pub version: String,
}

#[derive(Debug, Deserialize)]
pub struct FunctionBody {
    pub name: String,
    pub table: String,
    pub classes: Ports,
    pub rows: Vec<FbdRow>,
}

#[derive(Debug, Deserialize)]
pub struct FbBody {
    pub table: String,
    pub rows: Vec<FbdRow>,
}

#[derive(Debug, Deserialize)]
pub struct LdFbBody {
    pub table: String,
    pub rows: Vec<Key>,
    /// An FB of the macro type: a call from ST expands this body on the arguments themselves.
    /// An IR written before this was recorded does not say.
    #[serde(default)]
    pub macro_type: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct LdFunctionBody {
    pub table: String,
    pub name: String,
    pub version: String,
    pub rows: Vec<Key>,
}

#[derive(Debug, Deserialize)]
pub struct LibraryFb {
    pub table: String,
    pub rows: BTreeMap<String, i64>,
}

#[derive(Debug, Deserialize)]
pub struct Aggregates {
    pub declarations: BTreeMap<String, AggregateShape>,
    pub structures: BTreeMap<String, Vec<i64>>,
}

#[derive(Debug, Deserialize)]
pub struct StContext {
    pub fb_bodies: BTreeMap<String, Value>,
    pub fb_reasons: BTreeMap<String, String>,
    pub function_bodies: BTreeMap<String, Value>,
    pub function_reasons: BTreeMap<String, String>,
    pub functions: BTreeMap<String, Value>,
    /// The value of each label declared as a constant, by the name its operands use.
    #[serde(default)]
    pub constant_labels: BTreeMap<String, String>,
}

impl StContext {
    pub fn function_body(&self, pou: &str) -> Result<Option<crate::st::StBody>, String> {
        Self::body(self.function_bodies.get(pou))
    }

    pub fn fb_body(&self, name: &str) -> Result<Option<crate::st::StBody>, String> {
        Self::body(self.fb_bodies.get(name))
    }

    fn body(body: Option<&Value>) -> Result<Option<crate::st::StBody>, String> {
        let Some(body) = body else {
            return Ok(None);
        };
        let body: crate::st::StBody = serde_json::from_value(body.clone())
            .map_err(|error| format!("invalid ST body: {error}"))?;
        body.validate()?;
        Ok(Some(body))
    }
}

impl FbdSection {
    pub(crate) fn validate(&self, plan: &Plan, ld: &HashMap<&Key, &Row>) -> Result<(), String> {
        let mut versions = BTreeSet::from(["fbd-mil-provisional-1"]);
        let mut sheets = BTreeMap::new();
        for sheet in &self.sheets {
            if sheets.insert(&sheet.key, &sheet.row).is_some() {
                return Err(format!("duplicate FBD sheet {:?}", sheet.key));
            }
            self.validate_row(&sheet.row, &mut versions)
                .map_err(|e| format!("FBD {:?}: {e}", sheet.key))?;
        }
        let mut blocks = BTreeMap::<BlockKey, Vec<&FbdRow>>::new();
        for sheet in plan.sheets.iter().filter(|s| s.language == "FBD") {
            let row = sheets
                .remove(&sheet.key)
                .ok_or_else(|| format!("missing FBD sheet {:?}", sheet.key))?;
            blocks
                .entry((sheet.program_position, sheet.block_position))
                .or_default()
                .push(row);
        }
        if !sheets.is_empty() {
            return Err("extra FBD worksheet".into());
        }
        let returns = blocks
            .iter()
            .map(|(k, rows)| (*k, return_destination(rows)));
        if !returns.eq(self.returns.iter().map(|(k, s)| (*k, s.as_str()))) {
            return Err("FBD return destinations differ from worksheet MIL".into());
        }
        for (table, body) in self
            .functions
            .iter()
            .map(|(k, b)| (k, &b.rows))
            .chain(self.fb_bodies.iter().map(|(k, b)| (k, &b.rows)))
        {
            for (index, row) in body.iter().enumerate() {
                self.validate_row(row, &mut versions)
                    .map_err(|e| format!("FBD body {table} row {}: {e}", index + 1))?;
            }
        }
        if !self.ld_fbs.is_empty() {
            versions.insert("ld-fb-calls-provisional-1");
        }
        if !self
            .ld_fb_types
            .iter()
            .all(|name| self.ld_fbs.contains_key(name))
        {
            return Err("missing FBD-to-LD FB body".into());
        }
        for body in self.ld_functions.values() {
            if body.version != "ld-function-bodies-provisional-1" {
                return Err(format!("unsupported LD function version {}", body.version));
            }
            versions.insert(&body.version);
        }
        for (name, refs) in self
            .ld_fbs
            .iter()
            .map(|(k, b)| (k, &b.rows))
            .chain(self.ld_functions.iter().map(|(k, b)| (k, &b.rows)))
        {
            if refs.is_empty()
                || !refs
                    .iter()
                    .all(|key| key.0 == refs[0].0 && ld.get(key).is_some_and(|r| r.stop.is_none()))
                || refs.iter().collect::<BTreeSet<_>>().len() != refs.len()
            {
                return Err(format!("invalid LD body rows for {name}"));
            }
        }
        for record in self
            .st
            .fb_bodies
            .values()
            .chain(self.st.function_bodies.values())
        {
            versions.insert(
                record["version"]
                    .as_str()
                    .ok_or("missing ST body version")?,
            );
            st_model_versions(record, &mut versions)?;
        }
        for record in self.st.functions.values() {
            versions.insert(
                record["definition"]["version"]
                    .as_str()
                    .ok_or("missing ST function version")?,
            );
            st_model_versions(record, &mut versions)?;
        }
        if !versions
            .into_iter()
            .eq(self.model_versions.iter().map(String::as_str))
        {
            return Err("FBD model_versions differ from the bindings".into());
        }
        Ok(())
    }

    fn validate_row<'a>(
        &self,
        row: &'a FbdRow,
        versions: &mut BTreeSet<&'a str>,
    ) -> Result<(), String> {
        if !row
            .entries
            .windows(2)
            .all(|e| e[0].position() < e[1].position())
        {
            return Err("duplicate or out-of-order MIL positions".into());
        }
        let mut instructions = HashMap::new();
        for entry in &row.entries {
            if let MilEntry::Instruction(i) = entry {
                if row.binding.stop.is_none() && i.operands.len() != i.operand_types.len() {
                    return Err(format!("MIL {} operands/types differ", i.position));
                }
                instructions.insert(i.position, i);
            }
        }
        let mut bound = BTreeSet::new();
        if !row.binding.inline_actions.is_empty()
            && row
                .entries
                .iter()
                .filter(|entry| entry.annotation() == Some("@BE/INLINE"))
                .count()
                != row.binding.inline_actions.len()
        {
            return Err("incomplete inline ST bindings".into());
        }
        for (site, action) in &row.binding.inline_actions {
            let position = site
                .parse::<usize>()
                .ok()
                .filter(|&position| position > 0 && position.to_string() == *site)
                .ok_or("invalid inline ST MIL position")?;
            let index = row
                .entries
                .binary_search_by_key(&position, MilEntry::position)
                .map_err(|_| "missing inline ST MIL position")?;
            let valid = index > 0
                && matches!(&row.entries[index - 1], MilEntry::Annotation(a)
                    if a.annotation == "@FE/IST_START" && a.parameters.is_empty())
                && matches!(row.entries.get(index + 1), Some(MilEntry::Annotation(a))
                    if a.annotation == "@FE/IST_END" && a.parameters.is_empty())
                && (action.source.parse::<u64>().is_ok() || action.source.parse::<i64>().is_ok())
                && matches!(&row.entries[index], MilEntry::Annotation(marker)
                    if marker.annotation == "@BE/INLINE"
                        && matches!(marker.parameters.as_slice(), [(key, id)] if key == "src" && id == &action.source));
            if !valid {
                return Err(format!("invalid inline ST binding at {position}"));
            }
            let body = action.decode_body()?;
            body.validate()?;

            versions.insert(
                action.body["version"]
                    .as_str()
                    .ok_or("missing inline ST version")?,
            );
            st_model_versions(&action.body, versions)?;
        }
        for f in &row.binding.functions {
            let instr = instructions
                .get(&f.position)
                .ok_or("missing FUNCALL instruction")?;
            if !bound.insert(f.position)
                || instr.operation != "FUNCALL"
                || instr.operands.first() != Some(&format!("e{{id=_pouid/{}}}", f.pou_id))
            {
                return Err(format!("invalid FUNCALL at {}", f.position));
            }
            for (moves, before) in [(&f.sources, true), (&f.targets, false)] {
                for (port, actual, position) in moves {
                    let movement = instructions.get(position).ok_or("missing port move")?;
                    let formal = format!("_lid/{}/{port}", f.table);
                    let expected = if before {
                        [actual.as_str(), formal.as_str()]
                    } else {
                        [formal.as_str(), actual.as_str()]
                    };
                    if movement.operation != "MOV"
                        || movement.operands.as_slice() != expected
                        || (*position < f.position) != before
                    {
                        return Err(format!("invalid FUNCALL port move at {position}"));
                    }
                }
            }
            if let Some(model) = &f.model {
                if f.stop.is_some()
                    || model.version != "fbd-mil-provisional-1"
                    || !self
                        .table_names
                        .get(&f.table)
                        .is_some_and(|name| name.to_uppercase() == model.name)
                    || !model.inputs.iter().all(|p| f.writes.contains(p))
                    || !model.outputs.iter().all(|p| f.reads.contains(p))
                {
                    return Err(format!("invalid function model at {}", f.position));
                }
                versions.insert(&model.version);
            } else if f.stop.is_none()
                && !self.functions.contains_key(&f.pou_id)
                && !self.ld_functions.contains_key(&f.pou_id)
                && !self.st.function_bodies.contains_key(&f.pou_id)
            {
                return Err(format!("missing function body {}", f.pou_id));
            }
        }
        for f in &row.binding.fb_calls {
            let instr = instructions
                .get(&f.position)
                .ok_or("missing FBCALL instruction")?;
            if !bound.insert(f.position)
                || instr.operation != "FBCALL"
                || instr.operands.as_slice() != [f.instance.as_str()]
            {
                return Err(format!("invalid FBCALL at {}", f.position));
            }
            match (&f.target, f.kind.as_deref(), &f.stop) {
                (Some(name), Some(kind), None)
                    if self.fb_instances.get(&f.instance) == Some(name) =>
                {
                    let found = match kind {
                        "ld" => self.ld_fb_types.contains(name),
                        "st" => self.st.fb_bodies.contains_key(name),
                        "fbd" => self.fb_bodies.contains_key(name),
                        "library" => self.library_fbs.contains_key(name),
                        _ => false,
                    };
                    if !found {
                        return Err(format!("missing {kind} FB {name}"));
                    }
                }
                (None, None, Some(_)) => (),
                _ => return Err(format!("invalid FB binding at {}", f.position)),
            }
        }
        if row.binding.stop.is_none()
            && instructions.values().any(|i| {
                matches!(i.operation.as_str(), "FUNCALL" | "FBCALL") && !bound.contains(&i.position)
            })
        {
            return Err("unbound MIL call in runnable row".into());
        }
        for f in &row.binding.ld_forms {
            if !bound.insert(f.position)
                || !instructions
                    .get(&f.position)
                    .is_some_and(|i| i.kind == "cl")
            {
                return Err(format!("invalid LD-form binding at {}", f.position));
            }
            versions.insert(&f.version);
        }
        Ok(())
    }
}

fn st_model_versions<'a>(
    record: &'a Value,
    versions: &mut BTreeSet<&'a str>,
) -> Result<(), String> {
    for version in record["models"]
        .as_object()
        .ok_or("missing ST model versions")?
        .values()
    {
        versions.insert(version.as_str().ok_or("invalid ST model version")?);
    }
    Ok(())
}

pub fn return_destination(rows: &[&FbdRow]) -> &'static str {
    let mut found = None;
    for (index, row) in rows.iter().enumerate() {
        for (pos, entry) in row.entries.iter().enumerate() {
            if entry.annotation() == Some("@FE/RETURN_DST") {
                if found.is_some() {
                    return "return_destination_ambiguous";
                }
                found = Some((index, row, pos));
            }
        }
    }
    let Some((index, row, pos)) = found else {
        return "return_destination_missing";
    };
    let head = &row.entries[..pos];
    let last_end = head
        .iter()
        .rposition(|e| e.annotation() == Some("@FE/BODYEND"))
        .unwrap_or(0);
    let tail_ok = row.entries[pos + 1..].iter().all(|e| match e {
        MilEntry::Instruction(i) => matches!(i.operation.as_str(), "END" | "A"),
        MilEntry::Annotation(a) => a.annotation == "@BE/FREE_TEMP",
    });
    if index + 1 == rows.len()
        && tail_ok
        && !head[last_end..]
            .iter()
            .any(|e| e.annotation() == Some("@FE/BODYSTART"))
    {
        "after_last_sheet"
    } else {
        "return_destination_unobserved"
    }
}
