//! DECO selects one bit and ENCO returns the highest selected bit.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

enum Span {
    Bits(Arg),
    Words(Arg),
}

pub(super) struct Encoding {
    scalar: Arg,
    group: Span,
    count: Arg,
    decode: bool,
}

impl Encoding {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let decode = i.operation == "DECO";
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("encoding condition".into()),
        };
        if !matches!(i.operation.as_str(), "DECO" | "ENCO")
            || types != ["Aea", "Aea", "A16"]
            || i.ld_operation != format!("{}{pulse}", i.operation)
        {
            return Err("encoding signature".into());
        }
        let scalar = usize::from(!decode);
        let group = &i.operands[usize::from(decode)].operand;
        let span = if let Some(bit) = Arg::for_ld(group, "Abl", decode, labels)
            .ok()
            .filter(|arg| arg.bit_span_at(0).is_ok())
        {
            Span::Bits(bit)
        } else {
            Span::Words(Arg::word_block(group, "A16", decode, labels)?)
        };
        Ok(Self {
            scalar: Arg::for_ld(&i.operands[scalar].operand, "A16", !decode, labels)?,
            group: span,
            count: Arg::for_ld(&i.operands[2].operand, "A16", false, labels)?,
            decode,
        })
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let n = mem.read(&self.count)?.integer()? as u32;
        if n > 8 {
            return Err(format!("decode_count_range: {n}"));
        }
        if n == 0 {
            return Ok(());
        }
        let count = 1_u32 << n;
        match &self.group {
            Span::Bits(base) => {
                if self.decode {
                    let index = mem.read(&self.scalar)?.integer()? as u32 % count;
                    base.bit_span_at(count - 1)?;
                    for position in 0..count {
                        let target = base.bit_span_at(position)?;
                        mem.write(&target, Scalar::Bool(position == index))?;
                    }
                } else {
                    let mut result = None;
                    for position in 0..count {
                        let arg = base.bit_span_at(position)?;
                        if mem.read(&arg)?.bit()? {
                            result = Some(position);
                        }
                    }
                    let result = result.ok_or("encode_all_zero")?;
                    mem.write(&self.scalar, Scalar::Int(i64::from(result)))?;
                }
            }
            Span::Words(base) => {
                let words = count.div_ceil(16);
                mem.validate_word_block(base, words)?;
                let args = (0..words)
                    .map(|offset| mem.block_word_arg(base, offset))
                    .collect::<Result<Vec<_>>>()?;
                if self.decode {
                    let index = mem.read(&self.scalar)?.integer()? as u32 % count;
                    for (offset, target) in (0..words).zip(&args) {
                        let mut value = if offset == index / 16 {
                            1 << (index % 16)
                        } else {
                            0
                        };
                        if count < 16 {
                            value |= mem.read(target)?.integer()? & !((1 << count) - 1);
                        }
                        mem.write(target, Scalar::Int(value))?;
                    }
                } else {
                    let mut result = None;
                    for (offset, target) in (0..words).zip(&args) {
                        let mut value = mem.read(target)?.integer()? as u16;
                        if count < 16 {
                            value &= (1 << count) - 1;
                        }
                        if value != 0 {
                            result = Some(offset * 16 + (15 - value.leading_zeros()));
                        }
                    }
                    let result = result.ok_or("encode_all_zero")?;
                    mem.write(&self.scalar, Scalar::Int(i64::from(result)))?;
                }
            }
        }
        Ok(())
    }
}
