//! CPU dead bands, range reductions, bit rotations and byte packing.
use super::{Arg, Code, LabelShapes, Memory, Op, Result, Scalar};
use gx3sim_ir::Instruction;

enum Kind {
    Band,
    Zone,
    Limit,
    Mean,
    Sum,
    BitCount,
    Rotate,
    Unpack,
    Pack,
}
pub(super) struct Range {
    kind: Kind,
    args: Vec<Arg>,
    legacy_reduction: bool,
    double: bool,
    left: bool,
    with_carry: bool,
    carry: Option<Arg>,
}
pub(super) fn compile(
    i: &Instruction,
    types: &[&str],
    labels: &LabelShapes,
) -> Result<Option<(Op, &'static str, &'static str, bool)>> {
    use Kind::*;
    let (ld, mil, condition) = (
        i.ld_operation.as_str(),
        i.operation.as_str(),
        i.condition.as_str(),
    );
    let Some((kind, model, version)) = (include!("range_forms.in")) else {
        return Ok(None);
    };
    let target = match kind {
        Band | Zone | Limit => 3,
        Rotate => 0,
        _ => 1,
    };
    let args = i
        .operands
        .iter()
        .enumerate()
        .map(|(n, o)| {
            let area =
                matches!(kind, Mean | Sum) && n == 0 || matches!(kind, Unpack | Pack) && n <= 1;
            if area {
                if types[n].starts_with("A32")
                    && !o
                        .operand
                        .strip_prefix('D')
                        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                {
                    return Err(format!("block_unresolved: {}", o.operand));
                }
                Arg::word_block(&o.operand, types[n], n == target, labels)
            } else {
                Arg::for_ld(&o.operand, types[n], n == target, labels)
            }
        })
        .collect::<Result<Vec<_>>>()?;
    let carry = matches!(kind, Rotate)
        .then(|| Arg::parse("SM700", "Abl", true))
        .transpose()?;
    let pulse = condition == "p";
    Ok(Some((
        Op::CpuRange(
            Box::new(Range {
                kind,
                args,
                legacy_reduction: matches!(model, "word_sum" | "word_mean"),
                double: types[0].starts_with("A32"),
                left: mil.ends_with('L'),
                with_carry: mil.trim_start_matches('D').starts_with("RC"),
                carry,
            }),
            pulse,
        ),
        model,
        version,
        pulse,
    )))
}
impl Range {
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        use Kind::*;
        let a = &self.args;
        let read = |n: usize| mem.read(&a[n])?.integer();
        match self.kind {
            Band | Zone | Limit => {
                let input = read(2)?;
                let value = if matches!(self.kind, Zone) {
                    if input == 0 {
                        0
                    } else {
                        input + read(usize::from(input > 0))?
                    }
                } else {
                    let (low, high) = (read(0)?, read(1)?);
                    if low > high {
                        return Err(format!(
                            "{}_bounds_inverted: {low} > {high}",
                            if matches!(self.kind, Band) {
                                "band"
                            } else {
                                "limit"
                            }
                        ));
                    }
                    let clipped = input.clamp(low, high);
                    if matches!(self.kind, Band) {
                        input - clipped
                    } else {
                        clipped
                    }
                };
                mem.write(&a[3], Scalar::Int(value))
            }
            Mean | Sum => {
                let count = read(2)? as u32;
                if count == 0 {
                    if self.legacy_reduction {
                        return Err("block_count_zero: 0".into());
                    }
                    if matches!(self.kind, Mean) {
                        return Ok(());
                    }
                }
                let stride = if self.double { 2 } else { 1 };
                mem.validate_word_block(&a[0], count * stride)?;
                let mut total = 0;
                for i in 0..count {
                    let mut arg = mem.block_word_arg(&a[0], i * stride)?;
                    arg.code = a[0].code;
                    total += mem.read(&arg)?.integer()?;
                }
                if matches!(self.kind, Mean) {
                    if self.legacy_reduction && total < 0 && total % i64::from(count) != 0 {
                        return Err(format!("mean_negative_fraction: {total}/{count}"));
                    }
                    total /= i64::from(count);
                }
                mem.write(&a[1], Scalar::Int(total))
            }
            BitCount => mem.write(
                &a[1],
                Scalar::Int(i64::from((read(0)? as u32).count_ones())),
            ),
            Rotate => {
                let mut value = read(0)? as u64;
                let width = a[0].rotation_width(if self.double { 32 } else { 16 });
                let shift = (read(1)? as u32) % width;
                if shift == 0 {
                    return Ok(());
                }
                let carry = self.carry.as_ref().unwrap();
                let carry_out =
                    value & (1 << if self.left { width - shift } else { shift - 1 }) != 0;
                let mask = (1u64 << width) - 1;
                let ring = if self.with_carry {
                    value |= u64::from(mem.read(carry)?.bit()?) << width;
                    width + 1
                } else {
                    width
                };
                value = if self.left {
                    (value << shift) | (value >> (ring - shift))
                } else {
                    (value >> shift) | (value << (ring - shift))
                };
                mem.write(&a[0], Scalar::Int((value & mask) as i64))?;
                mem.write(carry, Scalar::Bool(carry_out))
            }
            Unpack | Pack => {
                let count = read(2)? as u32;
                if count == 0 {
                    return Ok(());
                }
                let packed = count.div_ceil(2);
                let unpack = matches!(self.kind, Unpack);
                let (ns, nd) = if unpack {
                    (packed, count)
                } else {
                    (count, packed)
                };
                mem.validate_word_block(&a[0], ns)?;
                mem.validate_word_block(&a[1], nd)?;
                let source = (0..ns)
                    .map(|i| mem.read(&mem.block_word_arg(&a[0], i)?)?.integer())
                    .collect::<Result<Vec<_>>>()?;
                for i in 0..nd {
                    let index = i as usize;
                    let value = if unpack {
                        (source[index / 2] >> (8 * (index % 2))) & 255
                    } else {
                        (source[2 * index] & 255)
                            | ((source.get(2 * index + 1).copied().unwrap_or(0) & 255) << 8)
                    };
                    let mut dest = mem.block_word_arg(&a[1], i)?;
                    dest.code = Code::Word;
                    mem.write(&dest, Scalar::Int(value))?;
                }
                Ok(())
            }
        }
    }
}
