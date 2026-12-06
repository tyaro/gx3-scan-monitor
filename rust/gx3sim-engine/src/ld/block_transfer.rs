//! Contiguous bit/word transfers and shifts from the saved R08PCPU probes.
use super::{Arg, Code, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

enum Operation {
    Reset,
    Move(Arg),
    BitMove {
        source: Arg,
        source_cells: Option<Vec<Arg>>,
        target_cells: Option<Vec<Arg>>,
    },
    Fill(Arg),
    Exchange(Arg),
    Shift {
        left: bool,
        distance: Option<Arg>,
        carry: Option<Arg>,
    },
}
pub(super) struct Transfer {
    op: Operation,
    target: Arg,
    count: Arg,
    bits: bool,
    stride: u32,
    long: bool,
}
impl Transfer {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let mil = i.operation.as_str();
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("block condition".into()),
        };
        let mnemonic = i.ld_operation.strip_suffix(pulse).ok_or("block pulse")?;
        let long = matches!(mnemonic, "BMOVL" | "FMOVL" | "DFMOVL");
        let bits = types.first() == Some(&"Abl");
        let arg = |n: usize, write| Arg::for_ld(&i.operands[n].operand, types[n], write, labels);
        let span = |n: usize, write| -> Result<Arg> {
            if bits {
                let b = arg(n, write)?;
                b.bit_span_at(0)?;
                Ok(b)
            } else {
                if types[n] == "A32"
                    && !i.operands[n]
                        .operand
                        .strip_prefix('D')
                        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                {
                    return Err("block_unresolved: expected a DWORD device span".into());
                }
                Arg::word_block(&i.operands[n].operand, "A16", write, labels)
            }
        };
        let (op, target, count) = match (mnemonic, mil, types) {
            ("BKRST", "BKRST", ["Abl", "A16"]) => (Operation::Reset, 0, 1),
            ("BXCH", "BXCH", ["A16", "A16", "A16"]) => (Operation::Exchange(span(0, true)?), 1, 2),
            ("DFMOV", "DFMOV", ["A32", "A32", "A16"])
            | ("DFMOVL", "DFMOV", ["A32", "A32", "A32"])
            | ("FMOVL", "FMOV", ["A16", "A16", "A32"]) => (Operation::Fill(arg(0, false)?), 1, 2),
            ("BMOVL", "BMOV", ["A16", "A16", "A32"]) => (Operation::Move(span(0, false)?), 1, 2),
            ("BLKMOVB", "BLKMOV", ["Abl", "Abl", "A16"]) => {
                let source = arg(0, false)?;
                let target = arg(1, true)?;
                let bound = |base: &Arg| -> Result<_> {
                    let cells = base.declared_bit_cells(labels)?;
                    if cells.is_none() {
                        base.bit_span_at(0)?;
                    }
                    if let Ok(count) = Arg::constant_word(&i.operands[2].operand) {
                        if cells.as_ref().is_some_and(|v| count as usize > v.len()) {
                            return Err("bit_block_unresolved".into());
                        }
                    }
                    Ok(cells)
                };
                let source_cells = bound(&source)?;
                let target_cells = bound(&target)?;
                return Ok(Self {
                    op: Operation::BitMove {
                        source,
                        source_cells,
                        target_cells,
                    },
                    target,
                    count: arg(2, false)?,
                    bits: true,
                    stride: 1,
                    long: false,
                });
            }
            (_, op, types)
                if mnemonic == op
                    && matches!(
                        (op, types),
                        ("BSFL" | "BSFR", ["Abl", "A16"])
                            | ("SFTBL" | "SFTBR", ["Abl", "A16", "A16"])
                            | ("DSFR" | "DSFL", ["A16", "A16"])
                            | ("SFTWR" | "SFTWL", ["A16", "A16", "A16"])
                    ) =>
            {
                (
                    Operation::Shift {
                        left: mil.ends_with('L'),
                        distance: (types.len() == 3).then(|| arg(2, false)).transpose()?,
                        carry: bits.then(|| Arg::parse("SM700", "Abl", true)).transpose()?,
                    },
                    0,
                    1,
                )
            }
            _ => return Err("unsupported block transfer signature".into()),
        };
        Ok(Self {
            op,
            target: span(target, true)?,
            count: arg(count, false)?,
            bits,
            stride: if types[target] == "A32" { 2 } else { 1 },
            long,
        })
    }
    fn cells(&self, mem: &Memory, base: &Arg, count: u32) -> Result<Vec<Arg>> {
        if !self.bits {
            mem.validate_word_block(base, count * self.stride)?
        }
        (0..count)
            .map(|i| {
                if self.bits {
                    base.bit_span_at(i)
                } else {
                    let mut cell = mem.block_word_arg(base, i * self.stride)?;
                    if self.stride == 2 {
                        cell.code = Code::Double
                    }
                    Ok(cell)
                }
            })
            .collect()
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let count = mem.read(&self.count)?.integer()? as u32;
        if count == 0 {
            return Ok(());
        }
        if self.long && count > (1 << 20) / self.stride {
            return Err(format!(
                "transfer_span_unresolved: {}",
                u64::from(count) * u64::from(self.stride)
            ));
        }
        let read = |cells: &[Arg]| {
            cells
                .iter()
                .map(|cell| mem.read(cell))
                .collect::<Result<Vec<_>>>()
        };
        let zero = if self.bits {
            Scalar::Bool(false)
        } else {
            Scalar::Int(0)
        };
        let distance = if let Operation::Shift {
            distance: Some(arg),
            ..
        } = &self.op
        {
            let d = mem.read(arg)?.integer()? as u32;
            if self.bits && count > 64 {
                return Err(format!("shift_block_range: 3405H: {count}"));
            }
            if self.bits {
                d % count
            } else {
                d.min(count)
            }
        } else {
            1
        };
        if distance == 0 {
            return Ok(());
        }
        if let Operation::BitMove {
            source,
            source_cells,
            target_cells,
        } = &self.op
        {
            let cells = |base: &Arg, declared: &Option<Vec<Arg>>| -> Result<Vec<Arg>> {
                match declared {
                    Some(v) => v
                        .get(..count as usize)
                        .map(|slice| slice.to_vec())
                        .ok_or_else(|| "bit_block_unresolved".into()),
                    None => self.cells(mem, base, count),
                }
            };
            let targets = cells(&self.target, target_cells)?;
            let values = read(&cells(source, source_cells)?)?;
            for (target, value) in targets.iter().zip(values) {
                mem.write(target, value)?;
            }
            return Ok(());
        }
        let targets = self.cells(mem, &self.target, count)?;
        let values = match &self.op {
            Operation::BitMove { .. } => unreachable!(),
            Operation::Reset => vec![zero; targets.len()],
            Operation::Fill(source) => vec![mem.read(source)?; targets.len()],
            Operation::Move(source) => read(&self.cells(mem, source, count)?)?,
            Operation::Exchange(source) => {
                let source = self.cells(mem, source, count)?;
                mem.validate_disjoint_words(&source, &targets)?;
                let values = read(&source)?;
                let original = read(&targets)?;
                for (arg, value) in source.iter().zip(original) {
                    mem.write(arg, value)?
                }
                values
            }
            Operation::Shift { left, carry, .. } => {
                let n = distance as usize;
                let size = targets.len();
                let kept = if *left {
                    &targets[..size - n]
                } else {
                    &targets[n..]
                };
                let mut data = read(kept)?;
                if let Some(carry) = carry {
                    let old = mem.read(&targets[if *left { size - n } else { n - 1 }])?;
                    mem.write(carry, old)?;
                }
                if *left {
                    let mut out = vec![zero; n];
                    out.extend(data);
                    out
                } else {
                    data.resize(size, zero);
                    data
                }
            }
        };
        for (arg, value) in targets.iter().zip(values) {
            mem.write(arg, value)?
        }
        Ok(())
    }
}
