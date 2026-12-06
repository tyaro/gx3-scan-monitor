//! Calendar comparisons use three consecutive words and the comparison-mask
//! operand saved by GX Works3. Unselected fields are never read.
use super::{Arg, Compare, LabelShapes, Memory, Result, Scalar};
use crate::clock::days_in_month;
use crate::memory::Code;
use gx3sim_ir::Instruction;

pub(super) const MAX_STRING: usize = 16383;

pub(super) enum StringSource {
    Literal(Result<Vec<u8>>),
    Words(Result<Arg>),
}

impl StringSource {
    pub(super) fn compile(raw: &str, labels: &LabelShapes) -> Self {
        if raw.starts_with("c{") {
            let bytes = (|| {
                let fields = crate::units::fields(raw, "c").ok_or("constant_unsupported")?;
                if fields.get("s") != Some(&"String") {
                    return Err(format!("constant_unsupported: {raw}"));
                }
                let source = fields.get("v").ok_or("constant_unsupported")?;
                let encoded = crate::plc_string::encode_cp932(source)?;
                let len = encoded
                    .iter()
                    .position(|&byte| byte == 0)
                    .unwrap_or(encoded.len());
                if len > MAX_STRING {
                    return Err("string_too_long".into());
                }
                Ok(encoded[..len].to_vec())
            })();
            Self::Literal(bytes)
        } else {
            Self::Words(Arg::word_block(raw, "A16", false, labels))
        }
    }

    pub(super) fn bytes(&self, mem: &Memory, offset: usize) -> Result<[u8; 2]> {
        match self {
            Self::Literal(value) => {
                let bytes = value.as_ref().map_err(Clone::clone)?;
                Ok([
                    bytes.get(offset).copied().unwrap_or(0),
                    bytes.get(offset + 1).copied().unwrap_or(0),
                ])
            }
            Self::Words(base) => {
                let base = base.as_ref().map_err(|_| "block_unresolved".to_string())?;
                let word = mem.block_word_arg(base, (offset / 2) as u32)?;
                let value = mem.read(&word).map_err(|error| {
                    if error.starts_with("partial_address")
                        || error.starts_with("address_as_integer")
                    {
                        "address_as_string".into()
                    } else {
                        error
                    }
                })?;
                Ok((value.integer()? as u16).to_le_bytes())
            }
        }
    }

    pub(super) fn read(&self, mem: &Memory, count: Option<usize>) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        let limit = count.unwrap_or(MAX_STRING);
        for offset in (0..=limit).step_by(2) {
            if count == Some(offset) {
                break;
            }
            for byte in self.bytes(mem, offset)? {
                if let Some(count) = count {
                    if data.len() == count {
                        return Ok(data);
                    }
                } else if byte == 0 {
                    return Ok(data);
                } else if data.len() >= MAX_STRING {
                    return Err("string_too_long".into());
                }
                data.push(byte);
            }
        }
        Ok(data)
    }
}

pub(super) struct Text {
    comparison: Compare,
    left: StringSource,
    right: StringSource,
}

impl Text {
    pub(super) fn compile(i: &Instruction, comparison: Compare, labels: &LabelShapes) -> Self {
        Self {
            comparison,
            left: StringSource::compile(&i.operands[0].operand, labels),
            right: StringSource::compile(&i.operands[1].operand, labels),
        }
    }

    pub(super) fn run(&self, mem: &Memory) -> Result<bool> {
        for offset in (0..=MAX_STRING).step_by(2) {
            let bytes = || -> Result<_> {
                Ok((
                    self.left.bytes(mem, offset)?,
                    self.right.bytes(mem, offset)?,
                ))
            };
            let (left, right) = match bytes() {
                Ok(values) => values,
                Err(error)
                    if [
                        "block_unresolved",
                        "address_out_of_range",
                        "string_too_long",
                    ]
                    .contains(&error.split(':').next().unwrap_or_default()) =>
                {
                    return Ok(false)
                }
                Err(error) => return Err(error),
            };
            for ((a, b), n) in left.into_iter().zip(right).zip(offset..) {
                if n == MAX_STRING && a.max(b) > 0 {
                    return Ok(false);
                }
                if a != b || a == 0 {
                    return Ok(self.comparison.apply(a, b));
                }
            }
        }
        Ok(false)
    }
}

pub(super) fn numeric(mem: &Memory, comparison: Compare, left: &Arg, right: &Arg) -> Result<bool> {
    let left_address = mem.read_address(left)?.is_some();
    let right_address = mem.read_address(right)?.is_some();
    if left_address || right_address {
        if left_address != right_address && matches!(comparison, Compare::Eq | Compare::Ne) {
            let scalar = if left_address { right } else { left };
            let value = crate::fc_trace::diagram_read(mem, scalar)?.integer()?;
            if value == 0 || scalar.code == Code::Unsigned32 && value == 0xffff_ffff {
                return Ok(matches!(comparison, Compare::Ne));
            }
        }
        return Err("address_compared: LD contact".into());
    }
    let (a, b) = (
        crate::fc_trace::diagram_read(mem, left)?,
        crate::fc_trace::diagram_read(mem, right)?,
    );
    Ok(match left.code {
        Code::Real32 => comparison.apply(a.real()?, b.real()?),
        Code::Real64 => comparison.apply(a.long_real()?, b.long_real()?),
        _ => comparison.apply(a.integer()?, b.integer()?),
    })
}

pub(super) struct Calendar {
    comparison: Compare,
    date: bool,
    left: Result<Arg>,
    right: Result<Arg>,
    mask: Arg,
    invalid: Arg,
}

impl Calendar {
    pub(super) fn compile(
        i: &Instruction,
        comparison: Compare,
        date: bool,
        labels: &LabelShapes,
    ) -> Result<Self> {
        let word = |index: usize| Arg::word_block(&i.operands[index].operand, "A16", false, labels);
        Ok(Self {
            comparison,
            date,
            left: word(0),
            right: word(1),
            mask: Arg::for_ld(&i.operands[2].operand, "A16", false, labels)?,
            invalid: Arg::parse("SM709", "Abl", true)?,
        })
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<bool> {
        let mask = mem.read(&self.mask)?.integer()?;
        if mask & !0x8007 != 0 || mask & 7 == 0 {
            return Ok(false);
        }
        let fields = [0, 1, 2]
            .into_iter()
            .filter(|index| mask & (4 >> index) != 0)
            .collect::<Vec<_>>();
        let read = |base: &Result<Arg>| {
            let base = base.as_ref().map_err(Clone::clone)?;
            mem.validate_word_block(base, 3)?;
            fields
                .iter()
                .map(|&field| {
                    let word = mem.block_word_arg(base, field)?;
                    Ok(i32::from(mem.read(&word)?.integer()? as i16))
                })
                .collect::<Result<Vec<_>>>()
        };
        let left = read(&self.left);
        let right = if mask & 0x8000 != 0 {
            let clock = mem.clock_fields()?;
            let start = if self.date { 0 } else { 3 };
            Ok(fields
                .iter()
                .map(|&field| clock[start + field as usize])
                .collect())
        } else {
            read(&self.right)
        };
        let (a, b) = match (left, right) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(reason), _) | (_, Err(reason))
                if reason.starts_with("indeterminate_value_used") =>
            {
                return Err(reason);
            }
            _ => {
                mem.write(&self.invalid, Scalar::Bool(true))?;
                return Ok(false);
            }
        };
        let limits = if self.date {
            [(1980, 2079), (1, 12), (1, 31)]
        } else {
            [(0, 23), (0, 59), (0, 59)]
        };
        for values in [&a, &b] {
            if fields.iter().zip(values).any(|(&i, value)| {
                let (low, high) = limits[i as usize];
                !(low..=high).contains(value)
            }) {
                mem.write(&self.invalid, Scalar::Bool(true))?;
                return Ok(false);
            }
            if self.date && values.len() == 3 && values[2] > days_in_month(values[0], values[1]) {
                return Ok(false);
            }
        }
        Ok(self.comparison.apply(a, b))
    }
}
