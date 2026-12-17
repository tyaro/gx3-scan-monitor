//! Which devices the circuits read and write. An instruction whose operands
//! are not known may write them all, so a device is called unwritten only
//! when nothing in the project can be writing it directly.
use crate::cause_table::{constant, is_indirect, span};
use crate::unit_compare::{operand_text, unit_of_block, Labels};
use gx3sim_ir::{fbd::MilEntry, Key, TrialIr};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Access {
    Read,
    Write,
    /// The instruction is not known well enough to tell.
    Either,
}

pub(crate) struct Site {
    pub program: String,
    pub block: String,
    /// The unit that the program or block name states.
    pub unit: Option<u32>,
}

pub(crate) struct Use {
    pub site: usize,
    pub area: String,
    pub start: u32,
    /// One past the last device.
    pub end: u32,
    /// Devices that one value takes, such as the two words of a real.
    pub width: u32,
    pub bit: Option<u8>,
    pub access: Access,
    pub place: String,
    pub text: String,
}

#[derive(Default)]
pub(crate) struct Index {
    pub sites: Vec<Site>,
    pub uses: Vec<Use>,
    pub pointer_writes: usize,
    written: BTreeSet<(String, u32)>,
    /// Words of which only one bit is written, such as `D5.3`.
    written_bits: BTreeSet<(String, u32, u8)>,
    /// Bases of writes through an index register.
    indexed: BTreeSet<(String, u32)>,
    /// Starts of writes whose length is not known.
    open: BTreeSet<(String, u32)>,
    /// Devices of the members of a label, by the id of the label.
    members: BTreeMap<String, Vec<(String, String, u32)>>,
}

/// How far a write of unknown length or index is expected to reach.
const REACH: u32 = 1024;

pub(crate) fn access(operation: &str, count: usize) -> Vec<Access> {
    use Access::{Either, Read, Write};
    match (operation, count) {
        ("A" | "B", 1) | ("FOR", 1) | ("DATEWR", 1) => vec![Read],
        ("EQ" | "NE" | "GT" | "GE" | "LT" | "LE", 2) => vec![Read, Read],
        ("OUT" | "SET" | "RST" | "RSET" | "FF" | "INC" | "DEC" | "NEG" | "DATERD", 1) => {
            vec![Write]
        }
        ("OUT", 2) | ("BSET" | "BRST", 2) => vec![Write, Read],
        ("MOV" | "CML" | "INT2FLT" | "FLT2INT" | "INT2INT" | "FLT2FLT", 2) => vec![Read, Write],
        ("AddOpe" | "SubOpe" | "MulOpe" | "DivOpe" | "AND" | "OR" | "XOR", 2) => vec![Read, Write],
        ("AddOpe" | "SubOpe" | "MulOpe" | "DivOpe" | "AND" | "OR" | "XOR" | "TEST", 3) => {
            vec![Read, Read, Write]
        }
        ("BMOV" | "FMOV", 3) => vec![Read, Write, Read],
        _ => vec![Either; count],
    }
}

/// Items one operand covers; `None` when it is not a constant.
fn items(operation: &str, at: usize, operands: &[&str]) -> Option<u32> {
    match (operation, at) {
        ("BMOV", 0 | 1) | ("FMOV", 1) => {
            constant(operands.get(2)?).and_then(|count| u32::try_from(count).ok())
        }
        ("DATERD" | "DATEWR", 0) => Some(7),
        _ => Some(1),
    }
}

/// The type and the number of items one operand covers. A wide product, or a
/// quotient with its remainder, is saved as an array type of two items.
pub(crate) fn size<'a>(step: &Step<'a>, at: usize) -> (&'a str, Option<u32>) {
    let code = step.types.get(at).copied().unwrap_or_default();
    if matches!(step.operation, "MulOpe" | "DivOpe") && at == 2 {
        if let Some(element) = code.strip_suffix('a') {
            return (element, Some(2));
        }
    }
    (code, items(step.operation, at, &step.operands))
}

pub(crate) fn bit_of(name: &str) -> Option<u8> {
    let (_, bit) = name.split_once('.')?;
    u8::from_str_radix(bit, 16).ok()
}

/// The first label id in an operand, such as `_lid/12/3`.
fn root(operand: &str) -> Option<&str> {
    let text = &operand[operand.find("_lid/")?..];
    let end = text.find(['}', ':', ']', ',']).unwrap_or(text.len());
    Some(&text[..end])
}

/// The device that an index register moves.
fn indexed_base(operand: &str) -> Option<(String, u32)> {
    if !operand.contains("s=Zs") && !operand.contains("s=LZs") {
        return None;
    }
    let mut fields = operand[operand.find("d{s=")? + 4..].split([':', '}']);
    let area = fields.next()?.to_owned();
    Some((area, fields.next()?.strip_prefix("a=")?.parse().ok()?))
}

pub(crate) struct Step<'a> {
    pub site: usize,
    pub place: &'a str,
    pub operation: &'a str,
    pub operands: Vec<&'a str>,
    pub types: Vec<&'a str>,
}

impl Index {
    pub fn build(ir: &TrialIr, raw: &Value, names: &Labels) -> Self {
        let mut index = Self::default();
        for (label, (area, number)) in &ir.label_device_aliases {
            if let Some(root) = root(label) {
                let member = (label.clone(), area.clone(), *number);
                index
                    .members
                    .entry(root.to_owned())
                    .or_default()
                    .push(member);
            }
        }
        let mut sites = BTreeMap::<&Key, usize>::new();
        for sheet in &ir.plan.sheets {
            let program = sheet.program_name.clone().unwrap_or_default();
            let block = sheet.block_name.clone().unwrap_or_default();
            let unit = unit_of_block(&program, &block);
            sites.insert(&sheet.key, index.sites.len());
            index.sites.push(Site {
                program,
                block,
                unit,
            });
        }
        let unnamed = index.sites.len();
        index.sites.push(Site {
            program: String::new(),
            block: String::new(),
            unit: None,
        });
        let site = |key: &Key| sites.get(key).copied().unwrap_or(unnamed);
        for row in &ir.rows {
            for step in &row.instructions {
                let step = Step {
                    site: site(&row.key),
                    place: &step.cell,
                    operation: &step.operation,
                    operands: step.operands.iter().map(|o| o.operand.as_str()).collect(),
                    types: step.operands.iter().map(|o| o.type_code.as_str()).collect(),
                };
                index.add(ir, names, &step);
            }
        }
        for sheet in ir.fbd.iter().flat_map(|section| &section.sheets) {
            for entry in &sheet.row.entries {
                let MilEntry::Instruction(step) = entry else {
                    continue;
                };
                let step = Step {
                    site: site(&sheet.key),
                    place: &step.position.to_string(),
                    operation: &step.operation,
                    operands: step.operands.iter().map(String::as_str).collect(),
                    types: step.operand_types.iter().map(String::as_str).collect(),
                };
                index.add(ir, names, &step);
            }
        }
        // Everything else (ST, SFC, bodies of functions and function blocks)
        // is not read in detail: any device named there may be written.
        for (section, value) in raw.as_object().into_iter().flatten() {
            match section.as_str() {
                "rows" | "plan" | "label_device_aliases" | "trial" | "initial_state" => {}
                "fbd" => {
                    for (part, value) in value.as_object().into_iter().flatten() {
                        if part != "sheets" {
                            index.mention(ir, value);
                            continue;
                        }
                        // ST written inside an FBD has no instructions there.
                        for sheet in value.as_array().into_iter().flatten() {
                            index.mention(ir, &sheet["binding"]["inline_actions"]);
                        }
                    }
                }
                _ => index.mention(ir, value),
            }
        }
        index
    }

    fn mention(&mut self, ir: &TrialIr, value: &Value) {
        match value {
            Value::String(text) => self.touch(ir, text, "A32", Some(1)),
            Value::Array(items) => items.iter().for_each(|item| self.mention(ir, item)),
            Value::Object(items) => items.values().for_each(|item| self.mention(ir, item)),
            _ => {}
        }
    }

    /// Notes a write through `operand`, as far as it can be placed.
    fn touch(&mut self, ir: &TrialIr, operand: &str, code: &str, items: Option<u32>) {
        if let Some(found) = span(ir, operand, code, items) {
            if let Some(bit) = bit_of(&found.name) {
                self.written_bits.insert((found.area, found.start, bit));
                return;
            }
            match found.units {
                Some(units) => {
                    let end = found.start.saturating_add(units);
                    for number in found.start..end.min(found.start.saturating_add(1 << 16)) {
                        self.written.insert((found.area.clone(), number));
                    }
                }
                None => {
                    self.written.insert((found.area.clone(), found.start));
                    self.open.insert((found.area, found.start));
                }
            }
        } else if is_indirect(operand) {
            // The device that the pointer was set to counts as written there.
        } else if let Some(base) = indexed_base(operand) {
            self.indexed.insert(base);
        } else if let Some(members) = root(operand).and_then(|id| self.members.get(id)) {
            // A whole structure or array, or an element chosen while running.
            for (label, area, number) in members {
                if label.contains(operand) || operand.contains(":i=[") {
                    self.written.insert((area.clone(), *number));
                }
            }
        }
    }

    fn add(&mut self, ir: &TrialIr, names: &Labels, step: &Step) {
        let roles = access(step.operation, step.operands.len());
        for (at, (operand, role)) in step.operands.iter().zip(roles).enumerate() {
            if operand.starts_with("c{") || operand.starts_with("tl{") || operand.starts_with("e{")
            {
                continue;
            }
            let (code, items) = size(step, at);
            if role == Access::Write && is_indirect(operand) {
                self.pointer_writes += 1;
            }
            if role != Access::Read {
                self.touch(ir, operand, code, items);
            }
            let Some(found) = span(ir, operand, code, items) else {
                continue;
            };
            let bit = bit_of(&found.name);
            let operands: Vec<_> = step
                .operands
                .iter()
                .map(|o| operand_text(o, names))
                .collect();
            let one = span(ir, operand, code, Some(1)).and_then(|one| one.units);
            let units = found.units.unwrap_or(1);
            self.uses.push(Use {
                site: step.site,
                end: found.start.saturating_add(units),
                width: one.unwrap_or(1).clamp(1, units.max(1)),
                area: found.area,
                start: found.start,
                bit,
                access: role,
                place: step.place.to_owned(),
                text: format!("{} {}", step.operation, operands.join(", ")),
            });
        }
    }

    /// Whether anything writes the device. One bit needs a writer of that bit
    /// or of the whole word; for a whole word, a writer of any bit will do.
    pub fn written(&self, area: &str, number: u32, bit: Option<u8>) -> bool {
        let (low, high) = bit.map_or((0, 15), |bit| (bit, bit));
        let bits = (area.to_owned(), number, low)..=(area.to_owned(), number, high);
        self.written.contains(&(area.to_owned(), number))
            || self.written_bits.range(bits).next().is_some()
    }

    /// Why the device may be written after all.
    pub fn doubt(&self, area: &str, number: u32) -> Option<&'static str> {
        let near = (area.to_owned(), number.saturating_sub(REACH))..=(area.to_owned(), number);
        if self.open.range(near.clone()).next().is_some() {
            Some("unknown_length_write")
        } else if self.indexed.range(near).next().is_some() {
            Some("indexed_write")
        } else {
            None
        }
    }
}
