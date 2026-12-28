//! Process operations whose inputs and constants are consecutive words.
use crate::memory::{Arg, Memory, Scalar};
use crate::process::process_real;
use crate::real::Real32;
use gx3sim_ir::{Instruction, LabelShapes};

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Add,
    Subtract,
    Multiply,
    Divide,
    Integrate,
    Correct,
}

pub(crate) struct ProcessArithmetic {
    kind: Kind,
    input: Arg,
    constants: Arg,
    output: Arg,
    cycle: Arg,
    invalid_string: Option<String>,
}

impl ProcessArithmetic {
    pub fn compile(i: &Instruction, labels: &LabelShapes, kind: Kind) -> Result<Self> {
        let operands = &i.operands;
        Ok(Self {
            kind,
            input: Arg::word_block(&operands[0].operand, "A16", false, labels)?,
            output: Arg::for_ld(&operands[1].operand, "Ar32", true, labels)?,
            constants: Arg::word_block(&operands[2].operand, "A16", false, labels)?,
            cycle: Arg::parse("SD816", "Ar32", false)?,
            invalid_string: (operands[3].operand != r#"c{s=String:v=:t=""}"#)
                .then(|| operands[3].operand.clone()),
        })
    }

    pub fn run(&self, memory: &mut Memory) -> Result<()> {
        if let Some(raw) = &self.invalid_string {
            return Err(format!("process_string_not_empty: {raw}"));
        }
        let real = |base: &Arg, offset: u32| process_real(memory.read_block_real(base, offset)?);
        let word = |base: &Arg, offset| memory.read(&base.word_at(offset)?)?.integer();
        let value = match self.kind {
            Kind::Add | Kind::Subtract | Kind::Multiply => {
                let count = word(&self.input, 0)? as u32;
                let coefficients = word(&self.constants, 0)? as u32;
                if count > 5 || coefficients > 5 {
                    return Err(format!("process_count_range: {count} / {coefficients}"));
                }
                if count != coefficients {
                    return Err(format!("process_count_mismatch: {count} / {coefficients}"));
                }
                memory.validate_word_block(&self.input, 1 + 2 * count)?;
                memory.validate_word_block(&self.constants, 3 + 2 * count)?;
                let values = (0..count)
                    .map(|index| real(&self.input, 1 + 2 * index))
                    .collect::<Result<Vec<_>>>()?;
                let terms = values
                    .into_iter()
                    .enumerate()
                    .map(|(index, value)| Ok(real(&self.constants, 1 + 2 * index as u32)? * value))
                    .collect::<Result<Vec<_>>>()?;
                let bias = real(&self.constants, 1 + 2 * count)?;
                match (self.kind, terms.split_first()) {
                    (_, None) => bias,
                    (Kind::Add, Some(_)) => {
                        terms.iter().fold(0.0, |total, term| total + term) + bias
                    }
                    (Kind::Subtract, Some((first, rest))) => {
                        first - rest.iter().fold(0.0, |total, term| total + term) + bias
                    }
                    (Kind::Multiply, Some(_)) => terms.iter().product::<f64>() + bias,
                    _ => unreachable!(),
                }
            }
            Kind::Divide => {
                memory.validate_word_block(&self.input, 4)?;
                memory.validate_word_block(&self.constants, 12)?;
                let [e1, e2] = [real(&self.input, 0)?, real(&self.input, 2)?];
                let [a, k1, k2, b1, b2, b3] = read_reals(&real, &self.constants)?;
                let denominator = k2 * e2 + b2;
                if denominator == 0.0 {
                    b3
                } else {
                    a * (k1 * e1 + b1) / denominator + b3
                }
            }
            Kind::Integrate => {
                memory.validate_word_block(&self.input, 3)?;
                memory.validate_word_block(&self.constants, 5)?;
                let seconds = match word(&self.constants, 4)? {
                    1 => 1.0,
                    2 => 60.0,
                    3 => 3600.0,
                    scale => return Err(format!("process_integral_range: {scale}")),
                };
                if word(&self.input, 2)? & 1 == 0 {
                    real(&self.constants, 2)?
                } else {
                    let last = process_real(memory.read(&self.output)?.real()?)?;
                    let input = real(&self.input, 0)?;
                    if input > real(&self.constants, 0)? {
                        last + input * process_real(memory.read(&self.cycle)?.real()?)? / seconds
                    } else {
                        last
                    }
                }
            }
            Kind::Correct => {
                memory.validate_word_block(&self.input, 7)?;
                memory.validate_word_block(&self.constants, 8)?;
                let flags = word(&self.input, 6)?;
                let [e1, e2, e3] = read_reals(&real, &self.input)?;
                let [temperature, bias1, pressure, bias2] = read_reals(&real, &self.constants)?;
                // The CPU multiplies the two ratios first, and rounds every step to single precision.
                let single = |value: f64| f64::from(value as f32);
                let mut factor = 1.0;
                for (mask, numerator, denominator) in [
                    (1, single(temperature + bias1), single(e2 + bias1)),
                    (2, single(e3 + bias2), single(pressure + bias2)),
                ] {
                    if flags & mask != 0 {
                        if denominator == 0.0 {
                            return Err(format!("process_division_by_zero: {denominator}"));
                        }
                        factor = single(factor * single(numerator / denominator));
                    }
                }
                e1 * factor
            }
        };
        memory.write(&self.output, Scalar::Float(Real32::new(value)?))
    }
}

fn read_reals<const N: usize>(
    read: &impl Fn(&Arg, u32) -> Result<f64>,
    base: &Arg,
) -> Result<[f64; N]> {
    let mut values = [0.0; N];
    for (index, value) in values.iter_mut().enumerate() {
        *value = read(base, 2 * index as u32)?;
    }
    Ok(values)
}
