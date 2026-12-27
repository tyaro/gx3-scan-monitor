//! Bind compiled call instructions to the label tables carried by the project.
use super::{calls::Bindings, VERSION};
use crate::{mil::MilEntry, project::Language, symbols::Symbols, Archive, Result};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::OnceLock};

pub(crate) fn registry() -> &'static Value {
    static REGISTRY: OnceLock<Value> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        serde_json::from_str(include_str!("frame_registry.json")).expect("valid FBD model registry")
    })
}

pub(super) fn ld_forms(saved: &[MilEntry]) -> Result<Vec<Value>> {
    let mut forms = Vec::new();
    for entry in saved {
        if let MilEntry::Instruction {
            position,
            kind,
            operation,
            condition,
            operand_types,
            ..
        } = entry
        {
            if kind == "cl" {
                let key = format!("{operation}|{condition}|{}", operand_types.join(","));
                if let Some(model) = registry()["forms"].get(key) {
                    forms.push(json!({"position":position,"operation":model[0],"model":model[1],"version":model[2]}));
                }
            }
        }
    }
    Ok(forms)
}

fn formal(raw: &str) -> Option<(&str, i64)> {
    let (table, row) = raw.strip_prefix("_lid/")?.split_once('/')?;
    table.parse::<u64>().ok()?;
    Some((table, row.parse().ok()?))
}

type Ports<'a> = BTreeMap<i64, &'a str>;
type Transfers<'a> = Vec<(i64, &'a str, usize)>;

fn word_constant(raw: &str) -> bool {
    let Some(fields) = raw.strip_prefix("c{").and_then(|s| s.strip_suffix('}')) else {
        return false;
    };
    let fields: BTreeMap<_, _> = fields
        .split(':')
        .filter_map(|field| field.split_once('='))
        .collect();
    matches!(fields.get("s"), Some(&"K_1" | &"H_1"))
        && fields
            .get("v")
            .and_then(|raw| raw.parse::<i32>().ok())
            .is_some_and(|n| (-32768..=65535).contains(&n))
}

fn function_model(
    name: &str,
    writes: &Ports<'_>,
    reads: &Ports<'_>,
    sources: &Transfers<'_>,
    targets: &Transfers<'_>,
) -> Result<Value> {
    let name = name.to_uppercase();
    let enabled = writes.contains_key(&-2) || writes.contains_key(&-3);
    let eno = reads.contains_key(&-3);
    if enabled && (writes.get(&-2) != Some(&"Abl") || writes.get(&-3) != Some(&"Abl"))
        || eno && reads[&-3] != "Abl"
    {
        return Err(format!("{name}: invalid EN/ENO types"));
    }
    let inputs: Vec<_> = writes
        .iter()
        .filter(|(r, _)| ![-2, -3].contains(r))
        .map(|(&r, &t)| (r, t))
        .collect();
    if inputs
        .iter()
        .enumerate()
        .any(|(n, (row, _))| *row != n as i64 + 1)
    {
        return Err(format!("{name}: noncontiguous function input rows"));
    }
    let mut types: Vec<_> = inputs.iter().map(|(_, t)| *t).collect();
    if matches!(name.as_str(), "OR" | "AND" | "ADD" | "MUL" | "MIN" | "MAX")
        && types.len() > 2
        && types.iter().all(|ty| ty == &types[0])
    {
        types.truncate(2);
    }
    let output = reads
        .iter()
        .filter(|(r, _)| **r != -3)
        .map(|(r, t)| format!("{r}:{t}"))
        .collect::<Vec<_>>()
        .join(",");
    let key = format!(
        "{name}|{}|{}|{}|{output}",
        types.join(","),
        u8::from(enabled),
        u8::from(eno)
    );
    let model = registry()["models"]
        .get(&key)
        .ok_or_else(|| format!("unsupported FBD function signature {key}"))?;
    if model[1] == true {
        for (r, _) in &inputs {
            if sources.iter().filter(|(row, _, _)| row == r).count() != 1 {
                return Err(format!("{name}: input row {r} requires one MOV actual"));
            }
        }
        if matches!(model[0].as_str(), Some("block_move" | "block_fill"))
            && !sources
                .iter()
                .any(|(row, raw, _)| *row == 2 && word_constant(raw))
        {
            return Err(format!("{name}: block size requires a word constant"));
        }
        let row = model[3][0][0].as_i64().ok_or("invalid bound output row")?;
        if targets.iter().filter(|(r, _, _)| *r == row).count() != 1 {
            return Err(format!("{name}: output row {row} requires one MOV actual"));
        }
    }
    Ok(
        json!({"name":name,"kind":model[0],"bound":model[1],"edge":model[2],"outputs":model[3],
        "inputs":inputs,"enable":enabled,"version":VERSION}),
    )
}

fn bind_function(entries: &[MilEntry], symbols: &Symbols, bindings: &mut Bindings) -> Result<()> {
    let mut table = None;
    let mut call = None;
    let mut writes = Ports::new();
    let mut reads = Ports::new();
    let mut sources = Vec::new();
    let mut targets = Vec::new();
    for entry in entries {
        let MilEntry::Instruction {
            position,
            operation,
            operands,
            operand_types,
            kind,
            condition,
            logic_type,
        } = entry
        else {
            continue;
        };
        if operation == "FBCALL" {
            return Err("FB call inside FUN frame".into());
        }
        if operation == "FUNCALL" {
            if kind != "cl"
                || condition != "a"
                || !logic_type.is_empty()
                || operand_types.as_slice() != ["fun"]
            {
                return Err("invalid FBD function call instruction".into());
            }
            let [raw] = operands.as_slice() else {
                return Err("invalid FUNCALL operands".into());
            };
            let pou = raw
                .strip_prefix("e{id=_pouid/")
                .and_then(|s| s.strip_suffix('}'))
                .filter(|s| s.parse::<u64>().is_ok())
                .ok_or("invalid FUNCALL POU id")?;
            if call.replace((*position, pou)).is_some() {
                return Err("multiple FUNCALL instructions in one frame".into());
            }
            continue;
        }
        let before = call.is_none();
        let (index, code) = match (operation.as_str(), before) {
            ("MOV" | "CML", _) if operand_types.len() == 2 && operands.len() == 2 => {
                let i = usize::from(before);
                (i, operand_types[i].as_str())
            }
            ("OUT", true) | ("A", false)
                if operand_types.as_slice() == ["Abl"] && operands.len() == 1 =>
            {
                (0, "Abl")
            }
            _ => continue,
        };
        let Some((id, row)) = formal(&operands[index]) else {
            continue;
        };
        if table.replace(id).is_some_and(|old| old != id) {
            return Err("multiple formal tables in FBD FUN frame".into());
        }
        if before {
            writes.insert(row, code);
        } else {
            reads.insert(row, code);
        }
        if operation == "MOV" {
            let actual = operands[1 - index].as_str();
            if before {
                sources.push((row, actual, *position));
            } else {
                targets.push((row, actual, *position));
            }
        }
    }
    let (position, pou) = call.ok_or("missing FUNCALL")?;
    let table = table.ok_or("missing FUNCALL formal table")?;
    let decl = symbols
        .declaration(&format!("_lid/{table}/-1"))
        .ok_or_else(|| format!("FBD function name absent for table {table}"))?;
    let model = if let Some(project) = symbols.pou(pou) {
        if project.kind != crate::symbols::PouKind::Function
            || project.table.as_deref() != Some(table)
        {
            return Err(format!("FUNCALL {pou} and formal table {table} disagree"));
        }
        Value::Null
    } else {
        function_model(&decl.name, &writes, &reads, &sources, &targets)?
    };
    bindings.table_names.insert(table.into(), decl.name.clone());
    bindings.functions.push(json!({"position":position,"pou_id":pou,"table":table,
        "writes":writes.into_iter().collect::<Vec<_>>(),"reads":reads.into_iter().collect::<Vec<_>>(),
        "sources":sources,"targets":targets,"stop":null,"model":model}));
    Ok(())
}

struct Instruction<'a> {
    position: usize,
    kind: &'a str,
    op: &'a str,
    logic: &'a str,
    condition: &'a str,
    operands: &'a [String],
    types: &'a [String],
}

impl<'a> Instruction<'a> {
    fn read(entry: &'a MilEntry) -> Option<Self> {
        let MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        } = entry
        else {
            return None;
        };
        Some(Self {
            position: *position,
            kind,
            op: operation,
            logic: logic_type,
            condition,
            operands,
            types: operand_types,
        })
    }

    fn bit(&self, op: &str) -> Option<&'a str> {
        if self.op == op
            && self.types == ["Abl"]
            && self.operands.len() == 1
            && self.condition == "a"
            && (op == "A" && self.kind == "lct" && self.logic == "l"
                || op == "OUT" && self.kind == "cl")
        {
            Some(&self.operands[0])
        } else {
            None
        }
    }
}

fn always(raw: &str) -> bool {
    matches!(raw, "SM400" | "d{s=SM:a=400:t=TRUE:vt=nn}")
}

fn bind_fb(
    entries: &[MilEntry],
    previous_load: Option<&str>,
    symbols: &Symbols,
    archive: &Archive,
    bindings: &mut Bindings,
) -> Result<()> {
    let instructions: Vec<_> = entries.iter().filter_map(Instruction::read).collect();
    let at = instructions
        .iter()
        .position(|i| i.op == "FBCALL")
        .ok_or("missing FBCALL")?;
    let call = &instructions[at];
    let [instance] = call.operands else {
        return Err("invalid FBCALL operand count".into());
    };
    if call.kind != "cl"
        || call.condition != "a"
        || !call.logic.is_empty()
        || call.types != ["fb"]
        || formal(instance).is_none()
    {
        return Err("invalid FBCALL instance".into());
    }
    let position = call.position;
    let prefix = format!("I{{b=l{{id={instance}}}:m=l{{id=");
    let member = |raw: &str| {
        raw.strip_prefix(&prefix)
            .and_then(|s| s.strip_suffix("}}"))
            .and_then(formal)
            .map(|(table, row)| (table.to_string(), row))
    };
    let mut before = &instructions[..at];
    let mut after = &instructions[at + 1..];
    let mut gate = None;
    if before.first().is_some_and(|op| op.op == "A") {
        let [load, en, eno, rest @ ..] = before else {
            return Err("incomplete enabled FB frame".into());
        };
        let en_raw = en.bit("OUT").ok_or("missing FB EN store")?;
        let eno_raw = eno.bit("OUT").ok_or("missing FB ENO store")?;
        let (table, row) = member(en_raw).ok_or("missing FB EN member")?;
        if load.bit("A").is_none() || row != -2 || member(eno_raw) != Some((table, -3)) {
            return Err("invalid FB enable members".into());
        }
        before = rest;
        gate = Some(eno_raw);
        if let [first, store, reload, ..] = after {
            if store.op == "OUT" {
                if first.bit("A") != Some(eno_raw)
                    || store.bit("OUT").is_none()
                    || reload.bit("A") != Some(en_raw)
                {
                    return Err("invalid FB ENO transfer".into());
                }
                after = &after[2..];
                gate = Some(en_raw);
            }
        }
    } else {
        if !previous_load.is_some_and(always) {
            return Err("missing unconditional load before FB frame".into());
        }
        if let [load, copy, ..] = after {
            if load.bit("A").is_some_and(always)
                && copy.op == "BMOV"
                && copy.kind == "cl"
                && registry()["forms"]
                    .get(format!("BMOV|{}|{}", copy.condition, copy.types.join(",")))
                    .is_some()
            {
                after = &after[2..];
            }
        }
    }
    let is_move = |i: &Instruction<'_>, index: usize| {
        i.op == "MOV"
            && i.operands.len() == 2
            && i.types.len() == 2
            && member(&i.operands[index]).is_some()
    };
    if before.iter().any(|i| !is_move(i, 1)) {
        return Err(format!("invalid input transfers of FB {instance}"));
    }
    if let Some((first, rest)) = after.split_first() {
        let load = first.bit("A").ok_or("missing FB output load")?;
        if !gate.map_or_else(|| always(load), |expected| load == expected)
            || rest.is_empty()
            || rest.iter().any(|i| !is_move(i, 0))
        {
            return Err(format!("invalid output transfers of FB {instance}"));
        }
    }
    let decl = symbols
        .declaration(instance)
        .filter(|d| d.type_id == 99)
        .ok_or_else(|| format!("missing FB instance {instance}"))?;
    let target = &decl.type_name;
    let kind = if let Some((id, pou)) = symbols.fb(target) {
        if decl.target_table.is_none() || decl.target_table != pou.table {
            return Err(format!("wrong formal table for FB {target}"));
        }
        match symbols.pou_language(archive, id)? {
            Language::Fbd => "fbd",
            Language::Ld => "ld",
            Language::St => "st",
            _ => return Err(format!("unknown language for FB {target}")),
        }
    } else if symbols
        .library_fb(target)
        .is_some_and(|(table, _)| decl.target_table.as_deref() == Some(table))
    {
        "library"
    } else {
        return Err(format!("unresolved FB type {target}"));
    };
    bindings
        .fb_instances
        .insert(instance.clone(), target.clone());
    bindings.fb_calls.push(
        json!({"position":position,"instance":instance,"kind":kind,"target":target,"stop":null}),
    );
    Ok(())
}

pub(super) fn bind(saved: &[MilEntry], symbols: &Symbols, archive: &Archive) -> Result<Bindings> {
    let mut bindings = Bindings::default();
    let mut frame = None;
    let mut previous_load = None;
    for (at, entry) in saved.iter().enumerate() {
        match entry {
            MilEntry::Annotation { key, .. }
                if matches!(key.as_str(), "@FE/FUN_START" | "@FE/FB_START") =>
            {
                if frame.replace((key == "@FE/FUN_START", at + 1)).is_some() {
                    return Err("nested FBD call annotations".into());
                }
            }
            MilEntry::Annotation { key, .. }
                if matches!(key.as_str(), "@FE/FUN_END" | "@FE/FB_END") =>
            {
                let (fun, start) = frame.take().ok_or("unmatched FBD call end")?;
                if fun != (key == "@FE/FUN_END") {
                    return Err("mismatched FBD call annotations".into());
                }
                if fun {
                    bind_function(&saved[start..at], symbols, &mut bindings)?;
                } else {
                    bind_fb(
                        &saved[start..at],
                        previous_load,
                        symbols,
                        archive,
                        &mut bindings,
                    )?;
                }
            }
            MilEntry::Instruction { operation, .. }
                if matches!(operation.as_str(), "FUNCALL" | "FBCALL") && frame.is_none() =>
            {
                return Err("FBD call outside its annotated frame".into())
            }
            MilEntry::Instruction {
                operation,
                operands,
                ..
            } if operation == "A" && !matches!(frame, Some((false, _))) => {
                previous_load = operands.first().map(String::as_str);
            }
            _ => {}
        }
    }
    if frame.is_some() {
        return Err("unterminated FBD call frame".into());
    }
    Ok(bindings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widened_variadic_inputs_preserve_all_rows() {
        let writes = [(1, "Ar32"), (2, "Ar32"), (3, "Ar32")]
            .into_iter()
            .collect();
        let reads = [(-1, "Ar32")].into_iter().collect();
        let model = function_model("ADD", &writes, &reads, &Vec::new(), &Vec::new()).unwrap();
        assert_eq!(
            model["inputs"],
            json!([[1, "Ar32"], [2, "Ar32"], [3, "Ar32"]])
        );
        let writes = [(1, "Ar32"), (2, "A32")].into_iter().collect();
        assert!(function_model("ADD", &writes, &reads, &Vec::new(), &Vec::new()).is_err());
    }
}
