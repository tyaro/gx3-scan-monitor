//! Bind scalar and array transfers to the same saved FB instance and call.
use super::{device_operand, Access};
use gx3sim_ir::{
    fbd::MilEntry as LdMilEntry, st::StCallBinding, CallSegment, LdCall, ModelBinding, TrialIr,
};
use gx3sim_reader::{CallablePou, MilEntry};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(super) struct Transfer<'a> {
    pub position: usize,
    pub formal: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    formal_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual_source_span: Option<[i64; 2]>,
    direction: &'static str,
    pub actual: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub array: Option<Array<'a>>,
    pub access: Access,
    pub mil_type: &'static str,
    wire_type: &'a str,
}

#[derive(Serialize)]
pub(super) struct Array<'a> {
    actual_label: &'a str,
    element_type: &'static str,
    lower_bound: i16,
    upper_bound: i16,
    elements: i64,
}

#[derive(Default)]
pub(super) struct LdPorts<'a> {
    pub transfers: Vec<Transfer<'a>>,
    pub networks: Vec<PinNetwork<'a>>,
    pub complete: bool,
}

#[derive(Serialize)]
pub(super) struct PinNetwork<'a> {
    pub formal: &'a str,
    pub role: &'static str,
    direction: &'static str,
    segment: usize,
    pub steps: Vec<NetworkStep<'a>>,
}

#[derive(Serialize)]
pub(super) struct NetworkStep<'a> {
    pub cell: &'a str,
    pub operation: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    logic: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    negated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operand: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access: Option<Access>,
    pub pin_endpoint: bool,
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

fn formal_class<'a>(ir: &'a TrialIr, owner: &CallablePou, formal: &str) -> Option<(i64, &'a str)> {
    let (table, row) = formal.strip_prefix("_lid/")?.split_once('/')?;
    if table != owner.table {
        return None;
    }
    let row = row.parse::<i64>().ok()?;
    let class = &ir
        .fbd
        .as_ref()?
        .table_classes
        .get(table)?
        .iter()
        .find(|(id, _)| *id == row)?
        .1;
    Some((row, class.as_str()))
}

fn direction(class: &str, access: Access) -> Option<&'static str> {
    match (class, access) {
        ("VAR_INPUT", Access::Read) => Some("input"),
        ("VAR_OUTPUT" | "VAR_OUTPUT_RETAIN", Access::Write) => Some("output"),
        ("VAR_IN_OUT", _) => Some("inout"),
        _ => None,
    }
}

fn address_name(ir: &TrialIr, operand: &str) -> Option<String> {
    let (area, start) = device_operand(ir, operand)?;
    gx3sim_reader::device::parse(&format!("{area}0")).map(|device| device.name_at(start))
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
    let (_, class) = formal_class(ir, owner, formal)?;
    let direction = direction(class, access)?;
    let (declared, dimensions) = ir.labels.declarations.get(formal)?;
    let (mil_type, array) = match dimensions.as_slice() {
        [] => {
            let mil_type = match (*declared, source_type.as_str()) {
                (Some(1), "Abl") => "Abl",
                (Some(2), "A16") => "A16",
                (Some(4), "A16" | "A16s") => "A16s",
                (Some(5), "A32" | "A32s") => "A32s",
                (Some(6), "Ar32") => "Ar32",
                _ => return None,
            };
            (mil_type, None)
        }
        [(first, count)] if direction == "inout" => {
            let actual_label = instance_id(actual);
            let (actual_type, actual_dimensions) = ir.labels.declarations.get(actual_label)?;
            if actual_type != declared || actual_dimensions != dimensions || *count <= 0 {
                return None;
            }
            let lower_bound = i16::try_from(*first).ok()?;
            let upper_bound = i16::try_from(first.checked_add(count - 1)?).ok()?;
            let (mil_type, element_type) = match (*declared, source_type.as_str()) {
                (Some(1), "A" | "Aba") => ("Abl", "bool"),
                (Some(2), "A" | "Awa") => ("A16", "word"),
                (Some(4), "A" | "Awa") => ("A16s", "int"),
                (Some(5), "A" | "Awa") => ("A32s", "dint"),
                (Some(6), "A" | "Awa") => ("Ar32", "real"),
                _ => return None,
            };
            (
                mil_type,
                Some(Array {
                    actual_label,
                    element_type,
                    lower_bound,
                    upper_bound,
                    elements: *count,
                }),
            )
        }
        _ => return None,
    };
    let address = if array.is_none() {
        address_name(ir, actual)
    } else {
        None
    };
    Some(Transfer {
        position,
        formal,
        formal_name: None,
        actual_source_span: None,
        direction,
        actual,
        address,
        array,
        access,
        mil_type,
        wire_type: source_type,
    })
}

fn network<'a>(
    ir: &TrialIr,
    owner: &CallablePou,
    call: &LdCall,
    index: usize,
    segment: &'a CallSegment,
) -> Option<PinNetwork<'a>> {
    let (row, class) = formal_class(ir, owner, &segment.formal)?;
    let declared = ir.labels.declarations.get(&segment.formal);
    let (role, direction) = match segment.kind.as_str() {
        "enable_grid" if row == -2 => ("enable", "enable"),
        "input_grid" | "output_grid" => {
            if !matches!(declared, Some((Some(1), dims)) if dims.is_empty()) {
                return None;
            }
            if segment.kind == "input_grid" {
                ("input", direction(class, Access::Read)?)
            } else {
                ("output", direction(class, Access::Write)?)
            }
        }
        _ => return None,
    };
    let mut steps = Vec::new();
    let mut endpoints = 0;
    let mut external_steps = 0;
    for instruction in segment.grid.as_ref()? {
        let ModelBinding::Bound { name, .. } = &instruction.model else {
            return None;
        };
        let (operand, access, logic, negated) = match (
            name.as_str(),
            instruction.operation.as_str(),
            instruction.operands.as_slice(),
        ) {
            ("contact", "A", [operand]) | ("negated_contact", "B", [operand])
                if operand.type_code == "Abl" =>
            {
                let logic = match instruction.logic_type.as_str() {
                    "l" => "load",
                    "a" => "and",
                    "o" => "or",
                    _ => return None,
                };
                (
                    Some(operand.operand.as_str()),
                    Some(Access::Read),
                    Some(logic),
                    Some(instruction.operation == "B"),
                )
            }
            ("coil", "OUT", [operand]) if operand.type_code == "Abl" => (
                Some(operand.operand.as_str()),
                Some(Access::Write),
                None,
                None,
            ),
            ("branch", "MPS" | "MRD" | "MPP" | "ANB" | "ORB", []) => (None, None, None, None),
            _ => return None,
        };
        let pin_endpoint = operand.is_some_and(|operand| {
            member_of(operand, &call.target) == Some(segment.formal.as_str())
        });
        if let Some(access) = access {
            match (role, pin_endpoint, access) {
                ("input", true, Access::Write) | ("output", true, Access::Read) => endpoints += 1,
                ("enable" | "input" | "output", false, Access::Read)
                | ("output", false, Access::Write) => external_steps += 1,
                _ => return None,
            }
        }
        steps.push(NetworkStep {
            cell: &instruction.cell,
            operation: &instruction.operation,
            logic,
            negated,
            operand,
            address: if pin_endpoint {
                None
            } else {
                operand.and_then(|raw| address_name(ir, raw))
            },
            access,
            pin_endpoint,
        });
    }
    let has_output_coil = steps
        .iter()
        .any(|step| !step.pin_endpoint && step.access == Some(Access::Write));
    if external_steps == 0
        || (role != "enable" && endpoints == 0)
        || (role == "output" && !has_output_coil)
    {
        return None;
    }
    Some(PinNetwork {
        formal: &segment.formal,
        role,
        direction,
        segment: index,
        steps,
    })
}

pub(super) fn ld<'a>(ir: &TrialIr, owner: &CallablePou, call: &'a LdCall) -> LdPorts<'a> {
    let mut ports = LdPorts {
        complete: true,
        ..LdPorts::default()
    };
    for (index, segment) in call.segments.iter().enumerate() {
        let access = match segment.kind.as_str() {
            "input_value" => Access::Read,
            "output_value" => Access::Write,
            "call"
            | "input_unconnected"
            | "output_unconnected"
            | "input_grid_unconnected"
            | "output_grid_unconnected" => continue,
            "enable_grid" | "input_grid" | "output_grid" => {
                if let Some(grid) = network(ir, owner, call, index, segment) {
                    ports.networks.push(grid);
                } else {
                    ports.complete = false;
                }
                continue;
            }
            _ => {
                ports.complete = false;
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
                ports.transfers.push(binding);
            }
            _ => ports.complete = false,
        }
    }
    ports.complete &= complete_inout(&ports.transfers);
    ports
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

pub(super) fn saved<'a>(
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
            logic_type,
            condition,
            operands,
            operand_types,
        } = entry
        else {
            continue;
        };
        if *position == call
            || (kind == "lct"
                && operation == "A"
                && logic_type == "l"
                && condition == "a"
                && operand_types == &["Abl"]
                && (operands == &["d{s=SM:a=400:t=TRUE:vt=nn}"] || operands == &["SM400"]))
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

pub(super) fn st<'a>(
    ir: &TrialIr,
    owner: &CallablePou,
    frame: &'a [MilEntry],
    position: usize,
    instance: &str,
    call: &'a StCallBinding,
) -> (Vec<Transfer<'a>>, bool) {
    if call.status != "bound"
        || call.callee_origin != "project_fb"
        || call.callee_pou != owner.id
        || call.callee_table != owner.table
        || call.fb_instance != instance_id(instance)
        || usize::try_from(call.funcall_position) != Ok(position)
    {
        return (vec![], false);
    }
    let mut expected = BTreeMap::new();
    for arg in &call.arguments {
        let access = match (arg.direction.as_str(), arg.post_move_position) {
            ("input", None) => Access::Read,
            ("output", None) => Access::Write,
            ("inout", Some(copy_back)) => {
                if expected.insert(copy_back, (arg, Access::Write)).is_some() {
                    return (vec![], false);
                }
                Access::Read
            }
            _ => return (vec![], false),
        };
        if expected.insert(arg.move_position, (arg, access)).is_some() {
            return (vec![], false);
        }
    }
    let (mut ports, mut complete) = saved(ir, owner, frame, position, instance);
    ports.retain_mut(|port| {
        let Ok(at) = i64::try_from(port.position) else {
            complete = false;
            return false;
        };
        let matches = expected.remove(&at).filter(|(arg, access)| {
            call.frame_start < at
                && at < call.frame_end
                && *access == port.access
                && port.direction == arg.direction
                && port.formal == format!("_lid/{}/{}", owner.table, arg.formal_row)
                && port.actual == arg.actual_operand
                && arg.move_types == [port.wire_type, port.wire_type]
        });
        if let Some((arg, _)) = matches {
            port.formal_name = Some(&arg.formal_name);
            port.actual_source_span = Some([arg.start, arg.end]);
            true
        } else {
            complete = false;
            false
        }
    });
    (ports, complete && expected.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gx3sim_reader::Options;
    use std::path::Path;

    #[test]
    fn ld_pin_network_preserves_parallel_negation_and_requires_the_call_pin() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/st-diagrams");
        let options = Options {
            tree_from: Some(root.join("companion.gx3")),
            ..Options::default()
        };
        let (_, mut ir) =
            gx3sim_reader::convert(&root.join("permit/converted.gx3"), &options).unwrap();
        let owner = CallablePou {
            id: "1".into(),
            name: "Trial".into(),
            is_fb: true,
            table: "71".into(),
        };
        ir.fbd
            .as_mut()
            .unwrap()
            .table_classes
            .insert("71".into(), vec![(-2, "".into()), (1, "VAR_IN_OUT".into())]);
        ir.labels
            .declarations
            .insert("_lid/71/1".into(), (Some(1), vec![]));
        let step = |cell: &str, op: &str, logic: &str, operand: &str, model: &str| {
            serde_json::json!({
                "cell":cell,"condition":"a","kind":"data","operation":op,"logic_type":logic,
                "ld_category":if op == "OUT" {"cl"} else {"ct"},
                "ld_operation":match op {"B"=>"b","OUT"=>"c",_=>"a"},
                "model":{"name":model,"version":"ld-contacts-provisional-1","pulse":false},
                "operands":[{"operand":operand,"type":"Abl"}]
            })
        };
        let pin = "I{b=l{id=_lid/72/2}:m=l{id=_lid/71/1}}";
        let segment = |kind, formal, grid| {
            serde_json::json!({
                "kind":kind, "formal":formal, "actual":"", "grid":grid,
                "instructions":[], "disconnected_cells":[]
            })
        };
        let mut call: LdCall = serde_json::from_value(serde_json::json!({
            "kind":"FB","type_name":"Trial","target":"_lid/72/2","target_status":"fb_instance_equal",
            "segments":[
                segment("enable_grid","_lid/71/-2",vec![
                    step("0,0","A","l","M100","contact"),
                    step("0,1","B","o","M102","negated_contact"),
                ]),
                segment("input_grid","_lid/71/1",vec![
                    step("0,0","A","l","M130","contact"),
                    step("1,0","OUT","",pin,"coil"),
                ]),
                segment("output_grid","_lid/71/1",vec![
                    step("0,0","A","l",pin,"contact"),
                    step("1,0","OUT","","M130","coil"),
                ]),
            ]
        })).unwrap();

        let ports = ld(&ir, &owner, &call);
        assert!(ports.complete);
        assert_eq!(ports.networks.len(), 3);
        let en = &ports.networks[0];
        assert_eq!(en.role, "enable");
        assert_eq!(
            (en.steps[1].logic, en.steps[1].negated),
            (Some("or"), Some(true))
        );
        assert!(ports.networks[1].steps[0].access == Some(Access::Read));
        assert!(ports.networks[1].steps[1].pin_endpoint);
        assert!(ports.networks[2].steps[1].access == Some(Access::Write));
        call.target = "_lid/72/3".into();
        let ports = ld(&ir, &owner, &call);
        assert!(!ports.complete);
        assert_eq!(ports.networks.len(), 1);
    }

    #[test]
    fn array_ports_require_equal_element_types_and_declared_bounds() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/st-diagrams");
        let options = Options {
            tree_from: Some(root.join("companion.gx3")),
            ..Options::default()
        };
        let (_, mut ir) =
            gx3sim_reader::convert(&root.join("permit/converted.gx3"), &options).unwrap();
        let owner = CallablePou {
            id: "1".into(),
            name: "Trial".into(),
            is_fb: true,
            table: "71".into(),
        };
        ir.fbd
            .as_mut()
            .unwrap()
            .table_classes
            .insert("71".into(), vec![(1, "VAR_IN_OUT".into())]);
        let actual = "_lid/72/1";
        let formal = "_lid/71/1";
        let operands = [
            actual.into(),
            "I{b=l{id=_lid/72/2}:m=l{id=_lid/71/1}}".into(),
        ];
        let numeric = ["Awa".into(), "Awa".into()];
        let boolean = ["Aba".into(), "Aba".into()];
        ir.labels
            .declarations
            .insert(formal.into(), (Some(6), vec![(-1, 3)]));
        ir.labels
            .declarations
            .insert(actual.into(), (Some(6), vec![(-1, 3)]));

        let proof = transfer(
            &ir,
            &owner,
            "_lid/72/2",
            2,
            &operands,
            &numeric,
            Access::Read,
        )
        .unwrap();
        let array = proof.array.unwrap();
        assert_eq!((array.actual_label, array.element_type), (actual, "real"));
        assert_eq!(
            (array.lower_bound, array.upper_bound, array.elements),
            (-1, 1, 3)
        );
        assert!(proof.address.is_none());

        ir.labels.declarations.get_mut(actual).unwrap().1 = vec![(0, 3)];
        assert!(transfer(
            &ir,
            &owner,
            "_lid/72/2",
            2,
            &operands,
            &numeric,
            Access::Read
        )
        .is_none());
        ir.labels
            .declarations
            .insert(actual.into(), (Some(5), vec![(-1, 3)]));
        assert!(transfer(
            &ir,
            &owner,
            "_lid/72/2",
            2,
            &operands,
            &numeric,
            Access::Read
        )
        .is_none());
        ir.labels
            .declarations
            .insert(formal.into(), (Some(1), vec![(-1, 3)]));
        ir.labels
            .declarations
            .insert(actual.into(), (Some(1), vec![(-1, 3)]));
        assert!(transfer(
            &ir,
            &owner,
            "_lid/72/2",
            2,
            &operands,
            &numeric,
            Access::Read
        )
        .is_none());
        assert!(transfer(
            &ir,
            &owner,
            "_lid/72/2",
            2,
            &operands,
            &boolean,
            Access::Read
        )
        .is_some());
    }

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
            let (ports, complete) = saved(&ir, &owner, frames[&position], position, instance);
            assert!(complete);
            assert_eq!(ports.len(), 2);
            assert!(ports
                .iter()
                .all(|port| port.actual == actual && port.mil_type == "A32s"));
        }
        assert!(!saved(&ir, &owner, frames[&3], 3, "_lid/72/2").1);
        assert!(!saved(&ir, &owner, frames[&13], 13, "_lid/72/1").1);

        let mut bound: StCallBinding = serde_json::from_value(serde_json::json!({
            "fb_instance":"_lid/72/1", "fb_type":"Trial", "start":0, "end":31,
            "callee":"Probe", "status":"bound", "reason":"", "callee_table":"71",
            "frame_start":1, "funcall_position":3, "frame_end":5,
            "arguments":[{
                "index":0, "kind":"argument", "formal_name_written":"Value",
                "start":19, "end":23, "direction":"inout", "formal_row":1,
                "formal_name":"Value", "formal_class":"VAR_IN_OUT",
                "move_position":2, "post_move_position":4, "actual_operand":"D100",
                "actual_source":[], "move_types":["A32","A32"]
            }],
            "result_reads":[], "formal_rows":[1], "result_uses":[], "result_types":[],
            "callee_pou":"1", "callee_origin":"project_fb", "eno_reads":[], "eno_types":[]
        }))
        .unwrap();
        let (ports, complete) = st(&ir, &owner, frames[&3], 3, "_lid/72/1", &bound);
        assert!(complete);
        assert_eq!(ports[1].formal_name, Some("Value"));
        assert_eq!(ports[1].actual_source_span, Some([19, 23]));
        bound.arguments[0].post_move_position = Some(6);
        let (ports, complete) = st(&ir, &owner, frames[&3], 3, "_lid/72/1", &bound);
        assert!(!complete);
        assert!(ports.iter().all(|port| port.access == Access::Read));
    }
}
