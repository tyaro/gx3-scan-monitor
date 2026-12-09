//! Bind scalar transfers to the same saved FB instance and call.
use super::{device_operand, Access};
use gx3sim_ir::{fbd::MilEntry as LdMilEntry, LdCall, TrialIr};
use gx3sim_reader::{CallablePou, MilEntry};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(super) struct Transfer<'a> {
    pub position: usize,
    pub formal: &'a str,
    direction: &'static str,
    pub actual: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    pub access: Access,
    pub mil_type: &'static str,
    wire_type: &'a str,
}

fn complete_inout(ports: &[Transfer<'_>]) -> bool {
    let mut pairs = BTreeMap::new();
    for port in ports.iter().filter(|port| port.direction == "inout") {
        let (actual, sides) = pairs.entry(port.formal).or_insert((port.actual, 0));
        if *actual != port.actual {
            return false;
        }
        *sides |= match port.access {
            Access::Read => 1,
            Access::Write => 2,
        };
    }
    pairs.values().all(|&(_, sides)| sides == 3)
}

fn instance_id(instance: &str) -> &str {
    instance
        .strip_prefix("l{id=")
        .and_then(|raw| raw.strip_suffix('}'))
        .unwrap_or(instance)
}

fn member_of<'a>(operand: &'a str, instance: &str) -> Option<&'a str> {
    let (base, formal) = operand
        .strip_prefix("I{b=l{id=")?
        .strip_suffix("}}")?
        .split_once("}:m=l{id=")?;
    (base == instance_id(instance)).then_some(formal)
}

fn transfer<'a>(
    ir: &TrialIr,
    owner: &CallablePou,
    instance: &str,
    position: usize,
    operands: &'a [String],
    types: &'a [String],
    access: Access,
) -> Option<Transfer<'a>> {
    let [source, target] = operands else {
        return None;
    };
    let [source_type, target_type] = types else {
        return None;
    };
    if source_type != target_type {
        return None;
    }
    let (actual, member) = match access {
        Access::Read => (source, target),
        Access::Write => (target, source),
    };
    let formal = member_of(member, instance)?;
    let (table, row) = formal.strip_prefix("_lid/")?.split_once('/')?;
    if table != owner.table {
        return None;
    }
    let row = row.parse::<i64>().ok()?;
    let class = ir
        .fbd
        .as_ref()?
        .table_classes
        .get(table)?
        .iter()
        .find(|(id, _)| *id == row)?
        .1
        .as_str();
    let direction = match (class, access) {
        ("VAR_INPUT", Access::Read) => "input",
        ("VAR_OUTPUT", Access::Write) => "output",
        ("VAR_IN_OUT", _) => "inout",
        _ => return None,
    };
    let (declared, dimensions) = ir.labels.declarations.get(formal)?;
    if !dimensions.is_empty() {
        return None;
    }
    let mil_type = match (*declared, source_type.as_str()) {
        (Some(1), "Abl") => "Abl",
        (Some(2), "A16") => "A16",
        (Some(4), "A16" | "A16s") => "A16s",
        (Some(5), "A32" | "A32s") => "A32s",
        (Some(6), "Ar32") => "Ar32",
        _ => return None,
    };
    Some(Transfer {
        position,
        formal,
        direction,
        actual,
        address: device_operand(ir, actual).and_then(|(area, start)| {
            gx3sim_reader::device::parse(&format!("{area}0")).map(|device| device.name_at(start))
        }),
        access,
        mil_type,
        wire_type: source_type,
    })
}

pub(super) fn ld<'a>(
    ir: &TrialIr,
    owner: &CallablePou,
    call: &'a LdCall,
) -> (Vec<Transfer<'a>>, bool) {
    let mut ports = Vec::new();
    let mut complete = true;
    for segment in &call.segments {
        let access = match segment.kind.as_str() {
            "input_value" => Access::Read,
            "output_value" => Access::Write,
            "call"
            | "input_unconnected"
            | "output_unconnected"
            | "input_grid_unconnected"
            | "output_grid_unconnected" => continue,
            _ => {
                complete = false;
                continue;
            }
        };
        let binding = segment.instructions.iter().find_map(|entry| {
            let LdMilEntry::Instruction(instruction) = entry else {
                return None;
            };
            if instruction.kind != "cl" || instruction.operation != "MOV" {
                return None;
            }
            transfer(
                ir,
                owner,
                &call.target,
                instruction.position,
                &instruction.operands,
                &instruction.operand_types,
                access,
            )
        });
        match binding {
            Some(binding)
                if binding.formal == segment.formal && binding.actual == segment.actual =>
            {
                ports.push(binding);
            }
            _ => complete = false,
        }
    }
    complete &= complete_inout(&ports);
    (ports, complete)
}

/// An unambiguous FB_START/FB_END frame with exactly one FBCALL.
pub(super) fn frames(entries: &[MilEntry]) -> BTreeMap<usize, &[MilEntry]> {
    let mut frames = BTreeMap::new();
    let mut start = None;
    let mut position = None;
    let mut depth = 0usize;
    for (index, entry) in entries.iter().enumerate() {
        match entry {
            MilEntry::Annotation { key, .. } if key == "@FE/FB_START" => {
                depth += 1;
                start = (depth == 1).then_some(index + 1);
                position = None;
            }
            MilEntry::Annotation { key, .. } if key == "@FE/FB_END" => {
                if depth == 1 {
                    if let (Some(start), Some(position)) = (start.take(), position.take()) {
                        frames.insert(position, &entries[start..index]);
                    }
                }
                depth = depth.saturating_sub(1);
            }
            MilEntry::Instruction {
                position: at,
                operation,
                ..
            } if operation == "FBCALL" && start.is_some() => {
                if position.replace(*at).is_some() {
                    start = None;
                }
            }
            _ => {}
        }
    }
    frames
}

pub(super) fn fbd<'a>(
    ir: &TrialIr,
    owner: &CallablePou,
    frame: &'a [MilEntry],
    call: usize,
    instance: &str,
) -> (Vec<Transfer<'a>>, bool) {
    let mut ports = Vec::new();
    let mut complete = true;
    for entry in frame {
        let MilEntry::Instruction {
            position,
            kind,
            operation,
            operands,
            operand_types,
            ..
        } = entry
        else {
            continue;
        };
        if *position == call
            || (kind == "lct" && operation == "A" && operands == &["d{s=SM:a=400:t=TRUE:vt=nn}"])
        {
            continue;
        }
        let access = if *position < call {
            Access::Read
        } else {
            Access::Write
        };
        if kind == "cl" && operation == "MOV" {
            if let Some(binding) = transfer(
                ir,
                owner,
                instance,
                *position,
                operands,
                operand_types,
                access,
            ) {
                ports.push(binding);
                continue;
            }
        }
        complete = false;
    }
    complete &= complete_inout(&ports);
    (ports, complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gx3sim_reader::Options;
    use std::path::Path;

    #[test]
    fn fbd_frames_keep_instances_and_signed_writebacks_separate() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/st-diagrams");
        let options = Options {
            tree_from: Some(root.join("companion.gx3")),
            ..Options::default()
        };
        let (_, mut ir) =
            gx3sim_reader::convert(&root.join("permit/converted.gx3"), &options).unwrap();
        ir.fbd
            .as_mut()
            .unwrap()
            .table_classes
            .insert("71".into(), vec![(1, "VAR_IN_OUT".into())]);
        ir.labels
            .declarations
            .insert("_lid/71/1".into(), (Some(5), vec![]));
        let owner = CallablePou {
            id: "1".into(),
            name: "Trial".into(),
            is_fb: true,
            table: "71".into(),
        };

        let mut entries = Vec::new();
        for (base, instance, actual, writeback) in [
            (0, "_lid/72/1", "D100", "D100"),
            (5, "_lid/72/2", "D102", "D102"),
            (10, "_lid/72/1", "D104", "D106"),
        ] {
            let member = format!("I{{b=l{{id={instance}}}:m=l{{id=_lid/71/1}}}}");
            let marker = |position, key: &str| MilEntry::Annotation {
                position,
                key: key.into(),
                parameters: vec![],
            };
            let instruction =
                |position, operation: &str, operands, operand_types| MilEntry::Instruction {
                    position,
                    kind: "cl".into(),
                    operation: operation.into(),
                    logic_type: String::new(),
                    condition: "a".into(),
                    operands,
                    operand_types,
                };
            entries.extend([
                marker(base + 1, "@FE/FB_START"),
                instruction(
                    base + 2,
                    "MOV",
                    vec![actual.into(), member.clone()],
                    vec!["A32".into(); 2],
                ),
                instruction(base + 3, "FBCALL", vec![instance.into()], vec!["fb".into()]),
                instruction(
                    base + 4,
                    "MOV",
                    vec![member, writeback.into()],
                    vec!["A32".into(); 2],
                ),
                marker(base + 5, "@FE/FB_END"),
            ]);
        }
        let frames = frames(&entries);
        assert_eq!(frames.len(), 3);
        for (position, instance, actual) in [(3, "_lid/72/1", "D100"), (8, "_lid/72/2", "D102")] {
            let (ports, complete) = fbd(&ir, &owner, frames[&position], position, instance);
            assert!(complete);
            assert_eq!(ports.len(), 2);
            assert!(ports
                .iter()
                .all(|port| port.actual == actual && port.mil_type == "A32s"));
        }
        assert!(!fbd(&ir, &owner, frames[&3], 3, "_lid/72/2").1);
        assert!(!fbd(&ir, &owner, frames[&13], 13, "_lid/72/1").1);
    }
}
