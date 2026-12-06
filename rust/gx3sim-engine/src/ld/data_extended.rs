//! R08ENCPU bit extraction, checksums, integer roots, and table search.
use super::{Arg, Code, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

enum Operation {
    Sqrt(Arg, Arg),
    Bit {
        source: Arg,
        target: Arg,
        position: Arg,
        width: u32,
    },
    Range {
        source: Arg,
        target: Arg,
        key: Arg,
        count: Arg,
        stride: u32,
    },
    Checksum {
        crc: bool,
        source: Arg,
        target: Arg,
        count: Arg,
        byte_mode: Arg,
    },
}

pub(super) struct DataExtended(Operation);

impl DataExtended {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("data operation condition".into()),
        };
        let mil = i.operation.as_str();
        let raw = |n: usize| i.operands[n].operand.as_str();
        let arg = |n, code, writes| Arg::for_ld(raw(n), code, writes, labels);
        let block = |n, writes| Arg::word_block(raw(n), "A16", writes, labels);
        let named = |prefix| i.ld_operation == format!("{prefix}{mil}{pulse}");
        let width = |typ| if typ == "A32" { 32 } else { 16 };
        let prefix = |typ| if typ == "A32" { "D" } else { "" };
        let operation = match (mil, types) {
            ("SQRT", [src, dst])
                if src == dst
                    && (*src == "A32" || *src == "A16" && pulse == "P")
                    && named(prefix(*src)) =>
            {
                Operation::Sqrt(arg(0, *src, false)?, arg(1, *dst, true)?)
            }
            ("BON", [src @ ("A16" | "A32"), "Abl", "A16"]) if named(prefix(*src)) => {
                Operation::Bit {
                    source: arg(0, *src, false)?,
                    target: arg(1, "Abl", true)?,
                    position: arg(2, "A16", false)?,
                    width: width(*src),
                }
            }
            ("SERMM", [src @ ("A16" | "A32"), key, dest, "A16"])
                if src == key && *dest == format!("{src}a") && named(prefix(*src)) =>
            {
                Operation::Range {
                    source: block(0, false)?,
                    target: block(2, true)?,
                    key: arg(1, if *src == "A16" { "A16s" } else { "A32s" }, false)?,
                    count: arg(3, "A16", false)?,
                    stride: width(*src) / 16,
                }
            }
            ("CRC", ["A16", "A16", "A16"]) | ("CCD", ["A16", "A16a", "A16"]) if named("") => {
                Operation::Checksum {
                    crc: mil == "CRC",
                    source: block(0, false)?,
                    target: block(1, true)?,
                    count: arg(2, "A16", false)?,
                    byte_mode: Arg::parse("SM772", "Abl", false)?,
                }
            }
            _ => return Err("data operation signature".into()),
        };
        Ok(Self(operation))
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match &self.0 {
            Operation::Sqrt(source, target) => {
                let number = mem.read(source)?.integer()? as u64;
                mem.write(target, Scalar::Int(number.isqrt() as i64))
            }
            Operation::Bit {
                source,
                target,
                position,
                width,
            } => {
                let position = mem.read(position)?.integer()? as u32;
                if position >= *width {
                    return Err(format!("bon_bit_position: 3405H: {position}"));
                }
                let value = mem.read(source)?.integer()?;
                mem.write(target, Scalar::Bool(value & (1 << position) != 0))
            }
            Operation::Range {
                source,
                target,
                key,
                count,
                stride,
            } => {
                let count = mem.read(count)?.integer()? as u32;
                if count == 0 {
                    return Ok(());
                }
                mem.validate_word_block(source, count * stride)?;
                mem.validate_word_block(target, 5 * stride)?;
                let key = mem.read(key)?.integer()?;
                let values = (0..count)
                    .map(|index| {
                        let mut cell = mem.block_word_arg(source, index * stride)?;
                        cell.code = if *stride == 1 {
                            Code::Signed16
                        } else {
                            Code::Signed32
                        };
                        mem.read(&cell)?.integer()
                    })
                    .collect::<Result<Vec<_>>>()?;
                let (mut hits, mut first, mut last, mut min, mut max) = (0, 0, 0, 0, 0);
                for (i, &value) in values.iter().enumerate() {
                    if value == key {
                        if hits == 0 {
                            first = i;
                        }
                        last = i;
                        hits += 1;
                    }
                    if value <= values[min] {
                        min = i;
                    }
                    if value >= values[max] {
                        max = i;
                    }
                }
                for (index, value) in [hits, first, last, min, max].into_iter().enumerate() {
                    let mut arg = mem.block_word_arg(target, index as u32 * stride)?;
                    if *stride == 2 {
                        arg.code = Code::Double;
                    }
                    mem.write(&arg, Scalar::Int(value as i64))?;
                }
                Ok(())
            }
            Operation::Checksum {
                crc,
                source,
                target,
                count,
                byte_mode,
            } => {
                let bytes = mem.read(count)?.integer()? as u32;
                if bytes == 0 {
                    return Ok(());
                }
                let byte_mode = mem.read(byte_mode)?.bit()?;
                let width = if byte_mode { 1 } else { 2 };
                mem.validate_word_block(source, bytes.div_ceil(width))?;
                let mut checked = 0xffffu16;
                let mut sum = 0u16;
                let mut parity = 0u8;
                for offset in 0..bytes.div_ceil(width) {
                    let arg = mem.block_word_arg(source, offset)?;
                    let data = (mem.read(&arg)?.integer()? as u16).to_le_bytes();
                    let available = (bytes - offset * width).min(width);
                    for &byte in &data[..available as usize] {
                        if *crc {
                            checked ^= u16::from(byte);
                            for _ in 0..8 {
                                checked =
                                    (checked >> 1) ^ if checked & 1 != 0 { 0xa001 } else { 0 };
                            }
                        } else {
                            sum = sum.wrapping_add(u16::from(byte));
                            parity ^= byte;
                        }
                    }
                }
                let (first, second) = if *crc {
                    if byte_mode {
                        (checked & 0xff, Some((checked >> 8) as u8))
                    } else {
                        (checked, None)
                    }
                } else {
                    (sum, Some(parity))
                };
                mem.validate_word_block(target, 1 + u32::from(second.is_some()))?;
                let a = mem.block_word_arg(target, 0)?;
                let b = second
                    .map(|value| -> Result<_> { Ok((mem.block_word_arg(target, 1)?, value)) })
                    .transpose()?;
                mem.write(&a, Scalar::Int(i64::from(first)))?;
                if let Some((arg, value)) = b {
                    mem.write(&arg, Scalar::Int(i64::from(value)))?;
                }
                Ok(())
            }
        }
    }
}
