//! Intelligent-module buffer words shared by direct U/G operands and LD TO/FROM.
//! The trial's DeviceMemory returns zero for an unwritten word in a configured unit.
use crate::memory::{
    digest::{decimal_order, DigestWriter},
    Arg, Memory, Scalar,
};
use gx3sim_ir::{Instruction, LabelShapes};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct UnitBuffers {
    configured: Option<BTreeSet<u32>>,
    words: BTreeMap<(u32, u64), u16>,
}

impl UnitBuffers {
    pub(crate) fn new(units: Option<&[(u32, String)]>) -> Self {
        Self {
            configured: units.map(|entries| entries.iter().map(|(number, _)| *number).collect()),
            words: BTreeMap::new(),
        }
    }

    pub(crate) fn check(&self, number: u32) -> Result<()> {
        if self
            .configured
            .as_ref()
            .is_some_and(|units| units.contains(&number))
        {
            Ok(())
        } else {
            Err(format!("unit_not_found: {number}"))
        }
    }

    pub(crate) fn read(&self, unit: u32, address: u64) -> u16 {
        self.words.get(&(unit, address)).copied().unwrap_or(0)
    }

    pub(crate) fn write(&mut self, unit: u32, address: u64, value: u16) {
        self.words.insert((unit, address), value);
    }

    /// In Python repr order all CPU word keys "('D', ...)" come before
    /// buffer word keys "(('U', ...), ...)". The numbers then sort as text.
    pub(crate) fn digest(&self, writer: &mut DigestWriter) {
        let mut entries: Vec<_> = self
            .words
            .iter()
            .map(|(&(number, address), &value)| {
                (
                    (decimal_order(u64::from(number)), decimal_order(address)),
                    value,
                )
            })
            .collect();
        entries.sort_unstable_by_key(|(key, _)| *key);
        for (((_, number), (_, address)), value) in entries {
            writer.append(format_args!(
                "[\"words\",[[\"U\",{number}],{address}],{value}]\n"
            ));
        }
    }
}

/// Parse fields at the node's own depth, keeping nested MIL operands intact.
pub(crate) fn fields<'a>(raw: &'a str, tag: &str) -> Option<BTreeMap<&'a str, &'a str>> {
    let body = raw
        .strip_prefix(tag)?
        .strip_prefix('{')?
        .strip_suffix('}')?;
    let mut parts = BTreeMap::new();
    let mut depth = 0usize;
    let mut start = 0;
    // The indexes of an array, `i=[x:y]`, are one field.
    let mut listed = false;
    for (index, ch) in body.bytes().chain(*b":").enumerate() {
        match ch {
            b'[' if depth == 0 && tag == "A" => listed = true,
            b']' if depth == 0 => listed = false,
            b':' if listed => {}
            b'{' => depth += 1,
            b'}' => depth = depth.checked_sub(1)?,
            b':' if depth == 0 => {
                let (key, value) = body[start..index].split_once('=')?;
                if key.is_empty() || parts.insert(key, value).is_some() {
                    return None;
                }
                start = index + 1;
            }
            _ => {}
        }
    }
    (depth == 0).then_some(parts)
}

fn decimal(raw: &str) -> Option<u32> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn device_address(raw: &str, area: &str) -> Option<u32> {
    let f = fields(raw, "d")?;
    if f.get("s") != Some(&area)
        || !f.keys().all(|key| matches!(*key, "s" | "a" | "vt" | "t"))
        || !matches!(f.get("vt"), Some(&"nn" | &"r" | &"u" | &"ud" | &"d"))
    {
        return None;
    }
    decimal(f.get("a")?)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct BufferRef {
    unit: u32,
    index: Option<Box<Arg>>,
    address: u64,
    bit: Option<u8>,
}

impl BufferRef {
    /// Only captures B{...} buffer words or their Dots bit selector.
    /// U0EZ1\G400 is saved as a B node with an indexed Us base.
    pub(crate) fn parse(raw: &str) -> Result<Option<Self>> {
        let invalid = || format!("device_form_unsupported: {raw}");
        let (word, bit) = if raw.starts_with("B{") {
            (raw, None)
        } else if raw.starts_with("M{") && raw.contains("B{") {
            let f = fields(raw, "M").ok_or_else(invalid)?;
            let base = f
                .get("b")
                .filter(|b| b.starts_with("B{"))
                .ok_or_else(invalid)?;
            let modifier = f
                .get("m")
                .and_then(|m| fields(m, "c"))
                .ok_or_else(invalid)?;
            if f.len() != 2 || modifier.len() != 2 || modifier.get("s") != Some(&"Dots") {
                return Err(invalid());
            }
            let bit = modifier
                .get("v")
                .and_then(|v| decimal(v))
                .ok_or_else(invalid)?;
            if bit > 15 {
                return Err(format!("bit_out_of_range: {raw}"));
            }
            (*base, Some(bit as u8))
        } else {
            return Ok(None);
        };
        let f = fields(word, "B").ok_or_else(invalid)?;
        if !f.keys().all(|key| matches!(*key, "b" | "e" | "vt"))
            || !matches!(f.get("vt"), None | Some(&"i"))
        {
            return Err(invalid());
        }
        let address = f
            .get("e")
            .and_then(|e| device_address(e, "G"))
            .ok_or_else(invalid)?;
        let base = f.get("b").ok_or_else(invalid)?;
        let (unit, index) = if base.starts_with("M{") {
            let m = fields(base, "M")
                .filter(|m| m.len() == 2)
                .ok_or_else(invalid)?;
            let unit = m
                .get("b")
                .and_then(|b| device_address(b, "Us"))
                .ok_or_else(invalid)?;
            let z = m
                .get("m")
                .and_then(|m| fields(m, "d"))
                .ok_or_else(invalid)?;
            if z.len() != 3 || z.get("s") != Some(&"Zs") || z.get("vt") != Some(&"nn") {
                return Err(invalid());
            }
            let register = z.get("a").and_then(|a| decimal(a)).ok_or_else(invalid)?;
            (
                unit,
                Some(Box::new(Arg::parse(
                    &format!("Z{register}"),
                    "A16s",
                    false,
                )?)),
            )
        } else {
            (device_address(base, "Us").ok_or_else(invalid)?, None)
        };
        Ok(Some(Self {
            unit,
            index,
            address: u64::from(address),
            bit,
        }))
    }

    pub(crate) fn check_type(&self, boolean: bool) -> Result<()> {
        if self.bit.is_some() == boolean {
            Ok(())
        } else {
            Err("type_mismatch: unit buffer operand".into())
        }
    }

    pub(crate) fn word_at(&self, offset: u32) -> Result<Self> {
        self.check_type(false)?;
        let address = self
            .address
            .checked_add(u64::from(offset))
            .ok_or("word address overflow")?;
        Ok(Self {
            address,
            ..self.clone()
        })
    }

    fn resolve(&self, memory: &Memory) -> Result<u32> {
        let offset = match &self.index {
            Some(index) => memory.read(index)?.integer()?,
            None => 0,
        };
        let unit = u32::try_from(i64::from(self.unit) + offset)
            .map_err(|_| "device_out_of_range: indexed unit number")?;
        if memory.units.configured.is_none() {
            return Err("unit_buffer_unavailable".into());
        }
        memory.units.check(unit)?;
        Ok(unit)
    }

    pub(crate) fn read(&self, memory: &Memory, double: bool) -> Result<Scalar> {
        let unit = self.resolve(memory)?;
        let low = memory.units.read(unit, self.address);
        if let Some(bit) = self.bit {
            return Ok(Scalar::Bool(low & (1 << bit) != 0));
        }
        let high = if double {
            memory.units.read(unit, self.address + 1)
        } else {
            0
        };
        Ok(Scalar::Int(i64::from(low) | (i64::from(high) << 16)))
    }

    pub(crate) fn write(&self, memory: &mut Memory, double: bool, value: Scalar) -> Result<()> {
        let unit = self.resolve(memory)?;
        if let Some(bit) = self.bit {
            let old = memory.units.read(unit, self.address);
            let mask = 1 << bit;
            memory.units.write(
                unit,
                self.address,
                if value.bit()? {
                    old | mask
                } else {
                    old & !mask
                },
            );
        } else {
            let value = value.integer()?;
            memory.units.write(unit, self.address, value as u16);
            if double {
                memory
                    .units
                    .write(unit, self.address + 1, (value >> 16) as u16);
            }
        }
        Ok(())
    }
}

pub(crate) struct UnitTransfer {
    to_unit: bool,
    number: Arg,
    address: Arg,
    count: Arg,
    data: Arg,
    data_raw: String,
    constant: bool,
}

impl UnitTransfer {
    pub(crate) fn compile(instruction: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let [number, address, data, count] = instruction.operands.as_slice() else {
            return Err("unsupported TO/FROM operand count".into());
        };
        let to_unit = match instruction.operation.as_str() {
            "TO" => true,
            "FROM" => false,
            _ => return Err("unsupported TO/FROM operation".into()),
        };
        let constant = data.operand.starts_with("c{");
        if !constant
            && !["ZR", "SD", "SW", "D", "R", "W"].iter().any(|area| {
                data.operand
                    .strip_prefix(area)
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
            })
        {
            return Err(format!("unsupported TO/FROM word block: {}", data.operand));
        }
        // A constant used as a FROM destination is a run-time stop when energized.
        Ok(Self {
            to_unit,
            number: Arg::for_ld(&number.operand, "A16", false, labels)?,
            address: Arg::for_ld(&address.operand, "A16", false, labels)?,
            count: Arg::for_ld(&count.operand, "A16", false, labels)?,
            data: Arg::for_ld(&data.operand, "A16", !to_unit && !constant, labels)?,
            data_raw: data.operand.clone(),
            constant,
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        let number = memory.read(&self.number)?.integer()? as u32;
        let address = memory.read(&self.address)?.integer()? as u64;
        let count = memory.read(&self.count)?.integer()? as u32;
        if count == 0 {
            return Err("block_count_zero: 0".into());
        }
        if self.constant {
            if !self.to_unit {
                return Err(format!("constant_target: {}", self.data_raw));
            }
            if count != 1 {
                return Err(format!("unit_constant_block: {count}"));
            }
        } else if count > 1 {
            self.data.word_at(count - 1)?;
        }
        memory.units.check(number)?;
        for k in 0..count {
            let next;
            let word = if k == 0 {
                &self.data
            } else {
                next = self.data.word_at(k)?;
                &next
            };
            let address = address + u64::from(k);
            if self.to_unit {
                let value = memory.read(word)?.integer()? as u16;
                memory.units.write(number, address, value);
            } else {
                let value = memory.units.read(number, address);
                memory.write(word, Scalar::Int(i64::from(value)))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(memory: &mut Memory, raw: &str, value: i64) {
        memory
            .write(&Arg::parse(raw, "A16", true).unwrap(), Scalar::Int(value))
            .unwrap();
    }

    fn transfer(operation: &str, data: &str, count: u16) -> UnitTransfer {
        let constant = data.starts_with("c{");
        UnitTransfer {
            to_unit: operation == "TO",
            number: Arg::parse("D0", "A16", false).unwrap(),
            address: Arg::parse("D1", "A16", false).unwrap(),
            count: Arg::parse(&format!("c{{s=K_1:v={count}:si=s}}"), "A16", false).unwrap(),
            data: Arg::parse(data, "A16", false).unwrap(),
            data_raw: data.into(),
            constant,
        }
    }

    #[test]
    fn fmov_fills_consecutive_words_in_the_selected_unit() {
        use gx3sim_ir::fbd::MilEntry;
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/block.json.gz");
        let mut ir = gx3sim_ir::read_ir(fixture).unwrap();
        ir.units = Some(vec![(2, "A".into()), (3, "B".into())]);
        let row = &mut ir.fbd.as_mut().unwrap().sheets[0].row;
        let fill = row
            .entries
            .iter_mut()
            .find_map(|entry| match entry {
                MilEntry::Instruction(i) if i.operation == "FMOV" => Some(i),
                _ => None,
            })
            .unwrap();
        fill.operands = vec![
            "c{s=K_1:v=37:si=s}".into(),
            "B{b=d{s=Us:a=2:vt=nn}:e=d{s=G:a=8:vt=nn}}".into(),
            "c{s=K_1:v=3:si=s}".into(),
        ];
        let mut engine = crate::Engine::new(&ir).unwrap();
        engine.scan().unwrap();
        let words = &engine.state.memory.units.words;
        assert_eq!(
            words,
            &BTreeMap::from([((2, 8), 37), ((2, 9), 37), ((2, 10), 37)])
        );
    }

    #[test]
    fn direct_indexed_bits_and_double_words_alias_to_and_from() {
        let mut memory = Memory::default();
        memory.units = UnitBuffers::new(Some(&[(14, "R60AD8-G".into()), (21, "R60TD8-G".into())]));
        let indexed = "B{b=M{b=d{s=Us:a=0:vt=nn}:m=d{s=Zs:a=1:vt=nn}}:e=d{s=G:a=400:vt=nn}}";
        let word = BufferRef::parse(indexed).unwrap().unwrap();
        let bit = BufferRef::parse(&format!("M{{b={indexed}:m=c{{s=Dots:v=3}}}}"))
            .unwrap()
            .unwrap();
        set(&mut memory, "Z1", 14);
        word.write(&mut memory, true, Scalar::Int(-2)).unwrap();
        bit.write(&mut memory, false, Scalar::Bool(false)).unwrap();
        set(&mut memory, "D0", 14);
        set(&mut memory, "D1", 400);
        transfer("FROM", "D20", 2).run(&mut memory).unwrap();
        for (raw, value) in [("D20", 0xfff6), ("D21", 0xffff)] {
            assert_eq!(
                memory
                    .read(&Arg::parse(raw, "A16", false).unwrap())
                    .unwrap(),
                Scalar::Int(value)
            );
        }
        set(&mut memory, "D0", 21);
        set(&mut memory, "Z1", 21);
        assert_eq!(word.read(&memory, true).unwrap(), Scalar::Int(0));
        transfer("TO", "D20", 2).run(&mut memory).unwrap();
        assert_eq!(word.read(&memory, true).unwrap(), Scalar::Int(0xfffffff6));
        let real = Arg::parse(indexed, "Ar32", true).unwrap();
        let value = crate::real::Real32::new(-3.5).unwrap();
        memory.write(&real, Scalar::Float(value)).unwrap();
        assert_eq!(memory.read(&real).unwrap(), Scalar::Float(value));
        assert_eq!(
            word.read(&memory, true).unwrap(),
            Scalar::Int(i64::from(value.bits()))
        );
        assert!(bit.word_at(1).is_err());
        let next = word.word_at(1).unwrap();
        set(&mut memory, "Z1", 21);
        next.write(&mut memory, false, Scalar::Int(51)).unwrap();
        assert_eq!(memory.units.read(21, 401), 51);
        set(&mut memory, "Z1", -1);
        assert!(word
            .read(&memory, false)
            .unwrap_err()
            .contains("device_out_of_range"));
    }

    #[test]
    fn stops_preserve_buffer_and_do_not_create_words_on_read() {
        let mut memory = Memory::default();
        let raw = "B{b=d{s=Us:a=14:vt=nn}:e=d{s=G:a=42:vt=nn}}";
        let word = BufferRef::parse(raw).unwrap().unwrap();
        assert!(word
            .read(&memory, false)
            .unwrap_err()
            .contains("unit_buffer_unavailable"));
        memory.units = UnitBuffers::new(Some(&[(14, "R60AD8-G".into())]));
        set(&mut memory, "D0", 14);
        for (op, data, count, message) in [
            ("FROM", "c{s=K_1:v=0:si=s}", 1, "constant_target"),
            ("TO", "c{s=K_1:v=0:si=s}", 2, "unit_constant_block"),
            ("TO", "D20", 0, "block_count_zero"),
        ] {
            assert!(transfer(op, data, count)
                .run(&mut memory)
                .unwrap_err()
                .contains(message));
        }
        assert_eq!(word.read(&memory, false).unwrap(), Scalar::Int(0));
        assert!(memory.units.words.is_empty());
        set(&mut memory, "D0", 17);
        assert!(transfer("TO", "D20", 1)
            .run(&mut memory)
            .unwrap_err()
            .contains("unit_not_found"));
    }

    #[test]
    fn mixed_cpu_unit_digest_matches_python_repr_order() {
        let mut memory = Memory::default();
        memory.units = UnitBuffers::new(Some(&[(2, "A".into()), (10, "B".into())]));
        set(&mut memory, "D99", 0);
        for (number, address, value) in [(2, 2, 1), (2, 10, 0), (10, 200, 12)] {
            memory.units.write(number, address, value);
        }
        memory
            .write(&Arg::parse("Y0", "Abl", true).unwrap(), Scalar::Bool(true))
            .unwrap();
        assert_eq!(
            memory.digest(),
            "eff60f766c238262124626ac5828cc3739d8ca4879032a152cdaecc9c2c64127"
        );
    }
}
