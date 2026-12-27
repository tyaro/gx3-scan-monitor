//! Associate every scheduled LD source row with its saved MIL and model.
mod calls;
use crate::database::{Database, Value};
use crate::symbols::Symbols;
use crate::{mil, project, Archive, Result};
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

type Registry = BTreeMap<String, (String, String, bool, bool)>;

pub(crate) fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        serde_json::from_str(include_str!("ld_registry.json")).expect("valid LD model registry")
    })
}

pub(crate) fn model(step: &mil::Step) -> Result<(&'static str, &'static str, bool)> {
    // SFC operands use separate device addressing. The engine validates the
    // exact reference shape, widths and the instruction's model on load.
    if step.kind == "data" {
        let sfc_reference = step
            .operands
            .first()
            .is_some_and(|raw| raw.contains("d{s=Sfc"));
        let name = match (step.ld_category.as_str(), step.operation.as_str()) {
            ("cl", "TRAN") => Some("sfc_transition"),
            ("cl", "BRSET") => Some("sfc_control"),
            ("cl", "SET" | "RST" | "PAUSE" | "RSTART" | "MOV" | "BMOV") if sfc_reference => {
                Some("sfc_control")
            }
            ("ct", "A" | "B") if sfc_reference => Some("sfc_contact"),
            _ => None,
        };
        if let Some(name) = name {
            return Ok((name, "ld-sfc-provisional-1", step.condition == "p"));
        }
    }
    let key = [
        step.kind.as_str(),
        &step.ld_category,
        &step.ld_operation,
        &step.operation,
        &step.logic_type,
        &step.condition,
        &step.operand_types.join(","),
    ]
    .join("\t");
    let (name, version, pulse, annunciator) = registry().get(&key).ok_or_else(|| {
        format!(
            "未対応命令 {} / {} {:?} / セル {}",
            step.ld_operation, step.operation, step.operand_types, step.site
        )
    })?;
    let annunciator_pulse = *annunciator
        && step
            .operands
            .first()
            .and_then(|operand| operand.strip_prefix('F'))
            .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));
    Ok((name, version, *pulse || annunciator_pulse))
}

fn encode_step(step: &mil::Step, name: &str, version: &str, pulse: bool) -> Json {
    let operands = step
        .operands
        .iter()
        .zip(&step.operand_types)
        .map(|(raw, code)| json!({ "operand": raw, "type": code }))
        .collect::<Vec<_>>();
    json!({
        "kind": step.kind, "operation": step.operation, "cell": step.site,
        "ld_category": step.ld_category, "ld_operation": step.ld_operation,
        "logic_type": step.logic_type, "condition": step.condition, "operands": operands,
        "model": { "name": name, "version": version, "pulse": pulse },
    })
}

struct SavedRow {
    id: String,
    position: f64,
    block_type: i64,
    source: String,
}

struct Body {
    rows: BTreeMap<String, SavedRow>,
    mil_member: String,
    mil: BTreeMap<(String, u64), String>,
}

fn position(value: &Value) -> Result<f64> {
    let value = match value {
        Value::Real(value) => *value,
        Value::Integer(value) => *value as f64,
        _ => return Err("本文またはMILのPosが数値以外".into()),
    };
    if !value.is_finite() {
        return Err("本文またはMILのPosが有限でない".into());
    }
    Ok(if value == 0.0 { 0.0 } else { value })
}

impl Body {
    fn open(archive: &Archive, body_member: &str, mil_member: &str) -> Result<Self> {
        let mut rows = BTreeMap::new();
        let db = Database::member(archive, body_member)?;
        for row in db.query("SELECT id,pos,blocktype,data FROM LadderBlocks")? {
            let id = row[0].text().ok_or("LD行IDがTEXT以外")?;
            let block_type = row[2].integer().ok_or("LD行種別が整数以外")?;
            let source = row[3].text().unwrap_or_default().to_owned();
            if rows
                .insert(
                    id.to_ascii_lowercase(),
                    SavedRow {
                        id: id.to_owned(),
                        position: position(&row[1])?,
                        block_type,
                        source,
                    },
                )
                .is_some()
            {
                return Err(format!("{body_member}: LD行IDが重複 {id}"));
            }
        }
        let mut mil = BTreeMap::new();
        let db = Database::member(archive, mil_member)?;
        for row in db.query("SELECT id,pos,data FROM MIL")? {
            let id = row[0]
                .text()
                .ok_or("MIL行IDがTEXT以外")?
                .to_ascii_lowercase();
            let key = (id, position(&row[1])?.to_bits());
            let source = row[2].text().ok_or("MIL本文がTEXT以外")?.to_owned();
            if mil.insert(key.clone(), source).is_some() {
                return Err(format!("{mil_member}: MIL行IDとPosが重複 {}", key.0));
            }
        }
        Ok(Self {
            rows,
            mil_member: mil_member.to_owned(),
            mil,
        })
    }
}

fn nonoperational(row: &SavedRow) -> bool {
    matches!(row.block_type, 1 | 5) || (row.block_type == 2 && mil::is_statement(&row.source))
}

type Calls = BTreeSet<(Option<String>, String)>;

#[derive(Default)]
pub(crate) struct Conversion {
    pub rows: Vec<Json>,
    pub sheets: Vec<Json>,
    pub versions: BTreeSet<&'static str>,
    pub targets: Vec<Json>,
    pub nonoperational: usize,
    pub standby: BTreeSet<String>,
}

fn program_name(raw: &str) -> Result<String> {
    let (value, display) = raw
        .strip_prefix("c{s=String:v=")
        .and_then(|text| text.strip_suffix('}'))
        .and_then(|text| text.split_once(":t="))
        .ok_or("MILのプログラム名形式が未対応")?;
    if display
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        != Some(value)
    {
        return Err("MILのプログラム名の記録が不一致".into());
    }
    Ok(value.to_owned())
}

fn call_target(step: &mil::Step, model: &str) -> Result<Option<(Option<String>, String)>> {
    if model != "subroutine_call"
        && !(model == "program_control"
            && matches!(
                step.operation.as_str(),
                "CALL" | "FCALL" | "ECALL" | "EFCALL"
            ))
    {
        return Ok(None);
    }
    if matches!(step.operation.as_str(), "ECALL" | "EFCALL") {
        let raw = step
            .operands
            .first()
            .ok_or("ECALLのプログラム名がありません")?;
        let value = program_name(raw)?;
        Ok(Some((
            Some(value),
            step.operands
                .get(1)
                .ok_or("ECALLのポインタがありません")?
                .clone(),
        )))
    } else {
        Ok(Some((
            None,
            step.operands
                .first()
                .ok_or("CALLのポインタがありません")?
                .clone(),
        )))
    }
}

pub(crate) fn convert(
    archive: &Archive,
    schedule: &[project::LdBlock],
    standby: &[project::LdBlock],
    zoom: &[project::LdBlock],
    symbols: &Symbols,
) -> Result<Conversion> {
    let mut conversion = Conversion::default();
    let mut bodies = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut calls = Calls::new();
    let mut pointers = BTreeMap::<_, Vec<(_, _, _)>>::new();
    let mut returns = BTreeSet::new();
    let mut standby_sheets = Vec::new();
    let mut mode_targets = BTreeSet::new();
    for (mode, sheet) in schedule
        .iter()
        .map(|row| ("scan", row))
        .chain(standby.iter().map(|row| ("standby", row)))
        .chain(zoom.iter().map(|row| ("zoom", row)))
    {
        if !bodies.contains_key(&sheet.body_member) {
            let body = Body::open(archive, &sheet.body_member, &sheet.mil_member)
                .map_err(|e| format!("{} / {}: {e}", sheet.body_member, sheet.mil_member))?;
            bodies.insert(sheet.body_member.clone(), body);
        }
        let body = &bodies[&sheet.body_member];
        let normalized = sheet.row_id.to_ascii_lowercase();
        let label = format!(
            "{} / {} / {} / {}",
            sheet.program_name, sheet.block_name, sheet.body_member, sheet.row_id
        );
        let row = body
            .rows
            .get(&normalized)
            .ok_or_else(|| format!("{label}: StepInfoのLD行がない"))?;
        if row.position != sheet.pos
            || body.mil_member != sheet.mil_member
            || !seen.insert((sheet.body_member.clone(), normalized.clone()))
        {
            return Err(format!("{label}: StepInfoのPos・MIL参照・所有が不一致"));
        }
        if nonoperational(row) {
            conversion.nonoperational += usize::from(mode == "scan");
            continue;
        }
        if !matches!(row.block_type, 0 | 3 | 4 | 6) {
            let description = match row.block_type {
                4 => "FB呼出し",
                6 => "FUN呼出し",
                _ => "実行行",
            };
            return Err(format!(
                "{label}: LDの{description}（行種別{}）が未対応",
                row.block_type
            ));
        }
        let mil_source = body
            .mil
            .get(&(normalized, sheet.mil_pos.to_bits()))
            .ok_or_else(|| format!("{label}: 同じ行IDとPosのMILがない"))?;
        let call = if matches!(row.block_type, 4 | 6) {
            Some(
                calls::bind(
                    &row.source,
                    mil_source,
                    row.block_type == 4,
                    symbols,
                    &mut conversion.versions,
                )
                .map_err(|e| format!("{label}: {e}"))?,
            )
        } else {
            None
        };
        let steps = if call.is_some() {
            Vec::new()
        } else {
            mil::scan_row(&row.source, mil_source).map_err(|e| format!("{label}: {e}"))?
        };
        let row_pointers = if row.block_type == 0 {
            mil::pointers(&row.source).map_err(|e| format!("{label}: {e}"))?
        } else {
            vec![]
        };
        if mode == "zoom" && !row_pointers.is_empty() {
            return Err(format!("{label}: SFC Zoomのポインタは未対応"));
        }
        let key = (sheet.body_member.clone(), row.id.clone());
        let ordinal = conversion.rows.len();
        for (pointer, _) in &row_pointers {
            pointers.entry(pointer.clone()).or_default().push((
                sheet.program_name.clone(),
                ordinal,
                key.clone(),
            ));
        }
        let mut instructions = Vec::with_capacity(steps.len());
        for step in steps {
            let (name, version, pulse) = model(&step).map_err(|e| format!("{label}: {e}"))?;
            if mode == "zoom" && (name == "program_control" || name.starts_with("subroutine_")) {
                return Err(format!(
                    "{label}: SFC Zoom内の {} は未対応",
                    step.ld_operation
                ));
            }
            if step.ld_operation == "RET" {
                returns.insert((key.0.clone(), ordinal));
            }
            if let Some(called) = call_target(&step, name).map_err(|e| format!("{label}: {e}"))? {
                calls.insert(called);
            }
            if matches!(step.operation.as_str(), "PSTOP" | "POFF" | "PSCAN") {
                if let Some(raw) = step.operands.first() {
                    mode_targets.insert(program_name(raw)?);
                }
            }
            conversion.versions.insert(version);
            instructions.push(encode_step(&step, name, version, pulse));
        }
        let planned = json!({
            "program_position": sheet.program_position, "block_position": sheet.block_position - 1,
            "program_name": sheet.program_name, "block_name": sheet.block_name,
            "key": key, "language": "LD",
        });
        if mode == "scan" {
            conversion.sheets.push(planned);
        } else if mode == "standby" {
            standby_sheets.push((sheet.program_name.clone(), planned));
        }
        let mut record = json!({
            "key": key, "position": row.position, "mil_member": sheet.mil_member,
            "pointers": row_pointers, "instructions": instructions,
        });
        if let Some(call) = call {
            record["call"] = call;
        }
        conversion.rows.push(record);
    }
    for (name, body) in bodies {
        for (normalized, row) in body.rows {
            if !nonoperational(&row) && !seen.contains(&(name.clone(), normalized)) {
                return Err(format!("{name}: StepInfoに実行LD行がありません {}", row.id));
            }
        }
    }
    for (name, standby_sheet) in standby_sheets {
        if mode_targets.contains(&name) {
            conversion.standby.insert(name);
            conversion.sheets.push(standby_sheet);
        }
    }
    for (program, pointer) in calls {
        let found: Vec<_> = pointers
            .get(&pointer)
            .into_iter()
            .flatten()
            .filter(|(owner, _, _)| program.as_ref().is_none_or(|program| program == owner))
            .collect();
        let target = match found.as_slice() {
            [(_, ordinal, key)]
                if returns
                    .range((key.0.clone(), *ordinal)..)
                    .next()
                    .is_some_and(|(body, _)| body == &key.0) =>
            {
                json!({ "program": program, "pointer": pointer, "row": key })
            }
            [_] => json!({ "program": program, "pointer": pointer, "stop": "ret_missing" }),
            [] => json!({ "program": program, "pointer": pointer, "stop": "no_label" }),
            _ => json!({ "program": program, "pointer": pointer, "stop": "several_labels" }),
        };
        conversion.targets.push(target);
    }
    Ok(conversion)
}

/// Bind the callee in StepInfo order. The ordinary LD converter verifies
/// every executable LDDB row occurs in that ordered set.
pub(crate) fn callee_rows(
    archive: &Archive,
    body: &crate::symbols::PouBody,
    symbols: &Symbols,
) -> Result<Conversion> {
    if body.language != project::Language::Ld {
        return Err("LD以外の呼出し本文".into());
    }
    let mut conversion = convert(archive, &body.sheets, &[], &[], symbols)?;
    if conversion.rows.is_empty() {
        return Err("LD呼出し先に実行行がありません".into());
    }
    conversion.sheets.clear();
    Ok(conversion)
}
