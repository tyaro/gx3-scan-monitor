//! Bind saved ladder value ports to the exact instructions surrounding a call.
use crate::mil::{self, fields, items, req, tag, MilEntry, Template};
use crate::{symbols::Symbols, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn segment(kind: &str, formal: &str, actual: &str, instructions: Vec<Value>) -> Value {
    json!({"kind":kind, "formal":formal, "actual":actual, "instructions":instructions,
           "disconnected_cells":[], "grid":null})
}

/// The size of a STRING argument. As in ST, it has to be a STRING label as long as the port.
fn string_capacity(symbols: &Symbols, formal: &str, actual: &str) -> Result<usize> {
    let capacity = |key: &str| {
        symbols
            .declaration(key)
            .filter(|label| label.type_id == 9 && !label.array)
            .and_then(|label| symbols.scalar_string_capacity(key, label))
    };
    match (capacity(formal), capacity(actual)) {
        (Some(port), Some(argument)) if port == argument => Ok(port),
        (Some(_), Some(_)) => Err(format!("string_argument_size_differs: {formal}")),
        _ => Err(format!("string_argument_unsupported: {formal}")),
    }
}

fn value_port<'a>(
    code: &mut impl Iterator<Item = &'a MilEntry>,
    direction: &str,
    formal: &str,
    actual: &str,
    reference: &str,
    enable: Option<&str>,
) -> Result<Value> {
    if actual.is_empty() {
        return Ok(segment(
            &format!("{direction}_unconnected"),
            formal,
            "",
            vec![],
        ));
    }
    let expected = if direction == "input" {
        [actual, reference]
    } else {
        [reference, actual]
    };
    let mut matched = Vec::new();
    for load in [true, false] {
        let Some(MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        }) = code.next()
        else {
            return Err(format!("value_transfer_missing: {formal}"));
        };
        let exact = if load {
            kind == "lct"
                && operation == "A"
                && logic_type == "l"
                && condition == "a"
                && operands == &[enable.unwrap_or("d{s=SM:a=400:t=TRUE:vt=nn}")]
                && operand_types == &["Abl"]
        } else {
            kind == "cl"
                && operation == "MOV"
                && logic_type.is_empty()
                && condition == "a"
                && operands == &expected
                && matches!(operand_types.as_slice(), [src, dst] if src == dst && matches!(src.as_str(), "A" | "A16" | "A32" | "Ar32" | "Ass"))
        };
        if !exact {
            return Err(format!("value_transfer_mismatch: {formal}"));
        }
        matched.push(json!({ "position":position, "kind":kind, "operation":operation,
            "logic_type":logic_type, "condition":condition, "operands":operands,"operand_types":operand_types}));
    }
    Ok(segment(
        &format!("{direction}_value"),
        formal,
        actual,
        matched,
    ))
}

/// BOOL contacts feeding a coil. Saved input grids can store the coil
/// first, so align cells by saved coordinates before consuming converted MIL.
fn grid_port<'a>(
    ld: &Template,
    raw: &str,
    code: &mut impl Iterator<Item = &'a MilEntry>,
    direction: &str,
    formal: &str,
    reference: &str,
    versions: &mut BTreeSet<&'static str>,
) -> Result<Value> {
    let grid = fields(raw, "fg")?;
    let (width, height) = req(&grid, "dim")?
        .split_once('x')
        .ok_or("invalid grid dimension")?;
    let width = width.parse::<usize>().map_err(|_| "invalid grid width")?;
    if width < 2 || grid.keys().any(|k| !matches!(*k, "dim" | "es" | "vs")) {
        return Err(format!("unsupported_port_grid: {formal}"));
    }
    let mut cells = std::collections::BTreeMap::new();
    for raw_cell in items(req(&grid, "es")?)? {
        let cell = fields(raw_cell, "e")?;
        if cell.len() != 2 || cells.insert(req(&cell, "pos")?, req(&cell, "s")?).is_some() {
            return Err(format!("invalid_port_cell: {formal}"));
        }
    }
    if height == "1" && !grid.contains_key("vs") && cells.len() == 1 {
        let (&site, &raw) = cells.first_key_value().unwrap();
        let floating = direction == "input"
            && site.split_once(',').is_some_and(|(x, y)| {
                y == "0" && x.parse::<usize>().is_ok_and(|x| x > 0 && x < width)
            });
        let unused_pin = direction == "output" && site == "0,0";
        if floating || unused_pin {
            let category = if floating { "cl" } else { "ct" };
            let name = if floating { "c" } else { "a" };
            let cell = fields(raw, "ce")?;
            let op = fields(req(&cell, "op")?, category)?;
            let args = items(req(&cell, "args")?)?;
            let types = items(req(&op, "as")?)?;
            if cell.len() == 2
                && op.len() == 3
                && ld.expand(req(&op, "op")?)? == name
                && req(&op, "ct")? == "a"
                && args.len() == 1
                && ld.operand(args[0])? == reference
                && types.len() == 1
                && ld.expand(req(&fields(types[0], "as")?, "vt")?)? == "Abl"
            {
                let mut value =
                    segment(&format!("{direction}_grid_unconnected"), formal, "", vec![]);
                value["disconnected_cells"] = json!([site]);
                return Ok(value);
            }
        }
    }
    let mut steps = Vec::new();
    for step in mil::port_steps(ld, raw, code, direction, reference)
        .map_err(|e| format!("{formal}: {e}"))?
    {
        let (name, version, pulse) = super::model(&step)?;
        versions.insert(version);
        steps.push(super::encode_step(&step, name, version, pulse));
    }
    let mut result = segment(&format!("{direction}_grid"), formal, "", vec![]);
    result["grid"] = Value::Array(steps);
    Ok(result)
}

fn instruction_operand<'a>(
    entry: &'a MilEntry,
    operation_name: &str,
    expected_kind: &str,
    expected_logic: &str,
) -> Option<&'a str> {
    let MilEntry::Instruction {
        kind,
        operation,
        logic_type,
        condition,
        operands,
        operand_types,
        ..
    } = entry
    else {
        return None;
    };
    let [operand] = operands.as_slice() else {
        return None;
    };
    (kind == expected_kind
        && operation == operation_name
        && logic_type == expected_logic
        && condition == "a"
        && operand_types == &["Abl"])
        .then_some(operand)
}

/// GX Works3 uses a temporary BOOL for a contact/coil transfer and gates the
/// final MOV with the instance EN. Verify the whole sequence, then bind the two
/// screen cells using the equivalent contact/coil instructions.
fn enabled_grid_port<'a>(
    ld: &Template,
    raw: &str,
    code: &mut impl Iterator<Item = &'a MilEntry>,
    direction: &str,
    formal: &str,
    reference: &str,
    enable: &str,
    versions: &mut BTreeSet<&'static str>,
) -> Result<Value> {
    let invalid = || format!("invalid_enabled_grid: {formal}");
    let contact = code.next().ok_or_else(invalid)?;
    let store = code
        .next()
        .and_then(|entry| instruction_operand(entry, "OUT", "cl", ""))
        .filter(|operand| operand.starts_with("tl{id=_iid/") && operand.ends_with('}'))
        .ok_or_else(invalid)?;
    if code
        .next()
        .and_then(|entry| instruction_operand(entry, "A", "lct", "l"))
        != Some(enable)
    {
        return Err(invalid());
    }
    let Some(MilEntry::Instruction {
        position,
        kind,
        operation,
        logic_type,
        condition,
        operands,
        operand_types,
    }) = code.next()
    else {
        return Err(invalid());
    };
    let [source, target] = operands.as_slice() else {
        return Err(invalid());
    };
    if kind != "cl"
        || operation != "MOV"
        || !logic_type.is_empty()
        || condition != "a"
        || source != store
        || operand_types != &["Abl", "Abl"]
    {
        return Err(invalid());
    }
    let coil = MilEntry::Instruction {
        position: *position,
        kind: "cl".into(),
        operation: "OUT".into(),
        logic_type: String::new(),
        condition: "a".into(),
        operands: vec![target.clone()],
        operand_types: vec!["Abl".into()],
    };
    let mut transfer = [contact, &coil].into_iter();
    grid_port(
        ld,
        raw,
        &mut transfer,
        direction,
        formal,
        reference,
        versions,
    )
}

pub(super) fn bind(
    source: &str,
    mil_data: &str,
    fb: bool,
    symbols: &Symbols,
    versions: &mut BTreeSet<&'static str>,
) -> Result<Value> {
    let ld = Template::parse(source)?;
    let (root, declaration) = if fb { ("fbcs", "fb") } else { ("funcs", "fun") };
    let block = fields(&ld.body, root)?;
    let decl = fields(req(&block, declaration)?, declaration)?;
    let name = ld.expand(req(&decl, "dn")?)?;
    let instance = if fb {
        ld.expand(req(&decl, "in")?)?
    } else {
        String::new()
    };
    let entries = mil::mil_entries(mil_data)?;
    let mut code = entries
        .iter()
        .filter(|entry| matches!(entry, MilEntry::Instruction { .. }));
    let mut segments = Vec::new();
    let mut target = String::new();
    let mut tables = std::collections::BTreeSet::new();
    let mut enable = None;
    for (side, direction) in [("ig", "input"), ("og", "output")] {
        if side == "og" {
            let Some(MilEntry::Instruction {
                kind,
                operation,
                logic_type,
                condition,
                operands,
                operand_types,
                ..
            }) = code.next()
            else {
                return Err("call_missing".into());
            };
            let [operand] = operands.as_slice() else {
                return Err("call_operands_mismatch".into());
            };
            let (expected, typ) = if fb {
                ("FBCALL", "fb")
            } else {
                ("FUNCALL", "fun")
            };
            if kind != "cl"
                || operation != expected
                || !logic_type.is_empty()
                || condition != "a"
                || operand_types != &[typ]
            {
                return Err("call_instruction_mismatch".into());
            }
            if fb && operand != &instance {
                return Err(format!("call_instance_mismatch: {name}"));
            }
            target.clone_from(operand);
            segments.push(segment("call", "", "", vec![]));
        }
        for raw in items(block.get(side).unwrap_or(&"[]"))? {
            let storage = tag(raw)?;
            if !matches!(storage, "vag" | "cbag") {
                return Err(format!("unsupported_port: {}", tag(raw)?));
            }
            let port = fields(raw, storage)?;
            let formal = ld.operand(req(&port, "l")?)?;
            let declaration = symbols
                .declaration(&formal)
                .ok_or_else(|| format!("unknown_call_formal: {formal}"))?;
            tables.insert(declaration.table.as_str());
            let actual = port
                .get("v")
                .map(|v| ld.operand(v))
                .transpose()?
                .unwrap_or_default();
            let reference = if fb {
                format!("I{{b=l{{id={instance}}}:m=l{{id={formal}}}}}")
            } else {
                formal.clone()
            };
            if fb && declaration.row == -2 && direction == "input" {
                if enable.is_some()
                    || !segments.is_empty()
                    || storage != "cbag"
                    || declaration.name != "EN"
                    || !declaration.matches_code("Abl")
                    || port.len() != 2
                {
                    return Err("invalid_ld_fb_enable".into());
                }
                let mut segment = grid_port(
                    &ld,
                    req(&port, "fg")?,
                    &mut code,
                    direction,
                    &formal,
                    &reference,
                    versions,
                )?;
                let eno = format!(
                    "I{{b=l{{id={instance}}}:m=l{{id=_lid/{}/-3}}}}",
                    declaration.table
                );
                if code
                    .next()
                    .and_then(|entry| instruction_operand(entry, "OUT", "cl", ""))
                    != Some(eno.as_str())
                {
                    return Err("missing_ld_fb_eno_store".into());
                }
                let steps = segment["grid"]
                    .as_array_mut()
                    .ok_or("invalid_ld_fb_enable")?;
                let terminal = steps.pop().ok_or("invalid_ld_fb_enable")?;
                if terminal["operation"] != "OUT" || steps.is_empty() {
                    return Err("invalid_ld_fb_enable".into());
                }
                segment["kind"] = json!("enable_grid");
                segments.push(segment);
                enable = Some(reference);
                continue;
            }
            if fb && declaration.row == -3 && direction == "output" && enable.is_some() {
                if storage != "cbag"
                    || port.len() != 2
                    || declaration.name != "ENO"
                    || !declaration.matches_code("Abl")
                    || grid_port(
                        &ld,
                        req(&port, "fg")?,
                        &mut std::iter::empty(),
                        direction,
                        &formal,
                        &reference,
                        versions,
                    )?["kind"]
                        != "output_grid_unconnected"
                {
                    return Err("unsupported_ld_fb_eno_grid".into());
                }
                continue;
            }
            if storage == "cbag" {
                let class = if direction == "input" {
                    "VAR_INPUT"
                } else {
                    "VAR_OUTPUT"
                };
                let function_return = !fb
                    && direction == "output"
                    && declaration.row == -1
                    && declaration.name.eq_ignore_ascii_case(&name);
                let retained_output =
                    fb && direction == "output" && declaration.class == "VAR_OUTPUT_RETAIN";
                if !declaration.matches_code("Abl")
                    || (declaration.class != class
                        && declaration.class != "VAR_IN_OUT"
                        && !retained_output
                        && !function_return)
                    || port.len() != 2
                {
                    return Err(format!("invalid_port_grid: {formal}"));
                }
                let grid = req(&port, "fg")?;
                let segment = if let Some(enable) = enable.as_deref() {
                    enabled_grid_port(
                        &ld, grid, &mut code, direction, &formal, &reference, enable, versions,
                    )?
                } else {
                    grid_port(
                        &ld, grid, &mut code, direction, &formal, &reference, versions,
                    )?
                };
                segments.push(segment);
                continue;
            }
            let mut segment = value_port(
                &mut code,
                direction,
                &formal,
                &actual,
                &reference,
                enable.as_deref(),
            )?;
            if segment["instructions"][1]["operand_types"][0] == "Ass" {
                segment["string_capacity"] = json!(string_capacity(symbols, &formal, &actual)?);
            }
            segments.push(segment);
        }
    }
    if code.next().is_some() {
        return Err("mil_extra_operations".into());
    }
    let table = if fb {
        let instance_decl = symbols
            .declaration(&instance)
            .ok_or_else(|| format!("unknown_call_instance: {instance}"))?;
        if !instance_decl.type_name.eq_ignore_ascii_case(&name) {
            return Err(format!("call_instance_type_mismatch: {name}"));
        }
        instance_decl.target_table.as_deref()
    } else {
        let id = target
            .strip_prefix("e{id=_pouid/")
            .and_then(|s| s.strip_suffix('}'))
            .ok_or("call_target_mismatch")?;
        let pou = symbols
            .pou(id)
            .ok_or_else(|| format!("unknown_call_target: {id}"))?;
        if pou.kind != crate::symbols::PouKind::Function || !pou.name.eq_ignore_ascii_case(&name) {
            return Err(format!("call_function_name_mismatch: {name}"));
        }
        pou.table.as_deref()
    };
    if table.is_none() || tables.iter().any(|t| Some(*t) != table) || (!fb && tables.is_empty()) {
        return Err(format!("call_target_table_mismatch: {name}"));
    }
    Ok(
        json!({"kind":if fb {"FB"} else {"関数"}, "type_name":name, "target":target,
        "target_status":if fb {"fb_instance_equal"} else {"function_table_equal"}, "segments":segments}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_checks_the_parallel_wires_and_mil_logic() {
        // Two synthetic BOOL contacts in parallel feed one FB input.
        let source = concat!(
            "V1:0:fg{dim=6x2:es=[",
            "e{s=ce{op=cl{op=c:ct=a:as=[as{vt=Abl}]}:args=[I{b=l{id=_lid/1/1}:m=l{id=_lid/2/1}}]}:pos=1,0}:",
            "e{s=ce{op=ct{op=a:ct=a:as=[as{vt=Abl}]}:args=[d{s=M:a=0:vt=nn}]}:pos=0,0}:",
            "e{s=ce{op=ct{op=a:ct=a:as=[as{vt=Abl}]}:args=[d{s=M:a=1:vt=nn}]}:pos=0,1}",
            "]:vs=[v{pos=0,1}:v{pos=1,1}]}"
        );
        let mil = concat!(
            "V1:0:ms{el=[",
            "mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=M:a=0:vt=nn}]}:",
            "mc{op=lct{op=A:lt=o:ct=a:as=[as{vt=Abl}]}:as=[d{s=M:a=1:vt=nn}]}:",
            "mc{op=cl{op=OUT:ct=a:as=[as{vt=Abl}]}:as=[I{b=l{id=_lid/1/1}:m=l{id=_lid/2/1}}]}]}"
        );
        let check = |source: &str, mil_data: &str| -> Result<Value> {
            let ld = Template::parse(source)?;
            let entries = mil::mil_entries(mil_data)?;
            grid_port(
                &ld,
                &ld.body,
                &mut entries.iter(),
                "input",
                "_lid/2/1",
                "I{b=l{id=_lid/1/1}:m=l{id=_lid/2/1}}",
                &mut BTreeSet::new(),
            )
        };
        let port = check(source, mil).unwrap();
        assert_eq!(port["grid"][1]["cell"], "0,1");
        assert_eq!(port["grid"][1]["logic_type"], "o");
        assert!(check(&source.replace("v{pos=1,1}", "v{pos=2,1}"), mil).is_err());
        assert!(check(source, &mil.replace("lt=o", "lt=a")).is_err());
    }

    #[test]
    fn value_port_requires_exact_direction_and_transfer() {
        let data = "V1:0:ms{el=[mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=SM:a=400:t=TRUE:vt=nn}]}:mc{op=cl{op=MOV:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[d{s=D:a=42:vt=nn}:l{id=_lid/22/1}]}]}";
        let check = |raw: &str, direction: &str| {
            let entries = mil::mil_entries(raw).unwrap();
            value_port(
                &mut entries.iter(),
                direction,
                "_lid/22/1",
                "D42",
                "_lid/22/1",
                None,
            )
        };
        let port = check(data, "input").unwrap();
        assert_eq!(port["instructions"][1]["position"], 2);
        assert!(check(data, "output").is_err());
        assert!(check(&data.replace("op=MOV", "op=ADD"), "input").is_err());
        assert!(check(&data.replace("a=400", "a=401"), "input").is_err());
    }
}
