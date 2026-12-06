//! Packed decimal arithmetic and digit transfer for the observed LD forms.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

enum BlockKind {
    Encode,
    Decode,
    Distribute,
    Unite,
}

enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
}

enum Output {
    Scalar(Arg),
    Words(Arg),
    Digits(Arg),
}

enum Operation {
    Arithmetic {
        operation: Arithmetic,
        left: Arg,
        right: Arg,
        target: Output,
        width: u32,
    },
    Block {
        operation: BlockKind,
        source: Arg,
        target: Arg,
        count: Arg,
    },
}

pub(super) struct Bcd(Operation);

impl Bcd {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let suffix = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("BCD condition".into()),
        };
        let mil = i.operation.as_str();
        let raw = |n: usize| i.operands[n].operand.as_str();
        let typed = |n: usize, code, writes| Arg::for_ld(raw(n), code, writes, labels);
        let block = |n: usize, writes| Arg::word_block(raw(n), "A16", writes, labels);
        let registered = |base| i.ld_operation == format!("{base}{suffix}");
        if let Some(operation) = match mil {
            "BKBCD" => Some(BlockKind::Encode),
            "BKBIN" => Some(BlockKind::Decode),
            "DIS" => Some(BlockKind::Distribute),
            "UNI" => Some(BlockKind::Unite),
            _ => None,
        } {
            if !registered(mil) || types != ["A16", "A16", "A16"] {
                return Err("BCD block signature".into());
            }
            return Ok(Self(Operation::Block {
                source: if matches!(operation, BlockKind::Distribute) {
                    typed(0, "A16", false)?
                } else {
                    block(0, false)?
                },
                target: if matches!(operation, BlockKind::Unite) {
                    typed(1, "A16", true)?
                } else {
                    block(1, true)?
                },
                count: typed(2, "A16", false)?,
                operation,
            }));
        }

        let (operation, symbol) = match mil {
            "AddOpe" => (Arithmetic::Add, "+"),
            "SubOpe" => (Arithmetic::Subtract, "-"),
            "MulOpe" => (Arithmetic::Multiply, "*"),
            "DivOpe" => (Arithmetic::Divide, "/"),
            _ => return Err("BCD operation".into()),
        };
        let kind = *types.first().ok_or("missing BCD operand")?;
        let (prefix, width) = match kind {
            "A16" => ("B", 16),
            "A32" => ("DB", 32),
            _ => return Err("BCD operand width".into()),
        };
        let paired = matches!(operation, Arithmetic::Divide)
            || width == 32 && matches!(operation, Arithmetic::Multiply);
        let expected_output = match operation {
            Arithmetic::Add | Arithmetic::Subtract => kind,
            Arithmetic::Multiply if width == 16 => "A32",
            _ if width == 16 => "A16a",
            _ => "A32a",
        };
        let dest = match types {
            [src, dst]
                if matches!(operation, Arithmetic::Add | Arithmetic::Subtract)
                    && *src == kind
                    && *dst == kind =>
            {
                1
            }
            [left, right, dst] if *left == kind && *right == kind && *dst == expected_output => 2,
            _ => return Err("BCD arithmetic signature".into()),
        };
        if !registered(&format!("{prefix}{symbol}")) {
            return Err("BCD mnemonic differs from its MIL".into());
        }
        let target = if paired {
            let assigned = typed(dest, "A32", true)?;
            if assigned.is_digit_group() {
                Output::Digits(assigned)
            } else {
                Output::Words(block(dest, true)?)
            }
        } else {
            Output::Scalar(typed(dest, types[dest], true)?)
        };
        Ok(Self(Operation::Arithmetic {
            operation,
            left: typed(if dest == 1 { 1 } else { 0 }, kind, false)?,
            right: typed(if dest == 1 { 0 } else { 1 }, kind, false)?,
            target,
            width,
        }))
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match &self.0 {
            Operation::Arithmetic {
                operation,
                left,
                right,
                target,
                width,
            } => {
                let error = "cpu_bcd_operand_invalid";
                let a = decode(mem.read(left)?.integer()? as u64, error)?;
                let b = decode(mem.read(right)?.integer()? as u64, error)?;
                let modulus = 10_u64.pow(width / 4);
                let result = match operation {
                    Arithmetic::Add => pack((a + b) % modulus),
                    Arithmetic::Subtract => pack((a + modulus - b) % modulus),
                    Arithmetic::Multiply => pack(a * b),
                    Arithmetic::Divide => {
                        if b == 0 {
                            return Err("division_by_zero: BCD division".into());
                        }
                        pack(a / b) | (pack(a % b) << width)
                    }
                };
                match target {
                    Output::Scalar(arg) => mem.write(arg, Scalar::Int(result as i64)),
                    Output::Digits(arg) => mem.write(arg, Scalar::Int(i64::from(result as u32))),
                    Output::Words(base) => {
                        let cells = cells(mem, base, width / 8)?;
                        for (index, cell) in cells.iter().enumerate() {
                            mem.write(
                                cell,
                                Scalar::Int(((result >> (index * 16)) & 0xffff) as i64),
                            )?;
                        }
                        Ok(())
                    }
                }
            }
            Operation::Block {
                operation,
                source,
                target,
                count,
            } => {
                let count = mem.read(count)?.integer()? as u32;
                if count == 0 {
                    return Ok(());
                }
                if matches!(operation, BlockKind::Distribute | BlockKind::Unite) && count > 4 {
                    return Err(format!("cpu_bcd_conversion_range: {count}"));
                }
                let words = |cells: &[Arg]| {
                    cells
                        .iter()
                        .map(|cell| mem.read(cell)?.integer())
                        .collect::<Result<Vec<_>>>()
                };
                let converted = match operation {
                    BlockKind::Distribute => {
                        let word = mem.read(source)?.integer()?;
                        (0..count).map(|i| (word >> (4 * i)) & 0xf).collect()
                    }
                    BlockKind::Unite => {
                        let data = words(&cells(mem, source, count)?)?;
                        let value = data
                            .into_iter()
                            .enumerate()
                            .fold(0, |acc, (i, value)| acc | ((value & 0xf) << (4 * i)));
                        return mem.write(target, Scalar::Int(value));
                    }
                    BlockKind::Encode | BlockKind::Decode => {
                        let src = cells(mem, source, count)?;
                        let dst = cells(mem, target, count)?;
                        mem.validate_disjoint_words(&src, &dst)?;
                        let error = "cpu_bcd_conversion_range";
                        words(&src)?
                            .into_iter()
                            .map(|value| {
                                if matches!(operation, BlockKind::Decode) {
                                    decode(value as u64, error).map(|n| n as i64)
                                } else if value > 9999 {
                                    Err(format!("{error}: {value}"))
                                } else {
                                    Ok(pack(value as u64) as i64)
                                }
                            })
                            .collect::<Result<Vec<_>>>()?
                    }
                };
                for (cell, value) in cells(mem, target, count)?.iter().zip(converted) {
                    mem.write(cell, Scalar::Int(value))?;
                }
                Ok(())
            }
        }
    }
}

fn cells(mem: &Memory, base: &Arg, count: u32) -> Result<Vec<Arg>> {
    mem.validate_word_block(base, count)?;
    (0..count)
        .map(|offset| mem.block_word_arg(base, offset))
        .collect()
}

pub(super) fn decode(mut packed: u64, error: &str) -> Result<u64> {
    let original = packed;
    let mut value = 0;
    let mut place = 1;
    while packed != 0 {
        let digit = packed & 0xf;
        if digit > 9 {
            return Err(format!("{error}: {original:X}H"));
        }
        value += digit * place;
        packed >>= 4;
        place *= 10;
    }
    Ok(value)
}

pub(super) fn pack(mut value: u64) -> u64 {
    let mut packed = 0;
    let mut shift = 0;
    while value != 0 {
        packed |= (value % 10) << shift;
        value /= 10;
        shift += 4;
    }
    packed
}
