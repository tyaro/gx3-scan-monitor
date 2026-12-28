//! Read-only validation of an explicitly declared equipment interface.
mod addressing;
mod fb_ports;
mod runtime;
mod subroutine;

use gx3sim_ir::{Instruction, ModelBinding, TrialIr};
use gx3sim_reader::{device, project::Language, MilEntry, Options, SheetMil};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    version: u32,
    signals: Vec<Signal>,
    #[serde(default)]
    trial: Option<runtime::Settings>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signal {
    id: String,
    address: String,
    #[serde(rename = "type")]
    kind: Kind,
    direction: Direction,
    #[serde(default)]
    maintenance: bool,
    #[serde(default)]
    monitor: bool,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Bool,
    Int,
    Dint,
    Real,
}

impl Kind {
    fn from_mil(code: &str) -> Option<Self> {
        match code {
            "Abl" => Some(Self::Bool),
            "A16s" => Some(Self::Int),
            "A32s" => Some(Self::Dint),
            "Ar32" => Some(Self::Real),
            _ => None,
        }
    }

    /// Typed codes must match exactly; untyped A16 / A32 do not fix a type.
    fn accepts_mil(self, code: &str) -> bool {
        match code {
            "A16" => self == Self::Int,
            "A32" => matches!(self, Self::Dint | Self::Real),
            _ => Self::from_mil(code) == Some(self),
        }
    }

    fn words(self) -> u32 {
        if matches!(self, Self::Dint | Self::Real) {
            2
        } else {
            1
        }
    }

    fn hub_type(self) -> &'static str {
        match self {
            Self::Bool => "bit",
            Self::Int => "i16",
            Self::Dint => "i32",
            Self::Real => "f32",
        }
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Direction {
    FromPlc,
    ToPlc,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
enum Access {
    Read,
    Write,
}

#[derive(Clone, Copy, Serialize)]
struct Location<'a> {
    sheet: &'a gx3sim_ir::Key,
    program: Option<&'a str>,
    block: Option<&'a str>,
    language: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pou_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cell: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mil_position: Option<usize>,
}

#[derive(Serialize)]
struct Site<'a> {
    #[serde(flatten)]
    location: Location<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fb_port: Option<PortRef<'a>>,
    /// The instruction in the subroutine that uses this call argument.
    #[serde(skip_serializing_if = "Option::is_none")]
    subroutine: Option<subroutine::SubroutineRef<'a>>,
    operation: &'a str,
    operand: &'a str,
    mil_type: &'a str,
    access: Access,
}

#[derive(Serialize)]
struct PortRef<'a> {
    instance: &'a str,
    formal: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<&'static str>,
}

#[derive(Serialize)]
struct Use<'a> {
    #[serde(flatten)]
    site: Site<'a>,
    start: u32,
    end: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    word_bit: Option<u8>,
}

#[derive(Serialize)]
struct IndirectUse<'a> {
    #[serde(flatten)]
    site: Site<'a>,
    addressing: addressing::Indirect,
}

fn operand_words(code: &str) -> Option<u32> {
    match code {
        "Abl" | "A16" | "A16s" | "A16u" => Some(1),
        "A32" | "A32s" | "A32u" | "Ar32" => Some(2),
        _ => None,
    }
}

fn operand_access(instruction: &Instruction) -> Option<&'static [Access]> {
    use Access::{Read, Write};
    let ModelBinding::Bound { name, .. } = &instruction.model else {
        return None;
    };
    match (
        name.as_str(),
        instruction.operation.as_str(),
        instruction.operands.len(),
    ) {
        ("contact", "A", 1) | ("negated_contact", "B", 1) => Some(&[Read]),
        ("coil", "OUT", 1) | (_, "SET" | "RST", 1)
            if instruction.operands[0].type_code == "Abl" =>
        {
            Some(&[Write])
        }
        ("transfer", "MOV", 2) | ("convert" | "cpu_conversion", "INT2INT", 2) => {
            Some(&[Read, Write])
        }
        ("arithmetic", "AddOpe" | "SubOpe" | "MulOpe", 3) => Some(&[Read, Read, Write]),
        ("limit", "LIMIT", 4) => Some(&[Read, Read, Read, Write]),
        ("subroutine_return", "RET", 0) => Some(&[]),
        _ => None,
    }
}

fn mixed_access(kind: &str, operation: &str, types: &[String]) -> Option<&'static [Access]> {
    use Access::{Read, Write};
    match (kind, operation, types) {
        ("lct", "A" | "B", [bit]) if bit == "Abl" => Some(&[Read]),
        ("cl", "OUT" | "SET" | "RST", [bit]) if bit == "Abl" => Some(&[Write]),
        ("cl", "MOV" | "BitNotOp", [source, target])
        | ("m", "StNotOp" | "StNegOp", [source, target])
            if source == target =>
        {
            Some(&[Read, Write])
        }
        ("cl", "BitAndOp" | "BitOrOp" | "BitXorOp", [a, b, output])
        | (
            "m",
            "StAddOp" | "StSubOp" | "StMulOp" | "AddOpe" | "SubOpe" | "MulOpe",
            [a, b, output],
        ) if a == b && a == output => Some(&[Read, Read, Write]),
        ("cl", "LIMIT", [lo, hi, input, dest])
            if matches!(lo.as_str(), "A16s" | "A32s" | "A16u" | "A32u")
                && lo == hi
                && lo == input
                && lo == dest =>
        {
            Some(&[Read, Read, Read, Write])
        }
        ("cl", "END" | "RET" | "NOP", []) => Some(&[]),
        _ => None,
    }
}

fn raw_device(operand: &str) -> Option<(&str, u32)> {
    let mut fields = operand.strip_prefix("d{s=")?.strip_suffix('}')?.split(':');
    let area = fields.next()?;
    let start = fields.next()?.strip_prefix("a=")?.parse::<u32>().ok()?;
    // The typed view can carry a display label before its vt field. Direct
    // devices have no index or member nodes.
    let view = match (fields.next()?, fields.next(), fields.next()) {
        (view, None, None) => view,
        (text, Some(view), None) if text.starts_with("t=") => view,
        _ => return None,
    };
    if !matches!(view, "vt=nn" | "vt=d" | "vt=ud" | "vt=r" | "vt=u") {
        return None;
    }
    if device::parse(&format!("{area}0"))?.area != area {
        return None;
    }
    Some((area, start))
}

#[derive(Default)]
struct UseIndex<'a> {
    fixed: BTreeMap<(String, u32), Vec<Use<'a>>>,
    indirect: Vec<IndirectUse<'a>>,
}

fn device_operand<'a>(ir: &'a TrialIr, operand: &'a str) -> Option<(&'a str, u32)> {
    device::parse(operand)
        .map(|device| (device.area, device.address))
        .or_else(|| raw_device(operand))
        .or_else(|| {
            gx3sim_ir::alias::assigned(&ir.label_device_aliases, operand)
                .map(|(area, start)| (area.as_str(), *start))
        })
}

fn operand_target<'a>(ir: &'a TrialIr, operand: &'a str) -> Option<addressing::Address<'a>> {
    addressing::written(operand)
        .or_else(|| addressing::mil_word_bit(operand))
        .or_else(|| {
            let (area, start, bit) = gx3sim_ir::alias::assigned(&ir.label_bit_aliases, operand)?;
            Some(addressing::Address { area, start: *start, word_bit: Some(*bit) })
        })
        .or_else(|| {
            let (area, start) = device_operand(ir, operand)?;
            Some(addressing::Address {
                area,
                start,
                word_bit: None,
            })
        })
}

/// The device and the last word of a fixed operand of this type.
fn fixed_target<'a>(
    ir: &'a TrialIr,
    operand: &'a str,
    mil_type: &str,
) -> Option<(addressing::Address<'a>, u32)> {
    let target = operand_target(ir, operand)?;
    if target.word_bit.is_some() && mil_type != "Abl" {
        return None;
    }
    let end = target.start.checked_add(operand_words(mil_type)? - 1)?;
    Some((target, end))
}

/// A constant or a local variable has no device to report.
fn without_device(operand: &str) -> bool {
    operand.starts_with("c{") || operand.starts_with("tl{id=_iid/")
}

/// Whether `record` can account for the operand.
fn operand_readable(ir: &TrialIr, operand: &str, mil_type: &str) -> bool {
    without_device(operand) || fixed_target(ir, operand, mil_type).is_some()
}

fn record<'a>(ir: &TrialIr, uses: &mut UseIndex<'a>, usage: Site<'a>) -> bool {
    if without_device(usage.operand) {
        return true;
    }
    let Some((target, end)) = fixed_target(ir, usage.operand, usage.mil_type) else {
        if let Some(addressing) = addressing::indirect(usage.operand) {
            uses.indirect.push(IndirectUse {
                site: usage,
                addressing,
            });
        }
        return false;
    };
    let addressing::Address {
        area,
        start,
        word_bit,
    } = target;
    uses.fixed
        .entry((area.to_owned(), start))
        .or_default()
        .push(Use {
            site: usage,
            start,
            end,
            word_bit,
        });
    true
}

fn record_ports<'a>(
    ir: &TrialIr,
    uses: &mut UseIndex<'a>,
    location: Location<'a>,
    instance: &'a str,
    ports: &[fb_ports::Transfer<'a>],
) -> bool {
    let mut all_resolved = true;
    for port in ports {
        if port.array.is_some() {
            // A proved array transfer identifies the label, not a physical
            // allocation. Never treat the array's first element as a scalar.
            all_resolved = false;
            continue;
        }
        let resolved = record(
            ir,
            uses,
            Site {
                location: Location {
                    mil_position: Some(port.position),
                    ..location
                },
                fb_port: Some(PortRef {
                    instance,
                    formal: port.formal,
                    role: None,
                }),
                subroutine: None,
                operation: "MOV",
                operand: port.actual,
                mil_type: port.mil_type,
                access: port.access,
            },
        );
        all_resolved &= resolved && !port.actual.starts_with("tl{id=_iid/");
    }
    all_resolved
}

fn record_networks<'a>(
    ir: &TrialIr,
    uses: &mut UseIndex<'a>,
    location: Location<'a>,
    instance: &'a str,
    networks: &[fb_ports::PinNetwork<'a>],
) -> bool {
    let mut all_resolved = true;
    for network in networks {
        for step in network.steps.iter().filter(|step| !step.pin_endpoint) {
            if let (Some(operand), Some(access)) = (step.operand, step.access) {
                all_resolved &= record(
                    ir,
                    uses,
                    Site {
                        location: Location {
                            cell: Some(step.cell),
                            ..location
                        },
                        fb_port: Some(PortRef {
                            instance,
                            formal: network.formal,
                            role: Some(network.role),
                        }),
                        subroutine: None,
                        operation: step.operation,
                        operand,
                        mil_type: "Abl",
                        access,
                    },
                );
            }
        }
    }
    all_resolved
}

fn report(ir: &TrialIr, compiled: &[SheetMil], definition: Definition) -> Result<Value, String> {
    if definition.version != 1 || definition.signals.is_empty() || definition.signals.len() > 2048 {
        return Err("外部IF定義は version 1 で、信号数は1～2048件を指定してください".into());
    }
    for signal in &definition.signals {
        if signal.monitor && signal.direction != Direction::ToPlc {
            return Err(format!(
                "外部IF定義の信号 {} は monitor: true を to_plc 以外に指定できません",
                signal.id
            ));
        }
        if signal.monitor && signal.maintenance {
            return Err(format!(
                "外部IF定義の信号 {} は monitor と maintenance を併用できません",
                signal.id
            ));
        }
    }
    let mut incomplete = BTreeSet::new();
    if ir.rows.is_empty() && compiled.is_empty() {
        incomplete.insert("no_supported_sheets");
    }
    let mut uses = UseIndex::default();
    let sheets = ir
        .plan
        .sheets
        .iter()
        .map(|sheet| (&sheet.key, sheet))
        .collect::<BTreeMap<_, _>>();
    let sheet_owners = compiled
        .iter()
        .filter_map(|body| Some((&body.key, body.owner.as_ref()?)))
        .collect::<BTreeMap<_, _>>();
    let owners = sheet_owners
        .values()
        .map(|owner| (owner.id.as_str(), *owner))
        .collect::<BTreeMap<_, _>>();
    let fb_ids = owners
        .values()
        .filter(|owner| owner.is_fb)
        .map(|owner| (owner.name.to_ascii_uppercase(), owner.id.as_str()))
        .collect::<BTreeMap<_, _>>();
    let mut calls = Vec::new();
    if ir
        .plan
        .sheets
        .iter()
        .any(|sheet| !matches!(sheet.language.as_str(), "LD" | "ST" | "FBD"))
        || ir.sfc.is_some()
    {
        incomplete.insert("unsupported_languages");
    }
    if !ir.plan.not_run.is_empty()
        || !ir.plan.skipped_programs.is_empty()
        || ir.plan.other_languages.values().any(|count| *count != 0)
    {
        incomplete.insert("unanalysed_programs");
    }
    let subroutines = subroutine::Subroutines::new(ir);
    for row in &ir.rows {
        let sheet = sheets.get(&row.key);
        let owner = sheet_owners.get(&row.key);
        let program = sheet.and_then(|entry| entry.program_name.as_deref());
        let block = owner
            .map(|owner| owner.name.as_str())
            .or_else(|| sheet.and_then(|entry| entry.block_name.as_deref()));
        let caller_pou_id = owner.map(|owner| owner.id.as_str());
        let location = Location {
            sheet: &row.key,
            program,
            block,
            language: "LD",
            pou_id: caller_pou_id,
            cell: None,
            mil_position: None,
        };
        if row.stop.is_some() {
            incomplete.insert("unanalysed_ld_rows");
        }
        if let Some(call) = &row.call {
            let callee = match (call.kind.as_str(), call.target_status.as_str()) {
                ("FB", "fb_instance_equal") => {
                    fb_ids.get(&call.type_name.to_ascii_uppercase()).copied()
                }
                ("関数", "function_table_equal") => call
                    .target
                    .strip_prefix("e{id=_pouid/")
                    .and_then(|target| target.strip_suffix('}')),
                _ => None,
            };
            if let Some(target) = callee.and_then(|id| owners.get(id)) {
                let ports = if target.is_fb {
                    fb_ports::ld(ir, target, call)
                } else {
                    fb_ports::LdPorts::default()
                };
                if !ports.complete {
                    incomplete.insert("unanalysed_ld_call_ports");
                }
                let transfers_resolved =
                    record_ports(ir, &mut uses, location, &call.target, &ports.transfers);
                let networks_resolved =
                    record_networks(ir, &mut uses, location, &call.target, &ports.networks);
                if !transfers_resolved || !networks_resolved {
                    incomplete.insert("unresolved_fb_actuals");
                }
                calls.push(json!({"sheet":row.key, "program":program, "block":block,
                    "language":"LD", "caller_pou_id":caller_pou_id, "callee_pou_id":target.id,
                    "operand":call.target, "ports":ports.transfers, "pin_networks":ports.networks,
                    "ports_complete":ports.complete}));
            } else {
                incomplete.insert("unresolved_project_calls");
            }
        }
        for instruction in &row.instructions {
            if let Some(call) = subroutine::Call::of(instruction) {
                let (argument_uses, complete) = subroutines.uses(&row.key, &call);
                if !complete {
                    incomplete.insert("unresolved_subroutine_calls");
                }
                for usage in argument_uses {
                    let Some(actual) = call.arguments.get(usage.argument) else {
                        continue;
                    };
                    // The caller of this subroutine reports a forwarded one.
                    if subroutine::function_device(&actual.operand).is_some()
                        && subroutines.covers(&row.key)
                    {
                        continue;
                    }
                    if !record(
                        ir,
                        &mut uses,
                        Site {
                            location: Location {
                                cell: Some(&instruction.cell),
                                ..location
                            },
                            fb_port: None,
                            subroutine: Some(call.reference(usage, complete)),
                            operation: &instruction.operation,
                            operand: &actual.operand,
                            mil_type: usage.mil_type,
                            access: usage.access,
                        },
                    ) {
                        incomplete.insert("unresolved_ld_operands");
                    }
                }
                continue;
            }
            let Some(accesses) = operand_access(instruction) else {
                if !instruction.operands.is_empty()
                    || !matches!(instruction.kind.as_str(), "branch" | "wire")
                {
                    incomplete.insert("unanalysed_ld_instructions");
                }
                continue;
            };
            for (operand, &access) in instruction.operands.iter().zip(accesses) {
                // Each call site reports the device behind an argument.
                if subroutine::function_device(&operand.operand).is_some()
                    && subroutines.covers(&row.key)
                {
                    continue;
                }
                if !record(
                    ir,
                    &mut uses,
                    Site {
                        location: Location {
                            cell: Some(&instruction.cell),
                            ..location
                        },
                        fb_port: None,
                        subroutine: None,
                        operation: &instruction.operation,
                        operand: &operand.operand,
                        mil_type: &operand.type_code,
                        access,
                    },
                ) {
                    incomplete.insert("unresolved_ld_operands");
                }
            }
        }
    }
    for body in compiled {
        let language = match body.language {
            Language::St => "ST",
            Language::Fbd => "FBD",
            _ => continue,
        };
        let sheet = sheets.get(&body.key);
        let program = sheet.and_then(|entry| entry.program_name.as_deref());
        let block = body
            .owner
            .as_ref()
            .map(|owner| owner.name.as_str())
            .or_else(|| sheet.and_then(|entry| entry.block_name.as_deref()));
        let caller_pou_id = body.owner.as_ref().map(|owner| owner.id.as_str());
        let location = Location {
            sheet: &body.key,
            program,
            block,
            language,
            pou_id: caller_pou_id,
            cell: None,
            mil_position: None,
        };
        let mut port_moves = BTreeSet::new();
        let mut fb_bindings = BTreeMap::new();
        for (position, frame) in fb_ports::frames(&body.entries) {
            let Some(owner) = body
                .calls
                .get(&position)
                .and_then(|id| owners.get(id.as_str()))
                .filter(|owner| owner.is_fb)
            else {
                continue;
            };
            let Some(instance) = frame.iter().find_map(|entry| match entry {
                MilEntry::Instruction {
                    position: at,
                    operands,
                    ..
                } if *at == position => operands.first(),
                _ => None,
            }) else {
                continue;
            };
            let (ports, complete) = if let Some(call) = body.st_fb_calls.get(&position) {
                fb_ports::st(ir, owner, frame, position, instance, call)
            } else if body.language == Language::Fbd
                || sheet.is_some_and(|sheet| sheet.language == "FBD")
            {
                fb_ports::saved(ir, owner, frame, position, instance)
            } else {
                continue;
            };
            if !record_ports(ir, &mut uses, location, instance, &ports) {
                incomplete.insert("unresolved_fb_actuals");
            }
            port_moves.extend(ports.iter().map(|port| port.position));
            fb_bindings.insert(position, (ports, complete));
        }
        for entry in &body.entries {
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
            if matches!(operation.as_str(), "FUNCALL" | "FBCALL") {
                if let (Some(callee), [operand]) = (
                    body.calls
                        .get(position)
                        .filter(|id| owners.contains_key(id.as_str())),
                    operands.as_slice(),
                ) {
                    let mut call = json!({"sheet":body.key, "program":program, "block":block,
                        "language":language, "mil_position":position, "caller_pou_id":caller_pou_id,
                        "callee_pou_id":callee, "operand":operand});
                    if operation == "FBCALL" {
                        let (ports, complete) = fb_bindings
                            .get(position)
                            .map_or((&[][..], false), |(ports, complete)| {
                                (ports.as_slice(), *complete)
                            });
                        if !complete {
                            incomplete.insert("unanalysed_fb_call_ports");
                        }
                        call["ports"] = json!(ports);
                        call["ports_complete"] = json!(complete);
                    }
                    calls.push(call);
                } else {
                    incomplete.insert("unresolved_project_calls");
                }
                continue;
            }
            if port_moves.contains(position) {
                continue;
            }
            let Some(accesses) = mixed_access(kind, operation, operand_types)
                .filter(|accesses| accesses.len() == operands.len())
            else {
                incomplete.insert("unanalysed_mixed_instructions");
                continue;
            };
            for ((operand, mil_type), &access) in operands.iter().zip(operand_types).zip(accesses) {
                if !record(
                    ir,
                    &mut uses,
                    Site {
                        location: Location {
                            mil_position: Some(*position),
                            ..location
                        },
                        fb_port: None,
                        subroutine: None,
                        operation,
                        operand,
                        mil_type,
                        access,
                    },
                ) {
                    incomplete.insert("unresolved_mixed_operands");
                }
            }
        }
    }

    if !uses.indirect.is_empty() {
        incomplete.insert("effective_address_unresolved");
    }
    let observed = definition
        .trial
        .as_ref()
        .map(|settings| runtime::observe(ir, settings));
    let mut ids = BTreeSet::new();
    let mut findings = Vec::new();
    let mut tags = Vec::new();
    let mut ready = true;
    for signal in definition.signals {
        if signal.id.trim().is_empty() || !ids.insert(signal.id.clone()) {
            return Err(format!(
                "外部IFの信号IDが空欄または重複しています: {}",
                signal.id
            ));
        }
        let address = signal.address.trim().to_ascii_uppercase();
        let parsed = addressing::written(&address);
        let requested_indirect = parsed
            .is_none()
            .then(|| addressing::indirect(&address))
            .flatten();
        let canonical = parsed
            .as_ref()
            .map_or_else(|| address.clone(), addressing::Address::name);
        let word_bit = parsed.as_ref().and_then(|device| device.word_bit);
        let span = parsed.as_ref().and_then(|device| {
            let end = device.start.checked_add(signal.kind.words() - 1)?;
            Some((device.area, device.start, end))
        });
        let mut evidence = Vec::new();
        if let Some((area, start, end)) = span {
            // The widest indexed operand occupies two words. Also inspect the
            // preceding start in case its second word overlaps this signal.
            let bounds = (area.to_owned(), start.saturating_sub(1))..=(area.to_owned(), end);
            evidence.extend(
                uses.fixed
                    .range(bounds)
                    .flat_map(|(_, locations)| locations)
                    .filter(|usage| {
                        usage.end >= start
                            && (word_bit.is_none()
                                || usage.word_bit.is_none()
                                || usage.word_bit == word_bit)
                    }),
            );
        }
        let expected = match signal.direction {
            Direction::FromPlc => Access::Write,
            Direction::ToPlc => Access::Read,
        };
        let matched = evidence.iter().any(|usage| {
            usage.site.access == expected
                && usage
                    .site
                    .subroutine
                    .as_ref()
                    .is_none_or(|call| call.complete)
                && signal.kind.accepts_mil(usage.site.mil_type)
                && usage.word_bit == word_bit
                && span.is_some_and(|(_, start, _)| usage.start == start)
        });
        let status = match parsed {
            None => "unresolved_address",
            Some(device) if device.is_bit() != (signal.kind == Kind::Bool) => "type_conflict",
            Some(_) if span.is_none() => "invalid_range",
            Some(_) if signal.maintenance => "maintenance",
            Some(_) if matched => "confirmed",
            Some(_) if !incomplete.is_empty() => "unresolved",
            Some(_) if evidence.is_empty() => "orphan_candidate",
            Some(_) if evidence.iter().any(|usage| usage.site.access == expected) => {
                "type_conflict"
            }
            Some(_) => "direction_conflict",
        };
        if !matches!(status, "confirmed" | "maintenance") {
            ready = false;
        }
        if status == "confirmed"
            && (signal.direction == Direction::FromPlc
                || (signal.direction == Direction::ToPlc && signal.monitor))
        {
            let mut tag = json!({
                "signalId":signal.id, "address":canonical,
                "dataType":signal.kind.hub_type(), "writable":false,
            });
            if signal.kind.words() == 2 {
                tag["wordOrder"] = json!("low_high");
            }
            tags.push(tag);
        }
        let mut finding =
            json!({"id":signal.id,"address":canonical,"status":status,"uses":evidence});
        if let Some(addressing) = requested_indirect {
            finding["addressing"] = json!(addressing);
        }
        if let Some(observed) = &observed {
            finding["runtime"] = observed.finding(span, word_bit, expected, signal.kind);
        }
        findings.push(finding);
    }
    let mut report = json!({
        "version":1, "status":if ready {"ready"} else {"rejected"},
        "gx3_sha256":ir.source.sha256, "tree_sha256":ir.source.tree_sha256,
        "coverage":{"scope":"direct_scheduled_operands", "ld_rows":ir.rows.len(),
            "st_sheets":compiled.iter().filter(|body| body.language == Language::St && body.owner.is_none()).count(),
            "fbd_sheets":compiled.iter().filter(|body| body.language == Language::Fbd && body.owner.is_none()).count(),
            "callable_pous":owners.len(),
            "limitations":incomplete},
        "callable_pous":owners.values().map(|owner| json!({"id":owner.id,"name":owner.name,
            "kind":if owner.is_fb {"FB"} else {"FUN"}})).collect::<Vec<_>>(),
        "calls":calls, "findings":findings, "indirect_uses":uses.indirect,
        "read_only_tags":ready.then_some(tags),
    });
    if let Some(observed) = observed {
        report["runtime"] = observed.summary;
    }
    Ok(report)
}

pub(crate) fn run(paths: &[PathBuf]) -> Result<(), String> {
    let (project, definition, tree) = match paths {
        [project, definition] => (project, definition, None),
        [project, definition, tree] => (project, definition, Some(tree.as_path())),
        _ => return Err("gx3sim --check-external-if <標準GX3> <定義.json> [<圧縮GX3>]".into()),
    };
    let report = check(project, definition, tree)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    );
    if report["status"] == "ready" {
        Ok(())
    } else {
        Err("外部IF定義に未確定の信号があります".into())
    }
}

pub(crate) fn check(
    project: &Path,
    definition: &Path,
    tree: Option<&Path>,
) -> Result<Value, String> {
    let definition = read_definition(definition)?;
    let mut options = Options {
        tree_from: tree.map(Path::to_path_buf),
        ..Options::default()
    };
    if let Some(trial) = &definition.trial {
        trial.apply(project, &mut options)?;
    }
    let (ir, compiled) = gx3sim_reader::convert_with_sheet_mil(project, &options)?;
    report(&ir, &compiled, definition)
}

fn read_definition(path: &Path) -> Result<Definition, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(1024 * 1024 + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("外部IF定義を読み取れません: {error}"))?;
    if bytes.len() > 1024 * 1024 {
        return Err("外部IF定義は1 MiBまでです".into());
    }
    serde_json::from_slice(&bytes).map_err(|error| format!("外部IF定義が不正です: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gx3sim_ir::Operand;

    #[test]
    fn fixed_word_bits_are_reported_without_assuming_an_index_value() {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
        let (_, mut ir) = gx3sim_reader::convert(&sample, &Options::default()).unwrap();
        let coil = ir.rows[0]
            .instructions
            .iter()
            .find(|step| step.operation == "OUT")
            .unwrap();
        let mut fixed = coil.clone();
        fixed.operands[0].operand = "M{b=d{s=D:a=100:vt=nn}:m=c{s=Dots:v=10}}".into();
        let mut indexed = coil.clone();
        indexed.operands[0].operand =
            "M{b=M{b=d{s=D:a=100:vt=nn}:m=d{s=Zs:a=2:vt=nn}}:m=c{s=Dots:v=10}}".into();
        ir.rows[0].instructions.extend([fixed, indexed]);

        let signal = |id: &str, address: &str| Signal {
            id: id.into(),
            address: address.into(),
            kind: Kind::Bool,
            direction: Direction::FromPlc,
            maintenance: false,
            monitor: false,
        };
        let definition = |signals| Definition {
            version: 1,
            signals,
            trial: None,
        };
        let fixed_report = report(&ir, &[], definition(vec![signal("fixed", "d0100.a")])).unwrap();
        assert_eq!(fixed_report["read_only_tags"][0]["address"], "D100.A");
        assert_eq!(fixed_report["read_only_tags"][0]["dataType"], "bit");
        assert_eq!(
            fixed_report["findings"][0]["uses"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            fixed_report["indirect_uses"][0]["addressing"],
            json!({
                "kind":"indexed_word_bit", "base":"D100.A", "index":"Z2"
            })
        );

        let pending = report(
            &ir,
            &[],
            definition(vec![
                signal("other_bit", "D100.9"),
                signal("indexed", "D100.AZ2"),
            ]),
        )
        .unwrap();
        assert_eq!(pending["findings"][0]["status"], "unresolved");
        assert_eq!(pending["findings"][0]["uses"], json!([]));
        assert_eq!(pending["findings"][1]["status"], "unresolved_address");
        assert_eq!(pending["findings"][1]["addressing"]["index"], "Z2");
        assert!(pending["read_only_tags"].is_null());
    }

    #[test]
    fn callable_device_evidence_joins_to_every_saved_call_site() {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
        let (_, ir) = gx3sim_reader::convert(&sample, &Options::default()).unwrap();
        let mil =
            |position, operation: &str, operands: &[&str], types: &[&str]| MilEntry::Instruction {
                position,
                kind: "cl".into(),
                operation: operation.into(),
                logic_type: String::new(),
                condition: "a".into(),
                operands: operands.iter().map(|operand| (*operand).into()).collect(),
                operand_types: types.iter().map(|code| (*code).into()).collect(),
            };
        let sheets = [
            SheetMil {
                key: ir.rows[0].key.clone(),
                language: Language::Fbd,
                owner: None,
                entries: vec![
                    mil(3, "FBCALL", &["_lid/11/1"], &["fb"]),
                    mil(9, "FBCALL", &["_lid/11/2"], &["fb"]),
                ],
                calls: [(3, "42".into()), (9, "42".into())].into(),
                st_fb_calls: BTreeMap::new(),
            },
            SheetMil {
                key: ("callable".into(), "fb-body".into()),
                language: Language::St,
                owner: Some(gx3sim_reader::CallablePou {
                    id: "42".into(),
                    name: "TestFb".into(),
                    is_fb: true,
                    table: "1".into(),
                }),
                entries: vec![mil(4, "FUNCALL", &["e{id=_pouid/43}"], &["fun"])],
                calls: [(4, "43".into())].into(),
                st_fb_calls: BTreeMap::new(),
            },
            SheetMil {
                key: ("callable".into(), "fun-body".into()),
                language: Language::St,
                owner: Some(gx3sim_reader::CallablePou {
                    id: "43".into(),
                    name: "TestFun".into(),
                    is_fb: false,
                    table: "2".into(),
                }),
                entries: vec![mil(2, "MOV", &["D30", "D40"], &["A16s", "A16s"])],
                calls: BTreeMap::new(),
                st_fb_calls: BTreeMap::new(),
            },
        ];
        let result = report(
            &ir,
            &sheets,
            Definition {
                version: 1,
                trial: None,
                signals: vec![Signal {
                    id: "answer".into(),
                    address: "D40".into(),
                    kind: Kind::Int,
                    direction: Direction::FromPlc,
                    maintenance: false,
                    monitor: false,
                }],
            },
        )
        .unwrap();
        assert_eq!(result["status"], "ready");
        assert_eq!(result["calls"].as_array().unwrap().len(), 3);
        assert_eq!(result["calls"][0]["callee_pou_id"], "42");
        assert_eq!(result["calls"][1]["operand"], "_lid/11/2");
        assert_eq!(result["calls"][2]["caller_pou_id"], "42");
        assert_eq!(result["calls"][2]["callee_pou_id"], "43");
        assert_eq!(result["findings"][0]["uses"][0]["pou_id"], "43");
        assert_eq!(result["findings"][0]["uses"][0]["mil_position"], 2);
    }

    #[test]
    fn mixed_mil_uses_numeric_addresses_and_leaves_indexed_operands_unresolved() {
        assert_eq!(raw_device("d{s=W:a=16:vt=r}"), Some(("W", 16)));
        assert_eq!(raw_device("d{s=SM:a=400:t=TRUE:vt=nn}"), Some(("SM", 400)));
        assert_eq!(
            raw_device("M{b=d{s=D:a=100:vt=nn}:m=d{s=Zs:a=0:vt=nn}}"),
            None
        );
        let pointer =
            addressing::indirect("M{b=M{b=d{s=R:a=2:vt=nn}:m=d{s=Zs:a=0:vt=nn}}:m=c{s=Ats:v=0}}")
                .unwrap();
        assert_eq!(
            (pointer.kind, pointer.base.as_str(), pointer.index.as_str()),
            ("pointer", "R2", "Z0")
        );
        let plain = addressing::indirect("M{b=d{s=D:a=210:vt=nn}:m=c{s=Ats:v=0}}").unwrap();
        assert_eq!((plain.kind, plain.base.as_str(), plain.index.as_str()), ("pointer", "D210", ""));
    }

    #[test]
    fn real_label_alias_covers_both_words_without_confirming_an_integer() {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
        let (_, mut ir) = gx3sim_reader::convert(&sample, &Options::default()).unwrap();
        let alias = "_lid/1/2";
        ir.label_device_aliases
            .insert(alias.into(), ("W".into(), 16));
        ir.rows[0].instructions.push(Instruction {
            kind: "data".into(),
            operation: "MOV".into(),
            cell: "2,0".into(),
            ld_category: "cl".into(),
            ld_operation: "EMOV".into(),
            logic_type: String::new(),
            condition: "a".into(),
            operands: vec![
                Operand {
                    operand: "D20".into(),
                    type_code: "Ar32".into(),
                },
                Operand {
                    operand: alias.into(),
                    type_code: "Ar32".into(),
                },
            ],
            model: ModelBinding::Bound {
                name: "transfer".into(),
                version: "ld-contacts-provisional-1".into(),
                pulse: false,
            },
        });
        let real = || Signal {
            id: "frequency".into(),
            address: "W10".into(),
            kind: Kind::Real,
            direction: Direction::FromPlc,
            maintenance: false,
            monitor: false,
        };
        let ready = report(
            &ir,
            &[],
            Definition {
                version: 1,
                trial: None,
                signals: vec![real()],
            },
        )
        .unwrap();
        assert_eq!(ready["read_only_tags"][0]["wordOrder"], "low_high");
        assert_eq!(ready["findings"][0]["uses"][0]["operand"], alias);
        let overlap = report(
            &ir,
            &[],
            Definition {
                version: 1,
                trial: None,
                signals: vec![Signal {
                    address: "W11".into(),
                    kind: Kind::Int,
                    ..real()
                }],
            },
        )
        .unwrap();
        assert_eq!(overlap["findings"][0]["status"], "type_conflict");
        assert_eq!(overlap["findings"][0]["uses"][0]["end"], 17);
        assert!(overlap["read_only_tags"].is_null());

        // A BOOL member on a bit of a word is that bit of that word.
        let member = "I{b=l{id=_lid/1/1}:m=pl{id=_lid/2/1}}";
        ir.label_bit_aliases.insert(member.into(), ("W".into(), 16, 5));
        let (target, end) = fixed_target(&ir, member, "Abl").unwrap();
        assert_eq!((target.area, target.start, target.word_bit, end), ("W", 16, Some(5), 16));
    }

    fn push_ld(
        ir: &mut gx3sim_ir::TrialIr,
        operation: &str,
        ld_operation: &str,
        model: &str,
        operands: &[(&str, &str)],
    ) {
        ir.rows[0].instructions.push(Instruction {
            kind: "data".into(),
            operation: operation.into(),
            cell: "2,0".into(),
            ld_category: "cl".into(),
            ld_operation: ld_operation.into(),
            logic_type: String::new(),
            condition: "a".into(),
            operands: operands
                .iter()
                .map(|(operand, type_code)| Operand {
                    operand: (*operand).into(),
                    type_code: (*type_code).into(),
                })
                .collect(),
            model: ModelBinding::Bound {
                name: model.into(),
                version: "test".into(),
                pulse: false,
            },
        });
    }

    fn one_signal(
        ir: &gx3sim_ir::TrialIr,
        address: &str,
        kind: Kind,
        direction: Direction,
    ) -> Value {
        report(
            ir,
            &[],
            Definition {
                version: 1,
                trial: None,
                signals: vec![Signal {
                    id: "sig".into(),
                    address: address.into(),
                    kind,
                    direction,
                    maintenance: false,
                    monitor: false,
                }],
            },
        )
        .unwrap()
    }

    #[test]
    fn limit_reads_three_operands_and_writes_only_the_result() {
        for (op, ty, kind) in [("LIMIT", "A16s", Kind::Int), ("DLIMIT", "A32s", Kind::Dint)] {
            let mut ir = sample_ir();
            let addresses = ["D100", "D110", "D120", "D130"];
            let operands = addresses.map(|address| (address, ty));
            push_ld(&mut ir, "LIMIT", op, "limit", &operands);
            for (index, address) in addresses.iter().enumerate() {
                for direction in [Direction::ToPlc, Direction::FromPlc] {
                    let finding = &one_signal(&ir, address, kind, direction)["findings"][0];
                    let expected = (index < 3) == (direction == Direction::ToPlc);
                    assert_eq!(
                        finding["status"],
                        if expected {
                            "confirmed"
                        } else {
                            "direction_conflict"
                        },
                        "{op} operand {index}"
                    );
                }
            }
        }
    }

    #[test]
    fn mixed_limit_requires_four_matching_integer_operands() {
        let types = ["A32s"; 4].map(String::from);
        assert!(matches!(
            mixed_access("cl", "LIMIT", &types),
            Some([Access::Read, Access::Read, Access::Read, Access::Write])
        ));
        assert!(mixed_access("cl", "LIMIT", &types[..3]).is_none());
        let mixed = ["A32s", "A16s", "A32s", "A32s"].map(String::from);
        assert!(mixed_access("cl", "LIMIT", &mixed).is_none());
    }

    fn monitor_signal(
        address: &str,
        kind: Kind,
        direction: Direction,
        monitor: bool,
    ) -> Definition {
        Definition {
            version: 1,
            trial: None,
            signals: vec![Signal {
                id: "sig".into(),
                address: address.into(),
                kind,
                direction,
                maintenance: false,
                monitor,
            }],
        }
    }

    #[test]
    fn monitor_to_plc_input_is_listed_as_read_only_tag() {
        let mut ir = sample_ir();
        push_ld(
            &mut ir,
            "MOV",
            "MOV",
            "transfer",
            &[("D10", "A16"), ("D20", "A16")],
        );
        let on = report(
            &ir,
            &[],
            monitor_signal("D10", Kind::Int, Direction::ToPlc, true),
        )
        .unwrap();
        assert_eq!(on["findings"][0]["status"], "confirmed");
        assert_eq!(on["read_only_tags"][0]["address"], "D10");
        assert_eq!(on["read_only_tags"][0]["writable"], false);
        let off = one_signal(&ir, "D10", Kind::Int, Direction::ToPlc);
        assert_eq!(off["findings"][0]["status"], "confirmed");
        assert_eq!(off["read_only_tags"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn monitor_is_rejected_with_from_plc_or_maintenance() {
        let ir = sample_ir();
        let from = report(
            &ir,
            &[],
            monitor_signal("D10", Kind::Int, Direction::FromPlc, true),
        );
        assert!(from.unwrap_err().contains("monitor"));
        let mut both = monitor_signal("D10", Kind::Int, Direction::ToPlc, true);
        both.signals[0].maintenance = true;
        assert!(report(&ir, &[], both).unwrap_err().contains("併用"));
    }

    fn sample_ir() -> gx3sim_ir::TrialIr {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
        gx3sim_reader::convert(&sample, &Options::default())
            .unwrap()
            .1
    }

    #[test]
    fn untyped_a16_mov_source_confirms_an_int_to_plc_signal() {
        let mut ir = sample_ir();
        push_ld(
            &mut ir,
            "MOV",
            "MOV",
            "transfer",
            &[("D10", "A16"), ("D20", "A16")],
        );
        let ok = one_signal(&ir, "D10", Kind::Int, Direction::ToPlc);
        assert_eq!(ok["findings"][0]["status"], "confirmed");
        let other = one_signal(&ir, "D10", Kind::Dint, Direction::ToPlc);
        assert_ne!(other["findings"][0]["status"], "confirmed");
    }

    #[test]
    fn ld_integer_conversion_reads_source_and_writes_destination() {
        let mut ir = sample_ir();
        push_ld(
            &mut ir,
            "INT2INT",
            "DINT2INT",
            "convert",
            &[("D10", "A32s"), ("D20", "A16s")],
        );
        let out = one_signal(&ir, "D20", Kind::Int, Direction::FromPlc);
        assert_eq!(out["findings"][0]["status"], "confirmed");
        assert_eq!(out["read_only_tags"][0]["address"], "D20");
        let input = one_signal(&ir, "D10", Kind::Dint, Direction::ToPlc);
        assert_eq!(input["findings"][0]["status"], "confirmed");
    }

    #[test]
    fn registry_bound_pulse_conversion_writes_destination() {
        // DINT2INTP and the unsigned conversions are bound to cpu_conversion.
        let mut ir = sample_ir();
        push_ld(
            &mut ir,
            "INT2INT",
            "DINT2INTP",
            "cpu_conversion",
            &[("D10", "A32s"), ("D20", "A16s")],
        );
        let out = one_signal(&ir, "D20", Kind::Int, Direction::FromPlc);
        assert_eq!(out["findings"][0]["status"], "confirmed");
        assert_eq!(out["read_only_tags"][0]["address"], "D20");
        let input = one_signal(&ir, "D10", Kind::Dint, Direction::ToPlc);
        assert_eq!(input["findings"][0]["status"], "confirmed");
    }

    #[test]
    fn untyped_a32_matches_dint_or_real_but_not_int() {
        let mut ir = sample_ir();
        push_ld(
            &mut ir,
            "MOV",
            "DMOV",
            "transfer",
            &[("D10", "A32"), ("D20", "A32")],
        );
        let real = one_signal(&ir, "D10", Kind::Real, Direction::ToPlc);
        assert_eq!(real["findings"][0]["status"], "confirmed");
        let dint = one_signal(&ir, "D10", Kind::Dint, Direction::ToPlc);
        assert_eq!(dint["findings"][0]["status"], "confirmed");
        let int = one_signal(&ir, "D10", Kind::Int, Direction::ToPlc);
        assert_ne!(int["findings"][0]["status"], "confirmed");
    }
}
