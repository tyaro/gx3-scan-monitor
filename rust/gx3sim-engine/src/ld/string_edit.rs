//! Read and edit NUL-terminated byte strings in packed word devices.
use super::comparison_contact::{StringSource, MAX_STRING};
use super::text_conversion::write_words;
use super::{Arg, Code, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

enum Operation {
    Move,
    Append,
    Length,
    Left(Arg),
    Right(Arg),
    Middle(Arg, bool),
    Find(StringSource, Arg),
    Delete(Arg, Arg),
    Insert(Arg),
}

pub(super) struct StringEdit {
    source: StringSource,
    target: Arg,
    operation: Operation,
}

impl StringEdit {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("string edit condition".into()),
        };
        let raw = |n: usize| i.operands[n].operand.as_str();
        let block = |n, write| Arg::word_block(raw(n), "A16", write, labels);
        let number = |n| Arg::for_ld(raw(n), "A16s", false, labels);
        let (mnemonic, operation, target, scalar) = match (i.operation.as_str(), types) {
            ("MOV", ["Ass", "Ass"]) => ("$MOV", Operation::Move, 1, false),
            ("AddOpe", ["Ass", "Ass"]) => ("$+", Operation::Append, 1, false),
            ("LEN", ["Ass", "A16"]) => ("LEN", Operation::Length, 1, true),
            ("LEFT", ["Ass", "Ass", "A16"]) => ("LEFT", Operation::Left(number(2)?), 1, false),
            ("RIGHT", ["Ass", "Ass", "A16"]) => ("RIGHT", Operation::Right(number(2)?), 1, false),
            ("MIDR", ["Ass", "Ass", "A16a"]) => {
                ("MIDR", Operation::Middle(block(2, false)?, true), 1, false)
            }
            ("MIDW", ["Ass", "Ass", "A16a"]) => {
                ("MIDW", Operation::Middle(block(2, false)?, false), 1, false)
            }
            ("INSTR", ["Ass", "Ass", "A16", "A16"]) => (
                "INSTR",
                Operation::Find(StringSource::compile(raw(1), labels), number(3)?),
                2,
                true,
            ),
            ("STRDEL", ["Ass", "A16", "A16"]) => (
                "STRDEL",
                Operation::Delete(number(1)?, number(2)?),
                0,
                false,
            ),
            ("STRINS", ["Ass", "Ass", "A16"]) => (
                "STRINS",
                Operation::Insert(Arg::for_ld(raw(2), "A16", false, labels)?),
                1,
                false,
            ),
            _ => return Err("string edit signature".into()),
        };
        if i.ld_operation != format!("{mnemonic}{pulse}") {
            return Err("string edit mnemonic differs from its MIL".into());
        }
        let target = if scalar {
            Arg::for_ld(raw(target), "A16", true, labels)?
        } else {
            block(target, true)?
        };
        Ok(Self {
            source: StringSource::compile(raw(0), labels),
            target,
            operation,
        })
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let input = self.source.read(mem, None)?;
        let length = input.len();
        let mut occupied = 0;
        let target_data = || StringSource::Words(Ok(self.target.clone())).read(mem, None);
        let number = |arg: &Arg| mem.read(arg)?.integer();
        let mut result = match &self.operation {
            Operation::Length => return mem.write(&self.target, Scalar::Int(length as i64)),
            Operation::Find(haystack, start) => {
                let haystack = haystack.read(mem, None)?;
                if input.is_empty() {
                    return Err("string_empty".into());
                }
                let offset = position(number(start)?, haystack.len())?;
                let out = haystack[offset..]
                    .windows(length)
                    .position(|window| window == input.as_slice())
                    .map_or(0, |index| offset + index + 1);
                return mem.write(&self.target, Scalar::Int(out as i64));
            }
            Operation::Move => input,
            Operation::Append => {
                let mut destination = target_data()?;
                destination.extend_from_slice(&input);
                destination
            }
            Operation::Left(size) | Operation::Right(size) => {
                if input.is_empty() {
                    return Err("string_empty".into());
                }
                let count = count(number(size)?, length)?;
                if matches!(self.operation, Operation::Left(_)) {
                    input[..count].to_vec()
                } else {
                    input[length - count..].to_vec()
                }
            }
            Operation::Middle(control, read) => {
                mem.validate_word_block(control, 2)?;
                let field = |offset| -> Result<i64> {
                    let mut arg = mem.block_word_arg(control, offset)?;
                    arg.code = Code::Signed16;
                    number(&arg)
                };
                let (start, amount) = (field(0)?, field(1)?);
                if *read {
                    let offset = position(start, length)?;
                    if amount == -1 {
                        input[offset..].to_vec()
                    } else {
                        if amount > 0 && start + amount == length as i64 + 1 {
                            return Err(format!("string_endpoint_unconfirmed: {start}"));
                        }
                        let count = count(amount, length - offset)?;
                        if count == 0 {
                            return Ok(());
                        }
                        input[offset..offset + count].to_vec()
                    }
                } else {
                    let mut destination = target_data()?;
                    let offset = position(start, destination.len())?;
                    let size = if amount == -1 {
                        length
                    } else {
                        count(amount, length)?
                    };
                    if amount == 0 {
                        return Ok(());
                    }
                    let size = size.min(destination.len() - offset);
                    destination[offset..offset + size].copy_from_slice(&input[..size]);
                    destination
                }
            }
            Operation::Delete(start, size) => {
                let offset = position(number(start)?, length)?;
                let size = count(number(size)?, length - offset)?;
                occupied = (length + 1).div_ceil(2);
                let mut result = input;
                result.drain(offset..offset + size);
                result
            }
            Operation::Insert(at) => {
                let mut destination = target_data()?;
                let offset = position(number(at)?, (destination.len() + 1).min(MAX_STRING))?;
                self.disjoint(
                    mem,
                    (length + 1).div_ceil(2),
                    (destination.len() + 1).div_ceil(2),
                )?;
                destination.splice(offset..offset, input);
                destination
            }
        };
        if result.len() > MAX_STRING {
            return Err(format!("string_too_long: {}", result.len()));
        }
        let word_count = (result.len() + 1).div_ceil(2).max(occupied);
        if matches!(self.operation, Operation::Append | Operation::Insert(_)) {
            self.disjoint(mem, (length + 1).div_ceil(2), word_count)?;
        }
        result.resize(word_count * 2, 0);
        let words = result
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| i64::from(u16::from_le_bytes(pair)))
            .collect::<Vec<_>>();
        write_words(mem, &self.target, &words)
    }

    fn disjoint(&self, mem: &Memory, reads: usize, writes: usize) -> Result<()> {
        if let StringSource::Words(source) = &self.source {
            let block = |base: &Arg, count| -> Result<Vec<_>> {
                (0..count as u32)
                    .map(|offset| mem.block_word_arg(base, offset))
                    .collect()
            };
            let source = block(source.as_ref().map_err(Clone::clone)?, reads)?;
            let target = block(&self.target, writes)?;
            mem.validate_disjoint_words(&source, &target)
                .map_err(|_| "string_overlap".to_string())?;
        }
        Ok(())
    }
}

fn position(value: i64, length: usize) -> Result<usize> {
    if (1..=length as i64).contains(&value) {
        Ok((value - 1) as usize)
    } else {
        Err(format!("string_position_range: {value}"))
    }
}

fn count(value: i64, maximum: usize) -> Result<usize> {
    if (0..=maximum as i64).contains(&value) {
        Ok(value as usize)
    } else {
        Err(format!("string_count_range: {value}"))
    }
}
