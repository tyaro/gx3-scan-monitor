//! Saved module buffer transfers and refresh against an explicit physical image.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::{module_io::ModelName, Instruction};

pub(super) enum Operation {
    Transfer {
        unit: Arg,
        address: Arg,
        cells: Arg,
        count: Arg,
        wide: bool,
        long: bool,
        to: bool,
    },
    Model(Arg, Arg),
    Status(Arg, Arg, Arg),
    Refresh(Arg, Arg),
    Com,
}

impl Operation {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let pulse = i.condition == "p";
        let symbol = if pulse {
            i.ld_operation.strip_suffix('P')
        } else {
            Some(i.ld_operation.as_str())
        };
        let bad = || format!("unsupported module I/O signature {}", i.ld_operation);
        let arg = |at: usize| Arg::for_ld(&i.operands[at].operand, types[at], false, labels);
        let cells =
            |at: usize, target| Arg::word_block(&i.operands[at].operand, "A16", target, labels);
        let op = match (symbol.ok_or_else(bad)?, i.operation.as_str(), types) {
            ("COM", "COM", []) => Self::Com,
            ("RFS", "RFS", ["Abl", "A16"]) => Self::Refresh(arg(0)?, arg(1)?),
            ("TYPERD", "TYPERD", ["A16", "A16a"]) => Self::Model(arg(0)?, cells(1, true)?),
            ("UNIINFRD", "UNIINFRD", ["A16", "A16", "A16"]) => {
                Self::Status(arg(0)?, cells(1, true)?, arg(2)?)
            }
            (
                symbol,
                instruction,
                ["A16", addr @ ("A16" | "A32"), data @ ("A16" | "A32"), count],
            ) => {
                let long = *addr == "A32";
                let wide = *data == "A32";
                let to = instruction == "TO";
                let mnemonic = format!(
                    "{}{}{}",
                    if wide { "D" } else { "" },
                    if to { "TO" } else { "FROM" },
                    if long { "D" } else { "" }
                );
                if symbol != mnemonic
                    || count != addr
                    || (!pulse && !wide && !long)
                    || instruction
                        != if to {
                            "TO"
                        } else if wide && long {
                            "DFROM"
                        } else {
                            "FROM"
                        }
                {
                    return Err(bad());
                }
                Self::Transfer {
                    unit: arg(0)?,
                    address: arg(1)?,
                    cells: cells(2, !to)?,
                    count: arg(3)?,
                    wide,
                    long,
                    to,
                }
            }
            _ => return Err(bad()),
        };
        Ok(op)
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let integer = |arg| mem.read(arg)?.integer();
        let image = || {
            mem.module_io
                .as_ref()
                .ok_or_else(|| "module_io_unavailable".to_owned())
        };
        let (cells, words) = match self {
            Self::Transfer {
                unit,
                address,
                cells,
                count,
                wide,
                long,
                to,
            } => {
                let count = integer(count)? * if *wide { 2 } else { 1 };
                if !(0..=1 << 20).contains(&count) {
                    return Err(format!("transfer_span_unresolved: {count}"));
                }
                if count == 0 {
                    return Ok(());
                }
                let unit = integer(unit)? as u32;
                let address = integer(address)?;
                let limit = if *long {
                    u32::MAX as i64
                } else {
                    u16::MAX as i64
                };
                if address < 0 || address + count - 1 > limit {
                    return Err(format!("unit_address_range: {address}"));
                }
                let addresses = (0..count as u32)
                    .map(|i| mem.resolve_word_address(&mem.block_word_arg(cells, i)?))
                    .collect::<Result<Vec<_>>>()?;
                mem.units.check(unit)?;
                if *to {
                    let words = addresses
                        .iter()
                        .map(|a| mem.read(a)?.integer().map(|v| v as u16))
                        .collect::<Result<Vec<_>>>()?;
                    for (i, word) in words.into_iter().enumerate() {
                        mem.units.write(unit, address as u64 + i as u64, word);
                    }
                } else {
                    for (i, a) in addresses.iter().enumerate() {
                        let value = mem.units.read(unit, address as u64 + i as u64);
                        mem.write(a, Scalar::Int(i64::from(value)))?;
                    }
                }
                return Ok(());
            }
            Self::Model(unit, cells) => {
                let image = image()?;
                let n = integer(unit)? as u16;
                if n > 255 && !(0x3e0..=0x3e3).contains(&n) {
                    return Err(format!("unit_number_range: {n}"));
                }
                let name = image
                    .model_names
                    .get(&n)
                    .ok_or_else(|| format!("module_image_unset: {n}"))?;
                let mut words = vec![0u16; 10];
                if let Some(name) = name {
                    let (status, name) = match name {
                        ModelName::Stored(s) => (0, s),
                        ModelName::Fallback((1, s)) => (1, s),
                        _ => return Err("unit_model_invalid".into()),
                    };
                    if name.is_empty() || !name.is_ascii() || name.len() > 17 {
                        return Err("unit_model_invalid".into());
                    }
                    words[0] = status;
                    for (i, &b) in name.as_bytes().iter().enumerate() {
                        words[1 + i / 2] |= u16::from(b) << (8 * (i % 2));
                    }
                } else {
                    words[0] = 0xffff;
                }
                (cells, words)
            }
            Self::Status(unit, cells, count) => {
                let image = image()?;
                let n = integer(unit)? as u16;
                let count = integer(count)? as u16;
                if n > 255 {
                    return Err(format!("unit_number_range: {n}"));
                }
                if count > 256 - n {
                    return Err(format!("unit_info_count: {count}"));
                }
                let mut words = Vec::new();
                for slot in n..n + count {
                    words.extend_from_slice(
                        image
                            .unit_status
                            .get(&slot)
                            .ok_or_else(|| format!("module_image_unset: {slot}"))?,
                    );
                }
                (cells, words)
            }
            Self::Refresh(origin, count) => {
                let image = image()?;
                let (area, start, _) = mem
                    .held_devices(origin)
                    .filter(|(area, _, _)| matches!(area.as_str(), "X" | "Y"))
                    .ok_or("refresh_device")?;
                let count = integer(count)? as u32;
                if !(1..=4096).contains(&count) {
                    return Err(format!("refresh_count: {count}"));
                }
                if start > 4096 - count {
                    return Err(format!("refresh_device_range: {start}"));
                }
                let mut writes = Vec::new();
                for i in 0..count {
                    let raw = format!("{area}{:X}", start + i);
                    let cell = Arg::parse(&raw, "Abl", area == "X")?;
                    let value = if area == "Y" {
                        mem.read(&cell)?.bit()?
                    } else {
                        *image
                            .inputs
                            .get(&raw)
                            .ok_or_else(|| format!("module_image_unset: {raw}"))?
                    };
                    writes.push((raw, cell, value));
                }
                for (raw, cell, value) in writes {
                    if area == "Y" {
                        mem.module_io.as_mut().unwrap().outputs.insert(raw, value);
                    } else {
                        mem.write(&cell, Scalar::Bool(value))?;
                    }
                }
                return Ok(());
            }
            Self::Com => {
                let image = image()?;
                let copies = image
                    .com_input_copies
                    .as_ref()
                    .ok_or("com_service_unavailable")?;
                let writes = copies
                    .iter()
                    .map(|(src, dst)| {
                        Ok((
                            Arg::parse(dst, "Abl", true)?,
                            *image
                                .inputs
                                .get(src)
                                .ok_or_else(|| format!("module_image_unset: {src}"))?,
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?;
                for (dst, value) in writes {
                    mem.write(&dst, Scalar::Bool(value))?;
                }
                return Ok(());
            }
        };
        let targets = (0..words.len() as u32)
            .map(|i| mem.resolve_word_address(&mem.block_word_arg(cells, i)?))
            .collect::<Result<Vec<_>>>()?;
        for (dest, word) in targets.iter().zip(words) {
            mem.write(dest, Scalar::Int(i64::from(word)))?;
        }
        Ok(())
    }
}
