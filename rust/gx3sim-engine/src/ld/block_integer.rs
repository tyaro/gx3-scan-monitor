//! Direct word-device block operations from the converted R08PCPU project.
use super::{Arg, Compare, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

enum Source {
    Constant(Arg),
    Area(Area),
}
struct Area {
    family: String,
    first: u32,
    base: Arg,
}
impl Area {
    fn compile(raw: &str, code: &str, target: bool, labels: &LabelShapes) -> Result<Self> {
        let split = raw
            .find(|c: char| c.is_ascii_digit())
            .ok_or("block_unresolved")?;
        let (family, address) = raw.split_at(split);
        if !matches!(family, "D" | "R" | "ZR") {
            return Err(format!("block_unresolved: {raw}"));
        }
        let first = address.parse().map_err(|_| "block_unresolved")?;
        Ok(Self {
            family: family.into(),
            first,
            base: Arg::for_ld(raw, code, target, labels)?,
        })
    }
    fn validate(&self, words: u32) -> Result<()> {
        self.first
            .checked_add(words - 1)
            .ok_or("word address overflow")?;
        Ok(())
    }
    /// R and ZR are the same memory, so compare the cells. The same first cell is allowed.
    fn overlaps(&self, other: &Self, words: u32, mem: &Memory) -> Result<bool> {
        let (area, first) = mem.device_cell(&self.family, self.first, words)?;
        let (other, start) = mem.device_cell(&other.family, other.first, words)?;
        Ok(area == other && first != start && first.abs_diff(start) < words)
    }
}
impl Source {
    fn compile(raw: &str, code: &str, constant: bool, labels: &LabelShapes) -> Result<Self> {
        if constant && raw.starts_with("c{") {
            Ok(Self::Constant(Arg::for_ld(raw, code, false, labels)?))
        } else {
            Ok(Self::Area(Area::compile(raw, code, false, labels)?))
        }
    }
    fn validate(&self, words: u32) -> Result<()> {
        if let Self::Area(area) = self {
            area.validate(words)?
        }
        Ok(())
    }
    fn read(&self, mem: &Memory, offset: u32) -> Result<i64> {
        match self {
            Self::Area(area) => mem.read(&area.base.word_at(offset)?)?.integer(),
            Self::Constant(arg) => mem.read(arg)?.integer(),
        }
    }
}
enum Operation {
    Compare(Compare),
    Add,
    Subtract,
    And,
    Or,
    Xor,
    Xnr,
}
enum Dest {
    Words(Area),
    Bits(String, u32, Arg),
}
pub(super) struct Block {
    left: Source,
    right: Source,
    dest: Dest,
    op: Operation,
    stride: u32,
    count: Arg,
}
impl Block {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("block condition".into()),
        };
        let raw = |n: usize| i.operands[n].operand.as_str();
        let [t1, t2, t3, "A16"] = types else {
            return Err("block signature".into());
        };
        if t1 != t2 {
            return Err("block signature".into());
        }
        let double = t1.starts_with("A32");
        let prefix = if double { "DBK" } else { "BK" };
        let sign = if t1.ends_with('u') { "_U" } else { "" };
        let mil = i.operation.as_str();
        let comparison = mil.starts_with("BKCMP_") || mil.starts_with("DBKCMP_");
        let (op, dest, expected) = if comparison {
            if !matches!(*t1, "A16s" | "A16u" | "A32s" | "A32u") || *t3 != "Abl" {
                return Err("block comparison widths".into());
            }
            let (mil_prefix, relation) = mil.split_once('_').ok_or("block comparison")?;
            if mil_prefix != format!("{prefix}CMP") {
                return Err("block comparison width".into());
            }
            let (cmp, symbol) = match relation {
                "EQ" => (Compare::Eq, "="),
                "NE" => (Compare::Ne, "<>"),
                "LT" => (Compare::Gt, ">"),
                "GE" => (Compare::Le, "<="),
                "GT" => (Compare::Lt, "<"),
                "LE" => (Compare::Ge, ">="),
                _ => return Err("block relation".into()),
            };
            let result = raw(2);
            let family = result
                .get(..1)
                .filter(|a| matches!(*a, "M" | "L"))
                .ok_or("bit_block_unresolved")?;
            let base = result[1..].parse().map_err(|_| "bit_block_unresolved")?;
            Arg::parse(result, "Abl", true)?;
            (
                Operation::Compare(cmp),
                Dest::Bits(family.into(), base, Arg::parse("SM704", "Abl", true)?),
                format!("{prefix}CMP{symbol}{pulse}{sign}"),
            )
        } else {
            if t1 != t3 {
                return Err("block width".into());
            }
            let (op, name) = match mil {
                "AddOpe" | "SubOpe" if matches!(*t1, "A16s" | "A16u" | "A32s" | "A32u") => {
                    if mil == "AddOpe" {
                        (Operation::Add, format!("{prefix}+{pulse}{sign}"))
                    } else {
                        (Operation::Subtract, format!("{prefix}-{pulse}{sign}"))
                    }
                }
                "BKAND" | "BKOR" | "BKXOR" | "BKXNR" if *t1 == "A16" => (
                    match mil {
                        "BKAND" => Operation::And,
                        "BKOR" => Operation::Or,
                        "BKXOR" => Operation::Xor,
                        _ => Operation::Xnr,
                    },
                    format!("{mil}{pulse}"),
                ),
                _ => return Err("block operation".into()),
            };
            (
                op,
                Dest::Words(Area::compile(raw(2), t3, true, labels)?),
                name,
            )
        };
        if i.ld_operation != expected {
            return Err("unregistered block form".into());
        }
        Ok(Self {
            left: Source::compile(raw(0), t1, comparison, labels)?,
            right: Source::compile(raw(1), t2, !comparison, labels)?,
            dest,
            op,
            stride: if double { 2 } else { 1 },
            count: Arg::for_ld(raw(3), "A16", false, labels)?,
        })
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let count = mem.read(&self.count)?.integer()? as u32;
        if count == 0 {
            return Ok(());
        }
        let words = count * self.stride;
        self.left.validate(words)?;
        self.right.validate(words)?;
        match &self.dest {
            Dest::Words(out) => {
                out.validate(words)?;
                for input in [&self.left, &self.right] {
                    if let Source::Area(src) = input {
                        if out.overlaps(src, words, mem)? {
                            return Err(format!(
                                "block_overlap: 2821H: {}{} / {}{}",
                                src.family, src.first, out.family, out.first
                            ));
                        }
                    }
                }
            }
            Dest::Bits(_, start, _) => {
                start.checked_add(count - 1).ok_or("bit_block_unresolved")?;
            }
        }
        let values = (0..count)
            .map(|i| {
                let a = self.left.read(mem, i * self.stride)?;
                let b = self.right.read(mem, i * self.stride)?;
                Ok(match self.op {
                    Operation::Compare(cmp) => Scalar::Bool(cmp.apply(a, b)),
                    Operation::Add => Scalar::Int(a + b),
                    Operation::Subtract => Scalar::Int(a - b),
                    Operation::And => Scalar::Int(a & b),
                    Operation::Or => Scalar::Int(a | b),
                    Operation::Xor => Scalar::Int(a ^ b),
                    Operation::Xnr => Scalar::Int(!(a ^ b)),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut all = true;
        for (i, value) in (0..count).zip(values) {
            let target = match &self.dest {
                Dest::Words(area) => area.base.word_at(i * self.stride)?,
                Dest::Bits(family, start, _) => {
                    all &= value.bit()?;
                    Arg::parse(&format!("{family}{}", start + i), "Abl", true)?
                }
            };
            mem.write(&target, value)?;
        }
        if let Dest::Bits(_, _, flag) = &self.dest {
            mem.write(flag, Scalar::Bool(all))?
        }
        Ok(())
    }
}
