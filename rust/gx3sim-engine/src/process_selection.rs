//! Process selectors and comparisons (SH-081749ENG, 21.4 and 21.7).
use crate::memory::{Arg, Memory, Scalar};
use crate::process::process_real;
use crate::real::Real32;
use gx3sim_ir::{Instruction, LabelShapes};

type Result<T> = std::result::Result<T, String>;
const EMPTY: &str = r#"c{s=String:v=:t=""}"#;

enum Selection {
    High,
    Low,
    Median,
    Average,
}

enum Comparison {
    Greater,
    GreaterEqual,
    Less,
    LessEqual,
}

enum Operation {
    Select(Selection),
    Equal(Arg),
    Compare(Comparison, Arg),
}

pub(crate) struct ProcessSelection {
    operation: Operation,
    input: Arg,
    output: Arg,
    invalid_string: Option<String>,
}

impl ProcessSelection {
    pub(crate) fn compile(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operands = &i.operands;
        let block =
            |index: usize, target| Arg::word_block(&operands[index].operand, "A16", target, labels);
        let real =
            |index: usize, target| Arg::for_ld(&operands[index].operand, "Ar32", target, labels);
        let operation = match i.operation.as_str() {
            "S_HS" => Operation::Select(Selection::High),
            "S_LS" => Operation::Select(Selection::Low),
            "S_MID" => Operation::Select(Selection::Median),
            "S_AVE" => Operation::Select(Selection::Average),
            "S_EQ" => Operation::Equal(real(2, false)?),
            name => {
                let comparison = match name {
                    "S_GT" => Comparison::Greater,
                    "S_GE" => Comparison::GreaterEqual,
                    "S_LT" => Comparison::Less,
                    "S_LE" => Comparison::LessEqual,
                    _ => return Err(format!("unknown_process_selection: {name}")),
                };
                Operation::Compare(comparison, block(2, false)?)
            }
        };
        let first_string = if matches!(operation, Operation::Select(_)) {
            2
        } else {
            3
        };
        let invalid_string = operands[first_string..]
            .iter()
            .find(|operand| operand.operand != EMPTY)
            .map(|operand| operand.operand.clone());
        let output = if matches!(operation, Operation::Select(Selection::Average)) {
            real(1, true)?
        } else {
            block(1, true)?
        };
        Ok(Self {
            operation,
            input: block(0, false)?,
            output,
            invalid_string,
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        if let Some(raw) = &self.invalid_string {
            return Err(format!("process_string_not_empty: {raw}"));
        }
        if let Operation::Select(selection) = &self.operation {
            return self.run_selection(memory, selection);
        }

        memory.validate_word_block(&self.input, 4)?;
        memory.validate_word_block(&self.output, 3)?;
        let value = process_real(memory.read_block_real(&self.input, 0)?)?;
        let second = process_real(memory.read_block_real(&self.input, 2)?)?;
        let flags = memory.block_word_arg(&self.output, 2)?;
        let previous = memory.read(&flags)?.integer()?;
        let flag = match &self.operation {
            Operation::Equal(offset) => {
                let offset = process_real(memory.read(offset)?.real()?)?;
                value == Real32::new(second + offset)?.as_f64()
            }
            Operation::Compare(comparison, constants) => {
                memory.validate_word_block(constants, 4)?;
                let offset = process_real(memory.read_block_real(constants, 0)?)?;
                let hysteresis = process_real(memory.read_block_real(constants, 2)?)?;
                if hysteresis < 0.0 {
                    return Err(format!("process_hysteresis_range: {hysteresis}"));
                }
                let mut threshold = Real32::new(second + offset)?.as_f64();
                if previous & 1 != 0 {
                    let delta = match comparison {
                        Comparison::Greater | Comparison::GreaterEqual => -hysteresis,
                        Comparison::Less | Comparison::LessEqual => hysteresis,
                    };
                    threshold = Real32::new(threshold + delta)?.as_f64();
                }
                match comparison {
                    Comparison::Greater => value > threshold,
                    Comparison::GreaterEqual => value >= threshold,
                    Comparison::Less => value < threshold,
                    Comparison::LessEqual => value <= threshold,
                }
            }
            Operation::Select(_) => unreachable!(),
        };
        let output = memory.block_real_arg(&self.output, 0)?;
        memory.write(&output, Scalar::Float(Real32::new(value)?))?;
        memory.write(&flags, Scalar::Int((previous & !1) | i64::from(flag)))
    }

    fn run_selection(&self, memory: &mut Memory, selection: &Selection) -> Result<()> {
        let count = memory
            .read(&memory.block_word_arg(&self.input, 0)?)?
            .integer()?;
        if !(1..=16).contains(&count) {
            return Err(format!("process_input_count: {count}"));
        }
        let count = count as u32;
        memory.validate_word_block(&self.input, 2 * count + 1)?;
        let values = (0..count)
            .map(|index| process_real(memory.read_block_real(&self.input, 1 + 2 * index)?))
            .collect::<Result<Vec<_>>>()?;
        let selected = match selection {
            Selection::High => values
                .iter()
                .copied()
                .reduce(|a, b| if b > a { b } else { a })
                .unwrap(),
            Selection::Low => values
                .iter()
                .copied()
                .reduce(|a, b| if b < a { b } else { a })
                .unwrap(),
            Selection::Median => {
                let mut sorted = values.clone();
                sorted.sort_by(|left, right| left.partial_cmp(right).unwrap());
                sorted[(sorted.len() - 1) / 2]
            }
            Selection::Average => {
                let average = Real32::new(values.iter().sum::<f64>() / f64::from(count))?;
                return memory.write(&self.output, Scalar::Float(average));
            }
        };
        let bits = values.iter().enumerate().fold(0, |bits, (index, value)| {
            bits | (i64::from(*value == selected) << index)
        });
        memory.validate_word_block(&self.output, 3)?;
        let flags = memory.block_word_arg(&self.output, 2)?;
        let output = memory.block_real_arg(&self.output, 0)?;
        memory.write(&output, Scalar::Float(Real32::new(selected)?))?;
        memory.write(&flags, Scalar::Int(bits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_lower_median_and_marks_all_matching_inputs() {
        let arg = |raw, code| Arg::parse(raw, code, false).unwrap();
        let real = |value| Scalar::Float(Real32::new(value).unwrap());
        let mut memory = Memory::default();
        let input = arg("D0", "A16");
        memory.write(&input, Scalar::Int(4)).unwrap();
        for (index, value) in [3.0, 1.0, 5.0, 5.0].into_iter().enumerate() {
            let address = memory.block_real_arg(&input, 1 + 2 * index as u32).unwrap();
            memory.write(&address, real(value)).unwrap();
        }
        for (selection, expected, bits) in [
            (Selection::High, 5.0, 12),
            (Selection::Low, 1.0, 2),
            (Selection::Median, 3.0, 1),
            (Selection::Average, 3.5, 0x8000),
        ] {
            let flags = arg("D22", "A16");
            memory.write(&flags, Scalar::Int(0x8000)).unwrap();
            let code = if matches!(selection, Selection::Average) {
                "Ar32"
            } else {
                "A16"
            };
            let op = ProcessSelection {
                operation: Operation::Select(selection),
                input: input.clone(),
                output: arg("D20", code),
                invalid_string: None,
            };
            op.run(&mut memory).unwrap();
            assert_eq!(memory.read(&arg("D20", "Ar32")).unwrap(), real(expected));
            assert_eq!(memory.read(&flags).unwrap(), Scalar::Int(bits));
        }
    }
}
