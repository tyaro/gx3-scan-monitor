//! Materialize an omitted ENO-to-EN connection between adjacent function frames.
//! Both frame boundaries must belong to the actual source blocks in StepInfo.
use super::{
    source::{Block, Diagram},
    Result,
};
use crate::{
    database::{Database, Value},
    mil::MilEntry,
    project::LdBlock,
    symbols::Symbols,
    Archive,
};
use std::collections::{BTreeMap, BTreeSet};

fn marker(e: &MilEntry, key: &str) -> bool {
    matches!(e,MilEntry::Annotation{key:k,parameters,..} if k==key && parameters.is_empty())
}
fn omitted(e: &MilEntry) -> bool {
    matches!(e,MilEntry::Instruction{kind,operation,logic_type,condition,..} if kind=="cl" && logic_type.is_empty() && condition=="a" && matches!(operation.as_str(),"MOV"|"FUNCALL"))
}
fn table<'a>(b: &Block, entries: &[MilEntry], symbols: &'a Symbols) -> Result<&'a str> {
    let mut candidates = BTreeSet::new();
    for e in entries {
        if let MilEntry::Instruction { operands, .. } = e {
            for raw in operands {
                if let Some(d) = symbols.declaration(raw) {
                    if symbols
                        .declaration(&format!("_lid/{}/-1", d.table))
                        .is_some_and(|r| r.name.eq_ignore_ascii_case(&b.name))
                    {
                        candidates.insert(d.table.as_str());
                    }
                }
            }
        }
    }
    if candidates.is_empty() {
        candidates.extend(symbols.declarations().filter_map(|(_, d)| {
            (d.row == -1 && d.name.eq_ignore_ascii_case(&b.name)).then_some(d.table.as_str())
        }));
    }
    if candidates.len() != 1 {
        return Err(format!(
            "cannot identify compact FBD formal table for {}",
            b.name
        ));
    }
    let table = *candidates.first().unwrap();
    for (r, p) in [(-2, "EN"), (-3, "ENO")] {
        if !symbols
            .declaration(&format!("_lid/{table}/{r}"))
            .is_some_and(|d| d.name.eq_ignore_ascii_case(p))
        {
            return Err(format!("missing compact {}.{p}", b.name));
        }
    }
    Ok(table)
}

fn bit(load: bool, table: &str, row: i64) -> MilEntry {
    MilEntry::Instruction {
        position: 0,
        kind: if load { "lct" } else { "cl" }.into(),
        operation: if load { "A" } else { "OUT" }.into(),
        logic_type: if load { "l" } else { "" }.into(),
        condition: "a".into(),
        operands: vec![format!("_lid/{table}/{row}")],
        operand_types: vec!["Abl".into()],
    }
}

pub(super) fn expand(
    entries: Vec<MilEntry>,
    d: &Diagram,
    sheet: &LdBlock,
    symbols: &Symbols,
    archive: &Archive,
    removed: &mut BTreeSet<usize>,
    actions: &mut BTreeMap<usize, serde_json::Value>,
) -> Result<Vec<MilEntry>> {
    if !entries
        .windows(3)
        .any(|w| marker(&w[0], "@FE/FUN_END") && marker(&w[1], "@FE/FUN_START") && omitted(&w[2]))
    {
        return Ok(entries);
    }
    let Some((step, id)) = &sheet.source_step else {
        return Err("missing StepInfo for adjacent FBD frames".into());
    };
    let macro_owner = if sheet.program_position == 0 {
        step.rsplit('/')
            .next()
            .and_then(|s| s.strip_suffix("_StepInfo.db"))
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or("invalid callable StepInfo identity")? as i64
    } else {
        0
    };
    let sites = Database::member(archive, step)?.query_params(
        "SELECT s.MilID,p.SourcePosition FROM T_Step s JOIN T_SourcePos p
         ON s.BlockID=p.BlockID AND s.MilID=p.MilID
         WHERE s.BlockID=? AND s.Pos=? AND s.ElementIDMacroFB=?",
        &[
            Value::Text(id.clone()),
            Value::Real(sheet.pos),
            Value::Integer(macro_owner),
        ],
    )?;
    let mut owners = BTreeMap::new();
    for site in sites {
        let index = site[0].integer().and_then(|n| usize::try_from(n).ok());
        let graphic = site[1]
            .text()
            .and_then(|s| s.strip_prefix("GraphicObjectId="))
            .and_then(|s| s.parse::<u32>().ok());
        if let Some((index, node)) = index.zip(graphic) {
            if owners.insert(index, node).is_some_and(|old| old != node) {
                return Err("ambiguous compact FBD source site".into());
            }
        }
    }
    let mut extra = BTreeMap::<usize, Vec<MilEntry>>::new();
    for (end, w) in entries.windows(3).enumerate() {
        if !marker(&w[0], "@FE/FUN_END") || !marker(&w[1], "@FE/FUN_START") || !omitted(&w[2]) {
            continue;
        }
        let Some((from, to)) = owners.get(&end).zip(owners.get(&(end + 1))) else {
            continue;
        };
        let Some((producer, consumer)) = d.blocks.get(from).zip(d.blocks.get(to)) else {
            continue;
        };
        if !consumer
            .inputs
            .get("EN")
            .and_then(Option::as_ref)
            .is_some_and(|r| r.source == *from && r.formal.as_deref() == Some("ENO"))
        {
            continue;
        }
        if d.negated_inputs.contains(&(*to, "EN".into())) || !producer.outputs.contains("ENO") {
            return Err("unsupported compact FBD enable connection".into());
        }
        let start = entries[..end]
            .iter()
            .rposition(|e| marker(e, "@FE/FUN_START"))
            .ok_or("missing previous FBD FUN_START")?;
        let close = end
            + 2
            + entries[end + 2..]
                .iter()
                .position(|e| marker(e, "@FE/FUN_END"))
                .ok_or("missing next FBD FUN_END")?;
        if owners.get(&start) != Some(from) || owners.get(&close) != Some(to) {
            return Err("FBD StepInfo frame owners differ".into());
        }
        let source = table(producer, &entries[start + 1..end], symbols)?;
        let target = table(consumer, &entries[end + 2..close], symbols)?;
        extra.entry(end).or_default().push(bit(true, source, -3));
        extra
            .entry(end + 2)
            .or_default()
            .extend([bit(false, target, -2), bit(false, target, -3)]);
    }
    if extra.is_empty() {
        return Ok(entries);
    }
    let mut result = Vec::new();
    let old_removed = std::mem::take(removed);
    let mut old_actions = std::mem::take(actions);
    for (i, e) in entries.into_iter().enumerate() {
        if let Some(new) = extra.remove(&i) {
            result.extend(new);
        }
        if old_removed.contains(&i) {
            removed.insert(result.len());
        }
        if let Some(body) = old_actions.remove(&(i + 1)) {
            actions.insert(result.len() + 1, body);
        }
        result.push(e);
    }
    for (i, e) in result.iter_mut().enumerate() {
        match e {
            MilEntry::Instruction { position, .. } | MilEntry::Annotation { position, .. } => {
                *position = i + 1
            }
        }
    }
    Ok(result)
}

#[cfg(all(test, gx3sim_private_regressions))]
mod tests {
    use super::*;

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/fbd/enable-1.rs"));
}
