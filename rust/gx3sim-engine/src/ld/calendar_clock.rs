//! R08PCPU extended clock and millisecond time-of-day arithmetic.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;
pub(super) enum Clock {
    Read(Arg),
    Arithmetic {
        inputs: [Arg; 2],
        target: Arg,
        add: bool,
    },
}
impl Clock {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let prefix = match i.condition.as_str() {
            "a" => "S.",
            "p" => "SP.",
            _ => return Err("clock condition".into()),
        };
        let block = |n: usize, write| Arg::word_block(&i.operands[n].operand, "A16", write, labels);
        match (i.operation.as_str(), types) {
            ("S_DATERD", ["A16a"]) if i.ld_operation == format!("{prefix}DATERD") => {
                Ok(Self::Read(block(0, true)?))
            }
            (op @ ("S_DATEPlus" | "S_DATEMinus"), ["A16a", "A16a", "A16a"]) => {
                let add = op == "S_DATEPlus";
                if i.ld_operation != format!("{prefix}DATE{}", if add { '+' } else { '-' }) {
                    return Err("clock signature".into());
                }
                Ok(Self::Arithmetic {
                    inputs: [block(0, false)?, block(1, false)?],
                    target: block(2, true)?,
                    add,
                })
            }
            _ => Err("clock signature".into()),
        }
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match self {
            Self::Read(target) => {
                let clock = mem.clock.as_ref().ok_or("clock_unavailable")?;
                let mut words = clock.read().map(i64::from).to_vec();
                words.push(mem.clock_milliseconds()?);
                super::text_conversion::write_words(mem, target, &words)
            }
            Self::Arithmetic {
                inputs,
                target,
                add,
            } => {
                let time = |base: &Arg| -> Result<i64> {
                    mem.validate_word_block(base, 5)?;
                    let read = |n| mem.read(&mem.block_word_arg(base, n)?)?.integer();
                    let (h, m, s, ms) = (read(0)?, read(1)?, read(2)?, read(4)?);
                    if h >= 24 || m >= 60 || s >= 60 || ms >= 1000 {
                        return Err(format!("time_out_of_range: 3405H: {h}:{m}:{s}.{ms}"));
                    }
                    Ok(((h * 60 + m) * 60 + s) * 1000 + ms)
                };
                let total = (time(&inputs[0])?
                    + if *add {
                        time(&inputs[1])?
                    } else {
                        -time(&inputs[1])?
                    })
                .rem_euclid(86400000);
                mem.validate_word_block(target, 5)?;
                for (i, value) in [
                    (0, total / 3600000),
                    (1, total / 60000 % 60),
                    (2, total / 1000 % 60),
                    (4, total % 1000),
                ] {
                    mem.write(&mem.block_word_arg(target, i)?, Scalar::Int(value))?;
                }
                Ok(())
            }
        }
    }
}
