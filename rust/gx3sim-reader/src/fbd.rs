//! Build portable FBD rows directly from the compiled worksheet MIL.
mod calls;
mod contacts;
mod enable;
mod frames;
mod generated;
mod implicit;
mod logic;
mod source;
mod temporaries;
mod wiring;

use crate::{mil, symbols::Symbols, Archive, Result};
use gx3sim_ir::fbd::{return_destination, FbdRow};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) use frames::registry as frame_registry;

pub(crate) const VERSION: &str = "fbd-mil-provisional-1";

#[derive(Default)]
pub(crate) struct Section {
    sheets: Vec<Value>,
    blocks: BTreeMap<(i64, i64), Vec<FbdRow>>,
    table_names: BTreeMap<String, String>,
    fb_instances: BTreeMap<String, String>,
    functions: BTreeMap<String, Value>,
    fb_bodies: BTreeMap<String, Value>,
    generated: generated::Evidence,
}

/// Match an ST worksheet of plain calls and moves with its saved MIL.
pub fn bind_st_calls(
    statements: &[crate::st::CallSheetStatement<'_>],
    saved: &[mil::MilEntry],
    context: (&Symbols, &str, &Archive),
) -> Result<calls::Bindings> {
    let (symbols, table, archive) = context;
    calls::bind_st(statements, saved, symbols, table, archive)
}

impl Section {
    #[cfg(test)]
    fn push(
        &mut self,
        block: (i64, i64),
        key: (&str, &str),
        mil_data: &str,
        source_xml: &[u8],
    ) -> Result<()> {
        let diagram = source::read(source_xml)?;
        let saved = mil::mil_entries(mil_data)?;
        verify_transfers(&saved, source_wires(&diagram)?)?;
        self.push_row(block, key, &saved, calls::Bindings::default().row())
    }

    pub fn push_with_context(
        &mut self,
        block: (i64, i64),
        key: (&str, &str),
        mil_data: &str,
        source_xml: &[u8],
        context: (&Symbols, &str, &Archive),
        sheet: &crate::project::LdBlock,
    ) -> Result<()> {
        let (symbols, own_table, archive) = context;
        let inline_actions = &sheet.inline_actions;
        let mut diagram = source::read_with_actions(source_xml, inline_actions)?;
        let saved = mil::mil_entries(mil_data)?;
        if saved
            .iter()
            .any(|e| matches!(e,mil::MilEntry::Annotation{key,..} if key=="@FE/BODYSTART"))
        {
            let source_id =
                u64::from_str_radix(key.0, 16).map_err(|_| "invalid FBD source body ID")?;
            verify_body_id(&saved, source_id)?;
        }
        let mut regions = BTreeSet::new();
        let mut actions =
            bind_inline_actions(archive, inline_actions, symbols, None, &saved, &mut regions)?;
        let generated = generated::sites(&mut self.generated, archive, sheet, &saved, symbols)?;
        regions.extend(&generated);
        let saved = enable::expand(
            saved,
            &diagram,
            sheet,
            symbols,
            archive,
            &mut regions,
            &mut actions,
        )?;
        let proof = without_sites(&saved, &regions);
        let conversions = implicit::materialize(&proof, &mut diagram, symbols, own_table, archive)?;
        let proof = conversions
            .as_ref()
            .map_or(proof.as_ref(), |(entries, _)| entries);
        let needs_symbols = diagram
            .variables
            .values()
            .any(|v| v.in_out || v.expression.as_deref().is_some_and(|e| direct(e).is_err()));
        let mut binding = if diagram.blocks.is_empty() && !needs_symbols {
            let transfers = source_wires(&diagram)?;
            let wrapper_only = transfers.is_empty()
                && (empty_wrapped_mil(proof)
                    || empty_allocation_sheet(proof)
                    || empty_process_sheet(&saved));
            if !wrapper_only {
                verify_transfers(proof, transfers)?;
            }
            calls::Bindings::default().row()
        } else {
            self.bind(&diagram, proof, symbols, own_table, true, archive)?
        };
        if !actions.is_empty() {
            binding["inline_actions"] = json!(actions);
        }
        if !generated.is_empty() {
            binding["ld_forms"] = json!(frames::ld_forms(&saved)?);
        }
        if let Some((_, sites)) = conversions {
            self.push_row(block, key, &implicit::runtime(&saved, &sites), binding)
        } else {
            self.push_row(block, key, &saved, binding)
        }
    }

    pub fn push_st_calls(
        &mut self,
        block: (i64, i64),
        key: (&str, &str),
        bound: calls::Bindings,
        saved: &[mil::MilEntry],
    ) -> Result<()> {
        let binding = bound.row();
        self.table_names.extend(bound.table_names);
        self.fb_instances.extend(bound.fb_instances);
        self.push_row(block, key, saved, binding)
    }

    pub fn push_generated_process(
        &mut self,
        block: (i64, i64),
        key: (&str, &str),
        saved: &[mil::MilEntry],
        source_xml: &[u8],
    ) -> Result<()> {
        let diagram = source::read(source_xml)?;
        if !diagram.blocks.is_empty() || !diagram.variables.is_empty() {
            return Err("generated process worksheet has editable source nodes".into());
        }
        let mut binding = calls::Bindings::default().row();
        binding["ld_forms"] = json!(frames::ld_forms(saved)?);
        self.push_row(block, key, saved, binding)
    }

    pub fn push_body(
        &mut self,
        target: (&str, &str, bool),
        rows: &[(&crate::project::LdBlock, &str, &[u8])],
        context: (&Symbols, &str, &Archive),
    ) -> Result<()> {
        let (pou_id, name, is_fb) = target;
        let (symbols, table, archive) = context;
        if rows.is_empty() {
            return Err("empty FBD call body".into());
        }
        let mut converted = Vec::new();
        for (sheet, raw, xml) in rows {
            let saved = mil::mil_entries(raw)?;
            let prefix = crate::mil_row_key(sheet)?.0;
            let source_id = u64::from_str_radix(&prefix, 16)
                .map_err(|_| format!("invalid FBD source BodyID {prefix}"))?;
            verify_body_id(&saved, source_id)?;
            if xml.is_empty() && saved.is_empty() {
                converted.push(json!({"entries":[],"binding":calls::Bindings::default().row()}));
                continue;
            }
            let diagram = source::read_with_actions(xml, &sheet.inline_actions)?;
            let mut generated =
                generated::sites(&mut self.generated, archive, sheet, &saved, symbols)?;
            let mut actions = bind_inline_actions(
                archive,
                &sheet.inline_actions,
                symbols,
                Some(table),
                &saved,
                &mut generated,
            )?;
            let saved = enable::expand(
                saved,
                &diagram,
                sheet,
                symbols,
                archive,
                &mut generated,
                &mut actions,
            )?;
            let proof = without_sites(&saved, &generated);
            let mut binding =
                if diagram.blocks.is_empty() && diagram.variables.is_empty() && proof.is_empty() {
                    calls::Bindings::default().row()
                } else {
                    self.bind(&diagram, &proof, symbols, table, false, archive)?
                };
            if !actions.is_empty() {
                binding["inline_actions"] = json!(actions);
            }
            if !generated.is_empty() {
                binding["ld_forms"] = json!(frames::ld_forms(&saved)?);
            }
            converted.push(json!({"entries":ir_entries(&saved),"binding":binding}));
        }
        let checked_rows: Vec<FbdRow> =
            serde_json::from_value(Value::Array(converted.clone())).map_err(|e| e.to_string())?;
        temporaries::validate(&checked_rows)?;
        if is_fb {
            if self
                .fb_bodies
                .insert(name.into(), json!({"table":table,"rows":converted}))
                .is_some()
            {
                return Err(format!("duplicate FBD FB body {name}"));
            }
        } else {
            let classes: BTreeMap<_, _> = symbols
                .declarations()
                .filter(|(_, declaration)| declaration.table == table)
                .map(|(_, declaration)| (declaration.row, declaration.class.as_str()))
                .collect();
            let classes: Vec<_> = classes.into_iter().collect();
            if self
                .functions
                .insert(
                    pou_id.into(),
                    json!({"name":name,"table":table,"classes":classes,
                "rows":converted}),
                )
                .is_some()
            {
                return Err(format!("duplicate FBD FUN body {name}"));
            }
        }
        Ok(())
    }

    fn bind(
        &mut self,
        diagram: &source::Diagram,
        saved: &[mil::MilEntry],
        symbols: &Symbols,
        table: &str,
        root: bool,
        archive: &Archive,
    ) -> Result<Value> {
        check_text_moves(saved, symbols)?;
        let bound = if diagram.blocks.is_empty() {
            if diagram.variables.is_empty() {
                return Err("FBD worksheet has no source nodes for executable MIL".into());
            }
            wiring::bind(diagram, saved, symbols, table, root, archive)?
        } else {
            calls::bind(diagram, saved, symbols, table, root, archive)?
        };
        let mut row = bound.row();
        row["ld_forms"] = json!(frames::ld_forms(saved)?);
        self.table_names.extend(bound.table_names);
        self.fb_instances.extend(bound.fb_instances);
        Ok(row)
    }

    fn push_row(
        &mut self,
        block: (i64, i64),
        key: (&str, &str),
        saved: &[mil::MilEntry],
        binding: Value,
    ) -> Result<()> {
        let sheet = json!({"key":key,"entries":ir_entries(saved),"binding":binding});
        let row =
            serde_json::from_value(sheet.clone()).map_err(|e| format!("FBD sheet {key:?}: {e}"))?;
        self.blocks.entry(block).or_default().push(row);
        self.sheets.push(sheet);
        Ok(())
    }
    pub fn calls(&self) -> Vec<(String, String)> {
        let mut targets = BTreeSet::new();
        let rows = self.sheets.iter().chain(
            self.functions
                .values()
                .chain(self.fb_bodies.values())
                .flat_map(|body| body["rows"].as_array().into_iter().flatten()),
        );
        for row in rows {
            let binding = &row["binding"];
            for action in binding["inline_actions"]
                .as_object()
                .into_iter()
                .flat_map(|a| a.values())
            {
                for call in action["body"]["calls"]["calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if call["callee_origin"] == "project" {
                        if let Some(pou) = call["callee_pou"].as_str() {
                            targets.insert(("fun".to_owned(), pou.to_owned()));
                        }
                    }
                }
            }
            for frame in binding["functions"].as_array().into_iter().flatten() {
                if frame["model"].is_null() {
                    if let Some(pou) = frame["pou_id"].as_str() {
                        targets.insert(("fun".to_owned(), pou.to_owned()));
                    }
                }
            }
            for frame in binding["fb_calls"].as_array().into_iter().flatten() {
                if let Some((kind, target)) = frame["kind"].as_str().zip(frame["target"].as_str()) {
                    targets.insert((kind.to_owned(), target.to_owned()));
                }
            }
        }
        targets.into_iter().collect()
    }

    pub fn verify_temporaries(&self) -> Result<()> {
        for (key, rows) in &self.blocks {
            temporaries::validate(rows).map_err(|e| format!("FBD block {key:?}: {e}"))?;
        }
        Ok(())
    }

    pub fn finish(self) -> Value {
        let returns: Vec<_> = self
            .blocks
            .iter()
            .map(|(k, rows)| (k, return_destination(&rows.iter().collect::<Vec<_>>())))
            .collect();
        json!({"sheets":self.sheets,"returns":returns,"functions":self.functions,"fb_bodies":self.fb_bodies,"ld_fbs":{},"ld_functions":{},
            "table_names":self.table_names,"project_pous":[],"fb_instances":self.fb_instances,"fb_languages":{},"ld_fb_types":[],"table_classes":{},
            "library_fbs":{},"aggregates":null,"st":{"fb_bodies":{},"fb_reasons":{},"function_bodies":{},"function_reasons":{},"functions":{}},
            "model_versions":[VERSION]})
    }
}

fn bind_inline_actions(
    archive: &Archive,
    inline_actions: &[crate::project::InlineAction],
    symbols: &Symbols,
    table: Option<&str>,
    saved: &[mil::MilEntry],
    regions: &mut BTreeSet<usize>,
) -> Result<BTreeMap<usize, Value>> {
    let mut actions = BTreeMap::new();
    let bodies = crate::st::inline_worksheets_scoped(archive, inline_actions, symbols, table)?;
    for (action, body) in inline_actions.iter().zip(bodies) {
        let index = usize::try_from(action.mil_id).map_err(|_| "invalid inline ST site")?;
        let Some(mil::MilEntry::Annotation {
            key, parameters, ..
        }) = saved.get(index)
        else {
            return Err(format!("missing inline ST MIL {}", index + 1));
        };
        let [(kind, source)] = parameters.as_slice() else {
            return Err(format!("invalid inline ST MIL {}", index + 1));
        };
        let marker = |index, expected| {
            matches!(saved.get(index),
                Some(mil::MilEntry::Annotation { key, parameters, .. })
                    if key == expected && parameters.is_empty())
        };
        if key != "@BE/INLINE"
            || kind != "src"
            || index == 0
            || !marker(index - 1, "@FE/IST_START")
            || !marker(index + 1, "@FE/IST_END")
            || !(index - 1..=index + 1).all(|site| regions.insert(site))
        {
            return Err(format!("invalid inline ST MIL {}", index + 1));
        }
        actions.insert(index + 1, json!({"source": source, "body": body}));
    }
    Ok(actions)
}

fn without_sites<'a>(
    saved: &'a [mil::MilEntry],
    removed: &BTreeSet<usize>,
) -> Cow<'a, [mil::MilEntry]> {
    if removed.is_empty() {
        Cow::Borrowed(saved)
    } else {
        Cow::Owned(
            saved
                .iter()
                .enumerate()
                .filter(|(index, _)| !removed.contains(index))
                .map(|(_, entry)| entry.clone())
                .collect(),
        )
    }
}

// Some first worksheets allocate temporaries for all subsequent rows in the POU.
// Declaration IDs, types and releases are checked together by verify_temporaries.
fn empty_allocation_sheet(entries: &[mil::MilEntry]) -> bool {
    let [mil::MilEntry::Instruction {
        kind,
        operation,
        logic_type,
        condition,
        operands,
        operand_types,
        ..
    }, defs @ .., start, end] = entries
    else {
        return false;
    };
    kind == "lct"
        && operation == "A"
        && logic_type == "l"
        && condition == "a"
        && operand_types == &["Abl"]
        && matches!(operands.as_slice(),[v] if v=="SM400" || v=="d{s=SM:a=400:t=TRUE:vt=nn}")
        && !defs.is_empty()
        && defs
            .iter()
            .all(|e| matches!(e,mil::MilEntry::Annotation{key,..} if key=="@BE/DEF_TEMP"))
        && matches!(start,mil::MilEntry::Annotation{key,..} if key=="@FE/BODYSTART")
        && matches!(end,mil::MilEntry::Annotation{key,parameters,..} if key=="@FE/BODYEND" && parameters.is_empty())
}

fn empty_wrapped_mil(proof: &[mil::MilEntry]) -> bool {
    use mil::MilEntry::{Annotation, Instruction};
    let [Annotation { key: start, .. }, Annotation {
        key: end,
        parameters,
        ..
    }, tail @ ..] = proof
    else {
        return false;
    };
    if start != "@FE/BODYSTART" || end != "@FE/BODYEND" || !parameters.is_empty() {
        return false;
    }
    let tail = match tail {
        [Annotation {
            key, parameters, ..
        }, rest @ ..]
            if key == "@FE/RETURN_DST" && parameters.is_empty() =>
        {
            rest
        }
        other => other,
    };
    let tail = match tail {
        [Instruction {
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
            ..
        }, frees @ .., last]
            if kind == "lct"
                && operation == "A"
                && logic_type == "l"
                && condition == "a"
                && operand_types == &["Abl"]
                && matches!(operands.as_slice(), [value] if value == "SM400" || value == "d{s=SM:a=400:t=TRUE:vt=nn}")
                && !frees.is_empty()
                && frees.iter().all(
                    |entry| matches!(entry, Annotation { key, .. } if key == "@BE/FREE_TEMP"),
                ) =>
        {
            std::slice::from_ref(last)
        }
        other => other,
    };
    tail.is_empty()
        || matches!(tail, [Instruction {
        kind, operation, logic_type, condition, operands, operand_types, ..
    }] if kind == "cl" && operation == "END" && logic_type.is_empty() && condition == "a"
        && operands.is_empty() && operand_types.is_empty())
}

fn empty_process_sheet(saved: &[mil::MilEntry]) -> bool {
    use mil::MilEntry::{Annotation, Instruction};
    let [gate @ .., Annotation {
        key, parameters, ..
    }, Instruction {
        kind,
        operation,
        logic_type,
        condition,
        operands,
        operand_types,
        ..
    }] = saved
    else {
        return false;
    };
    generated::process_gate(gate)
        && key == "@FE/RETURN_DST"
        && parameters.is_empty()
        && kind == "cl"
        && operation == "END"
        && logic_type.is_empty()
        && condition == "a"
        && operands.is_empty()
        && operand_types.is_empty()
}

fn verify_body_id(saved: &[mil::MilEntry], source_id: u64) -> Result<()> {
    for entry in saved {
        if let mil::MilEntry::Annotation {
            key, parameters, ..
        } = entry
        {
            if key == "@FE/BODYSTART"
                && !matches!(parameters.as_slice(),[(field,id)] if field=="ID" && id.parse::<u64>()==Ok(source_id))
            {
                return Err(format!(
                    "FBD BODYSTART differs from source body ID {source_id}"
                ));
            }
        }
    }
    Ok(())
}

/// A STRING goes to and from a call as a whole: both sides have to be labels of the same size.
fn check_text_moves(saved: &[mil::MilEntry], symbols: &Symbols) -> Result<()> {
    for entry in saved {
        let mil::MilEntry::Instruction { operation, operands, operand_types, .. } = entry else {
            continue;
        };
        if operation != "MOV" || operand_types.first().is_none_or(|code| code != "Ass") {
            continue;
        }
        let capacity = |raw: &str| {
            let leaf = raw.rsplit("l{id=").next()?.trim_end_matches('}');
            let label = symbols.declaration(leaf).filter(|label| label.type_id == 9 && !label.array)?;
            symbols.scalar_string_capacity(leaf, label)
        };
        let sizes: Vec<_> = operands.iter().map(|raw| capacity(raw)).collect();
        if !matches!(sizes.as_slice(), [Some(from), Some(to)] if from == to) {
            return Err(format!("unsupported FBD STRING transfer: {operands:?}"));
        }
    }
    Ok(())
}

fn ir_entries(saved: &[mil::MilEntry]) -> Vec<Value> {
    saved.iter().map(|entry| match entry {
        mil::MilEntry::Instruction { position, kind, operation, logic_type, condition, operands, operand_types } =>
            json!({ "position":position, "kind":kind, "operation":operation, "logic_type":logic_type,
                "condition":condition,"operands":operands,"operand_types":operand_types }),
        mil::MilEntry::Annotation { position, key, parameters } => json!({"position":position,"annotation":key,"parameters":parameters}),
    }).collect()
}

fn source_wires(diagram: &source::Diagram) -> Result<Vec<Transfer>> {
    if !diagram.blocks.is_empty() {
        return Err("FBD call blocks require project declarations".into());
    }
    let mut wires = Vec::new();
    let mut connected = BTreeSet::new();
    let disconnected: BTreeSet<_> = diagram
        .variables
        .iter()
        .filter(|(id, var)| {
            var.in_out
                && var.reference.is_none()
                && !diagram.variables.values().any(|other| {
                    other
                        .reference
                        .as_ref()
                        .is_some_and(|reference| reference.source == **id)
                })
        })
        .map(|(&id, _)| id)
        .collect();
    for (&id, var) in &diagram.variables {
        if disconnected.contains(&id) {
            continue;
        }
        let (target, code) = direct(var.expression.as_deref().ok_or("missing FBD expression")?)?;
        if var.input {
            continue;
        }
        let reference = var
            .reference
            .as_ref()
            .filter(|r| r.formal.is_none())
            .ok_or("missing FBD source connection")?
            .source;
        let source = diagram
            .variables
            .get(&reference)
            .filter(|v| v.input)
            .ok_or("FBD refLocalId is not an input variable")?;
        let (source, source_code) = direct(
            source
                .expression
                .as_deref()
                .ok_or("missing FBD source operand")?,
        )?;
        if code != source_code {
            return Err("incompatible FBD connection types".into());
        }
        connected.extend([id, reference]);
        wires.push(Transfer {
            source,
            target,
            code,
        });
    }
    if connected.len() + disconnected.len() != diagram.variables.len() {
        return Err("unconnected FBD source variable".into());
    }
    Ok(wires)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Transfer {
    source: String,
    target: String,
    code: &'static str,
}

fn direct(raw: &str) -> Result<(String, &'static str)> {
    let upper = raw.to_ascii_uppercase();
    let device = crate::device::parse(&upper)
        .filter(|device| device.area != "Z")
        .ok_or_else(|| format!("unsupported FBD direct device {raw}"))?;
    Ok((device.name(), if device.bit { "Abl" } else { "A16" }))
}

fn verify_transfers(saved: &[mil::MilEntry], mut wires: Vec<Transfer>) -> Result<()> {
    if wires.is_empty()
        && !matches!(saved, [mil::MilEntry::Instruction {
        kind, operation, logic_type, condition, operands, operand_types, ..
    }] if kind == "cl" && operation == "END" && logic_type.is_empty()
        && condition == "a" && operands.is_empty() && operand_types.is_empty())
    {
        return Err("FBD worksheet has no source nodes for executable MIL".into());
    }
    let mut index = 0;
    let mut compiled = Vec::new();
    while index < saved.len() {
        let mil::MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        } = &saved[index]
        else {
            return Err(format!("unsupported FBD annotation at MIL {}", index + 1));
        };
        if kind == "cl"
            && operation == "END"
            && logic_type.is_empty()
            && condition == "a"
            && operands.is_empty()
            && operand_types.is_empty()
            && index + 1 == saved.len()
        {
            break;
        }
        if kind != "lct"
            || operation != "A"
            || logic_type != "l"
            || condition != "a"
            || operand_types != &["Abl"]
            || !matches!(operands.as_slice(),[v] if v=="SM400" || v.eq_ignore_ascii_case("d{s=SM:a=400:t=TRUE:vt=nn}"))
        {
            return Err(format!("FBD MIL {position}: expected always-on load for a direct transfer, got {kind}/{operation}"));
        }
        let Some(mil::MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        }) = saved.get(index + 1)
        else {
            return Err(format!("missing FBD transfer after MIL {position}"));
        };
        if kind != "cl"
            || operation != "MOV"
            || !logic_type.is_empty()
            || condition != "a"
            || operands.len() != 2
        {
            return Err(format!(
                "FBD MIL {position}: unsupported transfer {kind}/{operation}"
            ));
        }
        let (source, code) = direct(&operands[0])?;
        let (target, target_code) = direct(&operands[1])?;
        if code != target_code || operand_types != &[code, code] {
            return Err(format!("FBD MIL {position}: device and MOV types differ"));
        }
        compiled.push(Transfer {
            source,
            target,
            code,
        });
        index += 2;
    }
    // Only independent transfers can be compared without deriving execution
    // order from screen layout. The accepted row retains the saved MIL order.
    let targets: BTreeSet<_> = wires.iter().map(|wire| &wire.target).collect();
    if targets.len() != wires.len() || wires.iter().any(|wire| targets.contains(&wire.source)) {
        return Err("overlapping FBD transfers require worksheet ordering evidence".into());
    }
    wires.sort();
    compiled.sort();
    if wires != compiled {
        return Err("FBD source connections differ from MIL transfers".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const XML:&[u8]=br#"<body><LD><inVariable localId="5"><expression>B68</expression></inVariable><outVariable localId="15"><connectionPointIn><connection refLocalId="5"/></connectionPointIn><expression>Y0E4</expression></outVariable></LD></body>"#;
    const MIL:&str="V1:0:ms{el=[mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=SM:a=400:t=TRUE:vt=nn}]}:mc{op=cl{op=MOV:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=B:a=104:vt=nn}:d{s=Y:a=228:vt=nn}]}:mc{op=cl{op=END:ct=a}}]}";
    #[test]
    fn empty_source_cannot_authorize_executable_mil() {
        const EMPTY: &[u8] = br#"<body><LD /></body>"#;
        let mut section = Section::default();
        section
            .push(
                (1, 1),
                ("body", "sheet"),
                "V1:0:ms{el=[mc{op=cl{op=END:ct=a}}]}",
                EMPTY,
            )
            .unwrap();
        assert_eq!(
            Section::default()
                .push((1, 1), ("body", "sheet"), MIL, EMPTY)
                .unwrap_err(),
            "FBD worksheet has no source nodes for executable MIL",
        );
    }

    #[test]
    fn matches_native_transfer_and_rejects_changed_connection() {
        let mut section = Section::default();
        section.push((1, 1), ("body", "sheet"), MIL, XML).unwrap();
        assert_eq!(
            section.finish()["returns"],
            json!([[[1, 1], "return_destination_missing"]])
        );
        assert!(Section::default()
            .push(
                (1, 1),
                ("body", "sheet"),
                &MIL.replace("a=228", "a=229"),
                XML
            )
            .is_err());
    }
}
