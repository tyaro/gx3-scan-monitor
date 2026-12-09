//! Read-only validation of an explicitly declared equipment interface.
use gx3sim_ir::{Instruction, ModelBinding, TrialIr};
use gx3sim_reader::{device, project::Language, MilEntry, MixedMil, Options};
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

#[derive(Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Access {
    Read,
    Write,
}

#[derive(Serialize)]
struct Site<'a> {
    sheet: &'a gx3sim_ir::Key,
    program: Option<&'a str>,
    block: Option<&'a str>,
    language: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cell: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mil_position: Option<usize>,
    operation: &'a str,
    operand: &'a str,
    mil_type: &'a str,
    access: Access,
}

#[derive(Serialize)]
struct Use<'a> {
    #[serde(flatten)]
    site: Site<'a>,
    start: u32,
    end: u32,
}

fn operand_words(code: &str) -> Option<u32> {
    match code {
        "Abl" | "A16" | "A16s" | "A16u" => Some(1),
        "A32" | "A32s" | "Ar32" => Some(2),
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
        ("contact", "A" | "B", 1) => Some(&[Read]),
        ("coil", "OUT", 1) | (_, "SET" | "RST", 1)
            if instruction.operands[0].type_code == "Abl" =>
        {
            Some(&[Write])
        }
        ("transfer", "MOV", 2) => Some(&[Read, Write]),
        ("arithmetic", "AddOpe" | "SubOpe" | "MulOpe", 3) => Some(&[Read, Read, Write]),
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

type UseIndex<'a> = BTreeMap<(String, u32), Vec<Use<'a>>>;

fn record<'a>(ir: &TrialIr, uses: &mut UseIndex<'a>, usage: Site<'a>) -> bool {
    if usage.operand.starts_with("c{") || usage.operand.starts_with("tl{id=_iid/") {
        return true;
    }
    let direct = device::parse(usage.operand).map(|device| (device.area, device.address));
    let alias = ir
        .label_device_aliases
        .get(usage.operand)
        .map(|(area, start)| (area.as_str(), *start));
    let Some((area, start)) = direct.or_else(|| raw_device(usage.operand)).or(alias) else {
        return false;
    };
    let Some(end) = operand_words(usage.mil_type).and_then(|words| start.checked_add(words - 1))
    else {
        return false;
    };
    uses.entry((area.to_owned(), start)).or_default().push(Use {
        site: usage,
        start,
        end,
    });
    true
}

fn report(ir: &TrialIr, mixed: &[MixedMil], definition: Definition) -> Result<Value, String> {
    if definition.version != 1 || definition.signals.is_empty() || definition.signals.len() > 2048 {
        return Err("外部IF定義は version 1 で、信号数は1～2048件を指定してください".into());
    }
    let mut incomplete = BTreeSet::new();
    if ir.rows.is_empty() && mixed.is_empty() {
        incomplete.insert("no_supported_sheets");
    }
    let mut uses = UseIndex::new();
    let sheets = ir
        .plan
        .sheets
        .iter()
        .map(|sheet| (&sheet.key, sheet))
        .collect::<BTreeMap<_, _>>();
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
    for row in &ir.rows {
        if row.stop.is_some() || row.call.is_some() {
            incomplete.insert("unanalysed_ld_rows");
        }
        for instruction in &row.instructions {
            let Some(accesses) = operand_access(instruction) else {
                if !instruction.operands.is_empty()
                    || !matches!(instruction.kind.as_str(), "branch" | "wire")
                {
                    incomplete.insert("unanalysed_ld_instructions");
                }
                continue;
            };
            for (operand, &access) in instruction.operands.iter().zip(accesses) {
                let sheet = sheets.get(&row.key);
                if !record(
                    ir,
                    &mut uses,
                    Site {
                        sheet: &row.key,
                        program: sheet.and_then(|entry| entry.program_name.as_deref()),
                        block: sheet.and_then(|entry| entry.block_name.as_deref()),
                        language: "LD",
                        cell: Some(&instruction.cell),
                        mil_position: None,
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
    for body in mixed {
        let language = if body.language == Language::St {
            "ST"
        } else {
            "FBD"
        };
        let sheet = sheets.get(&body.key);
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
                        sheet: &body.key,
                        program: sheet.and_then(|entry| entry.program_name.as_deref()),
                        block: sheet.and_then(|entry| entry.block_name.as_deref()),
                        language,
                        cell: None,
                        mil_position: Some(*position),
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
        let parsed = device::parse(&address);
        let canonical = parsed
            .as_ref()
            .map_or_else(|| address.clone(), device::Device::name);
        let span = parsed.as_ref().and_then(|device| {
            let end = device.address.checked_add(signal.kind.words() - 1)?;
            Some((device.area, device.address, end))
        });
        let mut evidence = Vec::new();
        if let Some((area, start, end)) = span {
            // The widest indexed operand occupies two words. Also inspect the
            // preceding start in case its second word overlaps this signal.
            let bounds = (area.to_owned(), start.saturating_sub(1))..=(area.to_owned(), end);
            evidence.extend(
                uses.range(bounds)
                    .flat_map(|(_, locations)| locations)
                    .filter(|usage| usage.end >= start),
            );
        }
        let expected = match signal.direction {
            Direction::FromPlc => Access::Write,
            Direction::ToPlc => Access::Read,
        };
        let matched = evidence.iter().any(|usage| {
            usage.site.access == expected
                && Kind::from_mil(usage.site.mil_type) == Some(signal.kind)
                && span.is_some_and(|(_, start, _)| usage.start == start)
        });
        let status = match parsed {
            None => "unresolved_address",
            Some(device) if device.bit != (signal.kind == Kind::Bool) => "type_conflict",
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
        if status == "confirmed" && signal.direction == Direction::FromPlc {
            let mut tag = json!({
                "signalId":signal.id, "address":canonical,
                "dataType":signal.kind.hub_type(), "writable":false,
            });
            if signal.kind.words() == 2 {
                tag["wordOrder"] = json!("low_high");
            }
            tags.push(tag);
        }
        findings.push(json!({"id":signal.id,"address":canonical,"status":status,"uses":evidence}));
    }
    Ok(json!({
        "version":1, "status":if ready {"ready"} else {"rejected"},
        "gx3_sha256":ir.source.sha256, "tree_sha256":ir.source.tree_sha256,
        "coverage":{"scope":"direct_scheduled_operands", "ld_rows":ir.rows.len(),
            "st_sheets":mixed.iter().filter(|body| body.language == Language::St).count(),
            "fbd_sheets":mixed.iter().filter(|body| body.language == Language::Fbd).count(),
            "limitations":incomplete},
        "findings":findings, "read_only_tags":ready.then_some(tags),
    }))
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
    let options = Options {
        tree_from: tree.map(Path::to_path_buf),
        ..Options::default()
    };
    let (ir, mixed) = gx3sim_reader::convert_with_mixed_mil(project, &options)?;
    report(&ir, &mixed, definition)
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
    fn mixed_mil_uses_numeric_addresses_and_leaves_indexed_operands_unresolved() {
        assert_eq!(raw_device("d{s=W:a=16:vt=r}"), Some(("W", 16)));
        assert_eq!(raw_device("d{s=SM:a=400:t=TRUE:vt=nn}"), Some(("SM", 400)));
        assert_eq!(
            raw_device("M{b=d{s=D:a=100:vt=nn}:m=d{s=Zs:a=0:vt=nn}}"),
            None
        );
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
        };
        let ready = report(
            &ir,
            &[],
            Definition {
                version: 1,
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
    }
}
