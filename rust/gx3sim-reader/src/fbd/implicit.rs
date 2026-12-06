//! Match implicit INT-to-REAL MIL frames to their direct source wires.
use super::{
    frames,
    source::{Block, Connection, Diagram},
    wiring,
};
use crate::{mil::MilEntry, symbols::Symbols, Archive, Result};
use std::collections::{BTreeMap, BTreeSet};

fn marker(entry: &MilEntry, expected: &str) -> bool {
    matches!(entry, MilEntry::Annotation {key,parameters,..}
        if key == expected && parameters.is_empty())
}

fn always(entry: &MilEntry) -> bool {
    matches!(entry, MilEntry::Instruction {
        kind,operation,logic_type,condition,operands,operand_types,..
    } if kind == "lct" && operation == "A" && logic_type == "l" && condition == "a"
        && operand_types == &["Abl"] && matches!(operands.as_slice(), [a]
            if a == "SM400" || a == "d{s=SM:a=400:t=TRUE:vt=nn}"))
}

fn is_diagnostic(entry: &MilEntry) -> bool {
    matches!(entry, MilEntry::Annotation {key,..} if key == "@BE/ERROR")
}

/// The proof uses a rail before each verified frame. The executable row needs
/// only the initial load, as each result transfer already reloads that rail.
pub(super) fn materialize(
    entries: &[MilEntry],
    diagram: &mut Diagram,
    symbols: &Symbols,
    scope: &str,
    archive: &Archive,
) -> Result<Option<(Vec<MilEntry>, BTreeSet<usize>)>> {
    if !matches!(entries.first(), Some(MilEntry::Annotation {key,..}) if key=="@FE/BODYSTART")
        || !entries.get(1).is_some_and(is_diagnostic)
    {
        return Ok(None);
    }
    let bindings = frames::bind(entries, symbols, archive)?;
    let mut calls = bindings.functions.iter();
    let mut rows = Vec::new();
    let mut i = 1;
    let mut diagnostics = BTreeSet::new();
    while let Some(MilEntry::Annotation {
        key,
        parameters,
        position,
    }) = entries.get(i)
    {
        if key != "@BE/ERROR" {
            break;
        }
        let tokens: BTreeMap<_, _> = parameters
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let f = calls
            .next()
            .ok_or("implicit FBD diagnostic without its call")?;
        let table = f["table"]
            .as_str()
            .ok_or("implicit FBD call without label table")?;
        let from = symbols
            .declaration(&format!("_lid/{table}/1"))
            .ok_or("implicit FBD input declaration missing")?;
        let to = symbols
            .declaration(&format!("_lid/{table}/-1"))
            .ok_or("implicit FBD result declaration missing")?;
        let group = entries
            .get(i + 1..i + 7)
            .ok_or("incomplete implicit FBD conversion frame")?;
        let [start, _, _, load, _, end] = group else {
            unreachable!()
        };
        let source = &f["sources"];
        let target = &f["targets"];
        if tokens.len() != parameters.len()
            || tokens.get("CODE") != Some(&"285618128")
            || tokens.get("TOKEN1") != Some(&"INT")
            || tokens.get("TOKEN2") != Some(&"REAL")
            || f["model"]["name"] != "INT_TO_REAL"
            || f["model"]["enable"] != false
            || f["writes"] != serde_json::json!([[1, "A16"]])
            || f["reads"] != serde_json::json!([[-1, "Ar32"]])
            || source.as_array().is_none_or(|v| v.len() != 1)
            || target.as_array().is_none_or(|v| v.len() != 1)
            || !marker(start, "@FE/FUN_START")
            || !marker(end, "@FE/FUN_END")
            || !always(load)
        {
            return Err("unproven implicit FBD INT_TO_REAL frame".into());
        }
        let operand = source[0][1].as_str().ok_or("invalid implicit FBD actual")?;
        let temp = target[0][1]
            .as_str()
            .filter(|raw| {
                raw.strip_prefix("tl{id=_iid/")
                    .and_then(|s| s.strip_suffix('}'))
                    .is_some_and(|id| id.parse::<u32>().is_ok())
            })
            .ok_or("invalid implicit FBD result temporary")?;
        if rows.iter().any(|(prior, _, _, _)| *prior == temp) {
            return Err("duplicate implicit FBD result temporary".into());
        }
        diagnostics.insert(*position);
        rows.push((
            temp,
            wiring::actual(operand, symbols, scope)?,
            from.name.clone(),
            to.name.clone(),
        ));
        i += 7;
    }
    if !entries.get(i).is_some_and(always)
        || !entries
            .get(i + 1)
            .is_some_and(|e| marker(e, "@FE/FUN_START"))
    {
        return Err("implicit FBD conversions lack their receiving frame".into());
    }
    let receiver = calls.next().ok_or("missing implicit FBD receiver")?;
    let table = receiver["table"]
        .as_str()
        .ok_or("implicit FBD receiver without table")?;
    let name = bindings
        .table_names
        .get(table)
        .ok_or("implicit FBD receiver without name")?;
    let mut blocks = diagram
        .blocks
        .iter()
        .filter(|(_, b)| b.name.eq_ignore_ascii_case(name));
    let (&receiver_id, receiver_block) = blocks
        .next()
        .ok_or("implicit FBD receiver not on diagram")?;
    if blocks.next().is_some() {
        return Err("ambiguous implicit FBD receiver in diagram".into());
    }
    let sources = receiver["sources"]
        .as_array()
        .ok_or("missing implicit FBD actuals")?;
    let writes = receiver["writes"]
        .as_array()
        .ok_or("missing implicit FBD port types")?;
    let mut pins = Vec::new();
    let mut seen_pins = BTreeSet::new();
    for (temp, operand, input, output) in rows {
        let mut transfers = sources.iter().filter(|entry| entry[1] == temp);
        let row = transfers
            .next()
            .and_then(|entry| entry[0].as_i64())
            .ok_or("implicit FBD result is unused")?;
        if transfers.next().is_some() || !writes.contains(&serde_json::json!([row, "Ar32"])) {
            return Err("implicit FBD result has ambiguous or non-REAL receiver".into());
        }
        let port = symbols
            .declaration(&format!("_lid/{table}/{row}"))
            .ok_or("implicit FBD receiver port not declared")?;
        let port = receiver_block
            .inputs
            .keys()
            .find(|pin| pin.eq_ignore_ascii_case(&port.name))
            .ok_or("implicit FBD receiver port not on diagram")?;
        let wire = receiver_block.inputs[port]
            .as_ref()
            .filter(|wire| wire.formal.is_none())
            .ok_or("implicit FBD conversion input is not a direct diagram wire")?;
        let source = diagram
            .variables
            .get(&wire.source)
            .filter(|var| var.input)
            .and_then(|var| var.expression.as_deref())
            .ok_or("implicit FBD wire lacks source")?;
        if !source.eq_ignore_ascii_case(&operand)
            || diagram
                .negated_inputs
                .contains(&(receiver_id, port.clone()))
            || !seen_pins.insert(port.clone())
        {
            return Err("implicit FBD source wire differs from MIL".into());
        }
        pins.push((port.clone(), wire.clone(), input, output));
    }
    let mut id = diagram
        .variables
        .keys()
        .chain(diagram.blocks.keys())
        .copied()
        .max()
        .unwrap_or(0);
    for (port, wire, input, output) in pins {
        id = id.checked_add(1).ok_or("implicit FBD node ID overflow")?;
        diagram.blocks.insert(
            id,
            Block {
                name: "INT_TO_REAL".into(),
                order: 1,
                inputs: BTreeMap::from([(input, Some(wire))]),
                outputs: BTreeSet::from([output.clone()]),
                ..Block::default()
            },
        );
        diagram.blocks.get_mut(&receiver_id).unwrap().inputs.insert(
            port,
            Some(Connection {
                source: id,
                formal: Some(output),
            }),
        );
    }
    let proof = entries
        .iter()
        .cloned()
        .map(|entry| match entry {
            MilEntry::Annotation { position, .. } if diagnostics.contains(&position) => {
                rail(position)
            }
            other => other,
        })
        .collect();
    Ok(Some((proof, diagnostics)))
}

pub(super) fn runtime(entries: &[MilEntry], diagnostics: &BTreeSet<usize>) -> Vec<MilEntry> {
    entries
        .iter()
        .cloned()
        .filter_map(|entry| match entry {
            MilEntry::Annotation { position, .. } if diagnostics.contains(&position) => {
                (diagnostics.first() == Some(&position)).then(|| rail(position))
            }
            other => Some(other),
        })
        .collect()
}

fn rail(position: usize) -> MilEntry {
    MilEntry::Instruction {
        position,
        kind: "lct".into(),
        operation: "A".into(),
        logic_type: "l".into(),
        condition: "a".into(),
        operands: vec!["SM400".into()],
        operand_types: vec!["Abl".into()],
    }
}

#[cfg(all(test, gx3sim_private_regressions))]
mod tests {
    use super::*;

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/fbd/implicit-1.rs"));
}
