//! Extended word and bit shifts, digit movement and byte swapping.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use crate::memory::TransferValue;
use gx3sim_ir::Instruction;

enum Source {
    Fill(TransferValue),
    Pattern(Result<Vec<TransferValue>>),
    Span(Arg),
}

enum Shift {
    Digits([Arg; 5], Arg),
    Swap(Arg),
    Span {
        source: Source,
        target: Arg,
        count: Arg,
        distance: Option<Arg>,
        width: u32,
        bits: bool,
        left: bool,
    },
}

pub(super) struct ExtendedShift(Shift);

impl ExtendedShift {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let suffix = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("shift condition".into()),
        };
        let raw = |n: usize| i.operands[n].operand.as_str();
        let typed = |n, code, writes| Arg::for_ld(raw(n), code, writes, labels);
        let mil = i.operation.as_str();
        let mnemonic = match mil {
            "MOV" => "SMOV",
            "SWAP" => "DSWAP",
            _ => mil,
        };
        if i.ld_operation != format!("{mnemonic}{suffix}") {
            return Err("shift mnemonic differs from its MIL".into());
        }
        if mil == "MOV" && types == ["A16"; 5] {
            let args = [
                typed(0, "A16", false)?,
                typed(1, "A16", false)?,
                typed(2, "A16", false)?,
                typed(3, "A16", true)?,
                typed(4, "A16", false)?,
            ];
            return Ok(Self(Shift::Digits(
                args,
                Arg::parse("SM773", "Abl", false)?,
            )));
        }
        if mil == "SWAP" && types == ["A32"] {
            return Ok(Self(Shift::Swap(typed(0, "A32", true)?)));
        }
        let Some((prefix, direction)) = mil.split_at_checked(mil.len().saturating_sub(1)) else {
            return Err("shift mnemonic".into());
        };
        let left = match direction {
            "L" => true,
            "R" => false,
            _ => return Err("shift direction".into()),
        };
        let (width, bits) = match (prefix, types) {
            ("DDSF", ["A32", "A16"])
            | ("SFTDW", ["A32", "A16", "A16"])
            | ("DWSFT", ["A32", "A32", "A16", "A16"])
            | ("ESF", ["Ar32", "A16"])
            | ("SFTE", ["Ar32", "A16", "A16"])
            | ("ESFT", ["Ar32", "Ar32", "A16", "A16"]) => (2, false),
            ("EDSF", ["Ar64", "A16"])
            | ("SFTED", ["Ar64", "A16", "A16"])
            | ("EDSFT", ["Ar64", "Ar64", "A16", "A16"]) => (4, false),
            ("WSF", ["A16", "A16", "A16", "A16"]) => (1, false),
            ("SFT", ["Aea", "Abl", "A16", "A16"]) => (1, true),
            _ => return Err("shift signature".into()),
        };
        let supplied = types.len() == 4;
        let dest = usize::from(supplied);
        let compile_span = |index: usize, writes| {
            if bits {
                let base = typed(index, "Abl", writes)?;
                base.bit_span_at(0)?;
                Ok(base)
            } else {
                Arg::word_block(raw(index), "A16", writes, labels)
            }
        };
        let unit = if bits {
            Scalar::Bool(false)
        } else {
            Scalar::Int(0)
        };
        let source = if !supplied {
            Source::Fill(TransferValue::Scalar(unit))
        } else if raw(0).starts_with("c{") {
            Source::Pattern(constant_pattern(raw(0), types[0], width, bits, labels))
        } else {
            Source::Span(compile_span(0, false)?)
        };
        Ok(Self(Shift::Span {
            source,
            target: compile_span(dest, true)?,
            count: typed(dest + 1, "A16", false)?,
            distance: (types.len() >= 3)
                .then(|| typed(types.len() - 1, "A16", false))
                .transpose()?,
            width,
            bits,
            left,
        }))
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match &self.0 {
            Shift::Digits(args, mode) => {
                let [src, top_src, length, dst, top_dst] = args
                    .each_ref()
                    .map(|arg| mem.read(arg).and_then(Scalar::integer));
                let (src, top_src, length, dst, top_dst) =
                    (src?, top_src?, length?, dst?, top_dst?);
                if !(1 <= length
                    && length <= top_src
                    && top_src <= 4
                    && length <= top_dst
                    && top_dst <= 4)
                {
                    return Err(format!(
                        "digit_move_range: 3405H: {top_src}, {length}, {top_dst}"
                    ));
                }
                let base: i64 = if mem.read(mode)?.bit()? { 16 } else { 10 };
                if base == 10 && src.max(dst) > 9999 {
                    return Err(format!("digit_move_range: 3405H: {src}, {dst}"));
                }
                let power = |exponent| base.pow(exponent as u32);
                let modulus = power(length);
                let place = power(top_dst - length);
                let digits = src / power(top_src - length) % modulus;
                mem.write(
                    &args[3],
                    Scalar::Int(dst + (digits - dst / place % modulus) * place),
                )
            }
            Shift::Swap(target) => {
                let word = mem.read(target)?.integer()?;
                let swapped = ((word & 0x00ff00ff) << 8) | ((word & 0xff00ff00) >> 8);
                mem.write(target, Scalar::Int(swapped))
            }
            Shift::Span {
                source,
                target,
                count,
                distance,
                width,
                bits,
                left,
            } => {
                let count = mem.read(count)?.integer()? as u32;
                let distance = match distance {
                    Some(distance) => mem.read(distance)?.integer()? as u32,
                    None => 1,
                };
                if !matches!(source, Source::Fill(_)) && distance > count {
                    return Err(format!("shift_block_range: 3405H: {count}, {distance}"));
                }
                let distance = distance.min(count);
                if distance == 0 {
                    return Ok(());
                }
                let span = |base: &Arg, length| {
                    (0..length)
                        .map(|offset| {
                            if *bits {
                                base.bit_span_at(offset)
                            } else {
                                mem.block_word_arg(base, offset)
                            }
                        })
                        .collect::<Result<Vec<_>>>()
                };
                let targets = span(target, width * count)?;
                let moved = (width * distance) as usize;
                let fill = match source {
                    Source::Fill(value) => vec![value.clone(); moved],
                    Source::Pattern(pattern) => pattern
                        .as_ref()
                        .map_err(Clone::clone)?
                        .iter()
                        .cycle()
                        .take(moved)
                        .cloned()
                        .collect(),
                    Source::Span(base) => {
                        let source = span(base, width * distance)?;
                        if *bits {
                            mem.validate_disjoint_bits(base, distance, target, count)?;
                        } else {
                            mem.validate_disjoint_words(&source, &targets)?;
                        }
                        source
                            .iter()
                            .map(|arg| mem.read_transfer(arg))
                            .collect::<Result<Vec<_>>>()?
                    }
                };
                let kept = if *left {
                    &targets[..targets.len() - moved]
                } else {
                    &targets[moved..]
                };
                let data = kept
                    .iter()
                    .map(|arg| mem.read_transfer(arg))
                    .collect::<Result<Vec<_>>>()?;
                let values = if *left {
                    fill.into_iter().chain(data)
                } else {
                    data.into_iter().chain(fill)
                };
                for (target, value) in targets.iter().zip(values) {
                    mem.write_transfer(target, value)?;
                }
                Ok(())
            }
        }
    }
}

fn constant_pattern(
    raw: &str,
    code: &str,
    width: u32,
    bits: bool,
    labels: &LabelShapes,
) -> Result<Vec<TransferValue>> {
    let mem = Memory::default();
    let code = if bits { "A16" } else { code };
    let operand = super::numeric_operand::NumericOperand::compile(raw, code, false, labels)?;
    let value = operand.value(&mem)?;
    if bits {
        if value != 0.0 && value != 1.0 {
            return Err(format!("shift_bit_constant: 3405H: {value}"));
        }
        return Ok(vec![TransferValue::Scalar(Scalar::Bool(value == 1.0))]);
    }
    let pattern = match code {
        "Ar64" => value.to_bits(),
        "Ar32" => u64::from((value as f32).to_bits()),
        _ => value as u64,
    };
    Ok((0..width)
        .map(|i| TransferValue::Scalar(Scalar::Int(((pattern >> (16 * i)) & 0xffff) as i64)))
        .collect())
}
