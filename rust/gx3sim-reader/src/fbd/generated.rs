//! Confirm process conversion instructions with no graphical source object.
use crate::database::{Database, Value};
use crate::mil::MilEntry::{self, Annotation, Instruction};
use crate::{project::LdBlock, symbols::Symbols, Archive, Result};
use std::collections::{BTreeMap, BTreeSet};

struct TagAllocation {
    table: String,
    name: String,
    row: i64,
}

#[derive(Default)]
pub(super) struct Evidence {
    tags: Option<BTreeMap<String, Vec<TagAllocation>>>,
}

impl Evidence {
    fn tag_row(
        &mut self,
        archive: &Archive,
        address: &str,
        table: &str,
        name: &str,
    ) -> Result<Option<i64>> {
        if self.tags.is_none() {
            let mut tags = BTreeMap::<String, Vec<TagAllocation>>::new();
            for row in Database::member(archive, "LabelData.db")?.query(
                "SELECT a.MELSECDevice, CAST(a.LabelID AS TEXT), n.ColumnStrValue, a.RowID
                 FROM DeviceAssignTbl a JOIN ColumnDataTbl n
                      ON n.LabelID=a.LabelID AND n.RowID=a.RowID AND n.ColumnID=2
                 WHERE a.ManualSet=1 AND a.MELSECDevice GLOB 'ZR[0-9]*'",
            )? {
                let (Some(address), Some(table), Some(name), Some(id)) = (
                    row[0].text(),
                    row[1].text(),
                    row[2].text(),
                    row[3].integer(),
                ) else {
                    return Err("invalid process tag allocation".into());
                };
                tags.entry(address.into()).or_default().push(TagAllocation {
                    table: table.into(),
                    name: name.into(),
                    row: id,
                });
            }
            self.tags = Some(tags);
        }
        let mut rows = self
            .tags
            .as_ref()
            .and_then(|tags| tags.get(address))
            .into_iter()
            .flatten()
            .filter(|item| item.table == table && item.name == name);
        let row = rows.next().map(|item| item.row);
        Ok(row.filter(|_| rows.next().is_none()))
    }
}

fn always(entry: &MilEntry) -> bool {
    matches!(entry, Instruction {kind, operation, logic_type, condition, operands, operand_types,..}
        if kind == "lct" && operation == "A" && logic_type == "l" && condition == "a"
            && operand_types == &["Abl"] && matches!(operands.as_slice(), [a]
                if a == "SM400" || a == "d{s=SM:a=400:t=TRUE:vt=nn}"))
}

pub(super) fn process_gate(entries: &[MilEntry]) -> bool {
    let [Instruction {
        kind,
        operation,
        logic_type,
        condition,
        operands,
        operand_types,
        ..
    }, Instruction {
        kind: ret_kind,
        operation: ret,
        logic_type: ret_logic,
        condition: ret_condition,
        operands: ret_args,
        operand_types: ret_types,
        ..
    }, load, Instruction {
        kind: mov_kind,
        operation: mov,
        logic_type: mov_logic,
        condition: mov_condition,
        operands: mov_args,
        operand_types: mov_types,
        ..
    }] = entries
    else {
        return false;
    };
    kind == "lct"
        && operation == "B"
        && logic_type == "l"
        && condition == "a"
        && operands == &["M{b=d{s=R:a=802:vt=nn}:m=c{s=Dots:v=0}}"]
        && operand_types == &["Abl"]
        && ret_kind == "m"
        && ret == "StReturn"
        && ret_logic.is_empty()
        && ret_condition.is_empty()
        && ret_args.is_empty()
        && ret_types.is_empty()
        && always(load)
        && mov_kind == "cl"
        && mov == "MOV"
        && mov_logic.is_empty()
        && mov_condition == "a"
        && mov_types == &["Ar32", "Ar32"]
        && matches!(mov_args.as_slice(), [period,dst]
            if dst == "SD816" && period.strip_prefix("c{s=E_2n:v=").and_then(|v| v.strip_suffix('}'))
                .and_then(|v| u32::from_str_radix(v,16).ok())
                .map(f32::from_bits).is_some_and(|v| v.is_finite() && v > 0.0))
}

fn tag_address(entry: &MilEntry) -> Option<&str> {
    let Instruction {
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
    let [source, target] = operands.as_slice() else {
        return None;
    };
    if kind != "cl"
        || operation != "ADRSET"
        || !logic_type.is_empty()
        || condition != "a"
        || operand_types != &["Aea", "A32"]
        || target != "M{b=d{s=R:a=0:vt=nn}:m=d{s=Zs:a=0:vt=nn}}"
    {
        return None;
    }
    crate::device::parse(source).filter(|device| device.area == "ZR")?;
    Some(source)
}

fn tag_copy(entry: &MilEntry) -> bool {
    const TAG: &str = "M{b=M{b=d{s=R:a=0:vt=nn}:m=d{s=Zs:a=0:vt=nn}}:m=c{s=Ats:v=0}}";
    matches!(entry, Instruction {kind,operation,logic_type,condition,operands,operand_types,..}
        if kind == "cl" && operation == "BMOV" && logic_type.is_empty() && condition == "a"
            && operand_types == &["A16", "A16", "A16"]
            && matches!(operands.as_slice(), [source,target,count]
                if count == "c{s=K_1:v=130:si=s}"
                    && ((source == TAG && target == "R2700") || (source == "R2700" && target == TAG))))
}

fn called_instance(entries: &[MilEntry]) -> Option<&str> {
    let [load, Annotation { key, .. }, rest @ ..] = entries else {
        return None;
    };
    if !always(load) || key != "@FE/FB_START" {
        return None;
    }
    let mut calls = rest
        .iter()
        .take_while(|entry| !matches!(entry, Annotation {key,..} if key == "@FE/FB_END"))
        .filter_map(|entry| match entry {
            Instruction {
                operation,
                operands,
                ..
            } if operation == "FBCALL" => operands.first(),
            _ => None,
        });
    let first = calls.next()?;
    calls.next().is_none().then_some(first.as_str())
}

pub(super) fn sites(
    evidence: &mut Evidence,
    archive: &Archive,
    sheet: &LdBlock,
    entries: &[MilEntry],
    symbols: &Symbols,
) -> Result<BTreeSet<usize>> {
    let mut proven = BTreeSet::new();
    for (index, group) in entries.windows(4).enumerate() {
        if process_gate(group) {
            proven.extend(index..index + 4);
        }
    }
    for (index, entry) in entries.iter().enumerate().skip(1) {
        if !always(&entries[index - 1]) {
            continue;
        }
        if tag_copy(entry) {
            proven.extend([index - 1, index]);
            continue;
        }
        let Some(address) = tag_address(entry) else {
            continue;
        };
        let Some(instance) =
            called_instance(&entries[index + 1..]).and_then(|raw| symbols.declaration(raw))
        else {
            continue;
        };
        let Some(name) = instance.name.strip_suffix("_FB") else {
            continue;
        };
        let Some(id) = evidence.tag_row(archive, address, &instance.table, name)? else {
            return Err(format!(
                "process FB {} has no unique tag allocation for {address}",
                instance.name
            ));
        };
        if !symbols
            .declaration(&format!("_lid/{}/{id}", instance.table))
            .is_some_and(|tag| tag.type_name.starts_with("M+TM_"))
        {
            return Err(format!(
                "process FB {} allocation is not a process tag",
                instance.name
            ));
        }
        proven.extend([index - 1, index]);
    }
    if proven.is_empty() {
        return Ok(proven);
    }
    let (step, id) = sheet
        .source_step
        .as_ref()
        .ok_or("missing current StepInfo for generated MIL")?;
    let rows = Database::member(archive, step)?.query_params(
        "SELECT s.MilID,s.Pos,s.ElementIDMacroFB,p.SourcePosition
         FROM T_Step s JOIN T_SourcePos p ON s.BlockID=p.BlockID AND s.MilID=p.MilID
         WHERE s.BlockID=? AND p.SourcePosition='GraphicObjectId=0'",
        &[Value::Text(id.clone())],
    )?;
    let offsets: BTreeSet<_> = rows
        .iter()
        .filter_map(|row| {
            (crate::project::pos(&row[1]) == Ok(sheet.pos) && row[2].integer() == Some(0))
                .then(|| row[0].integer().and_then(|n| usize::try_from(n).ok()))
                .flatten()
        })
        .collect();
    if !proven.is_subset(&offsets) {
        return Err("process generation sites differ from current StepInfo".into());
    }
    Ok(proven)
}
