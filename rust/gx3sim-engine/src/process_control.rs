//! Offline process control operators from the SH-081748-P models.

use crate::memory::{Arg, Memory, Scalar};
use crate::process::process_real;
use crate::real::Real32;
use gx3sim_ir::{Instruction, LabelShapes};

type Result<T> = std::result::Result<T, String>;

const EMPTY: &str = r#"c{s=String:v=:t=""}"#;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Integral,
    Derivative,
    ManualRate,
    Bump,
    Delay,
}

pub(crate) struct ProcessControl {
    kind: Kind,
    input: Arg,
    input_span: u32,
    output: Arg,
    output_span: u32,
    constants: Arg,
    constant_span: u32,
    work: Option<(Arg, u32)>,
    cycle: Arg,
    invalid_string: Option<String>,
}

impl ProcessControl {
    pub(crate) fn compile(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let (kind, input_span, output_span, constant_span, work_span) = match i.operation.as_str() {
            "S_I" => (Kind::Integral, 3, 0, 4, 0),
            "S_D" => (Kind::Derivative, 3, 0, 4, 0),
            "S_AMR" => (Kind::ManualRate, 7, 0, 4, 0),
            "S_BUMP" => (Kind::Bump, 5, 0, 4, 4),
            "S_DED" => (Kind::Delay, 3, 3, 6, 3),
            other => return Err(format!("unsupported process control: {other}")),
        };
        let args = &i.operands;
        let base = |n: usize, write| Arg::word_block(&args[n].operand, "A16", write, labels);
        let real = |n: usize| Arg::for_ld(&args[n].operand, "Ar32", true, labels);
        let work = if work_span != 0 {
            Some((base(3, true)?, work_span))
        } else if kind == Kind::Derivative {
            Some((real(3)?, 0))
        } else {
            None
        };
        Ok(Self {
            kind,
            input: base(0, false)?,
            input_span,
            output: if output_span != 0 {
                base(1, true)?
            } else {
                real(1)?
            },
            output_span,
            constants: base(2, false)?,
            constant_span,
            work,
            cycle: Arg::parse("SD816", "Ar32", false)?,
            invalid_string: (args[3].type_code == "Ass" && args[3].operand != EMPTY)
                .then(|| args[3].operand.clone()),
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        if let Some(raw) = &self.invalid_string {
            return Err(format!("process_string_not_empty: {raw}"));
        }
        for (base, size) in [
            (&self.input, self.input_span),
            (&self.output, self.output_span),
            (&self.constants, self.constant_span),
        ]
        .into_iter()
        .chain(self.work.as_ref().map(|(arg, size)| (arg, *size)))
        {
            if size != 0 {
                memory.validate_word_block(base, size)?;
            }
        }
        let output = if self.output_span == 0 {
            self.output.clone()
        } else {
            memory.block_real_arg(&self.output, 0)?
        };
        let current = block_real(memory, &self.input, 0)?;
        let first = block_real(memory, &self.constants, 0)?;
        let cycle = process_real(memory.read(&self.cycle)?.real()?)?;
        let mut updates = Vec::new();
        let mut delay_alarm = None;
        let value = if self.kind == Kind::Delay {
            let (value, warming) =
                self.delay(memory, &output, current, first, cycle, &mut updates)?;
            delay_alarm = Some(warming);
            value
        } else {
            let second = block_real(memory, &self.constants, 2)?;
            let read_output = || process_real(memory.read(&output)?.real()?);
            match self.kind {
                Kind::Integral => {
                    if block_word(memory, &self.input, 2)? & 1 != 0 {
                        second
                    } else {
                        let previous = read_output()?;
                        if first == 0.0 {
                            previous
                        } else {
                            previous + cycle / first * current
                        }
                    }
                }
                Kind::Derivative => {
                    let work = &self.work.as_ref().unwrap().0;
                    let value = if block_word(memory, &self.input, 2)? & 1 != 0 {
                        second
                    } else if first + cycle != 0.0 {
                        let previous = process_real(memory.read(work)?.real()?)?;
                        first / (first + cycle) * (read_output()? - previous + current)
                    } else {
                        0.0
                    };
                    updates.push((work.clone(), scalar_real(current)?));
                    value
                }
                Kind::ManualRate => {
                    let mode = block_word(memory, &self.input, 6)?;
                    let value = if mode & 1 != 0 {
                        read_output()?
                    } else {
                        block_real(memory, &self.input, 4)?
                    };
                    match mode & 7 {
                        3 => first.min(value + current.abs() * cycle),
                        5 => second.max(value - block_real(memory, &self.input, 2)?.abs() * cycle),
                        _ => value,
                    }
                }
                Kind::Bump => {
                    let work = &self.work.as_ref().unwrap().0;
                    if block_word(memory, &self.input, 4)? & 1 == 0 {
                        let manual = block_real(memory, &self.input, 2)?;
                        let offset = scalar_real(manual - current)?;
                        updates.push((memory.block_real_arg(work, 0)?, offset));
                        updates.push((memory.block_real_arg(work, 2)?, offset));
                        manual
                    } else if first > cycle {
                        let xp = block_real(memory, work, 2)?;
                        let xq = block_real(memory, work, 0)?;
                        let (new, threshold) = if xp.abs() > second {
                            let change = cycle / first * xq;
                            (xp - change, change.abs())
                        } else {
                            if first + cycle == 0.0 {
                                return Err("process_division_by_zero: S_BUMP".into());
                            }
                            (first / (first + cycle) * xp, 1e-4)
                        };
                        if new.abs() <= threshold {
                            current
                        } else {
                            updates.push((memory.block_real_arg(work, 2)?, scalar_real(new)?));
                            current + new
                        }
                    } else {
                        current
                    }
                }
                Kind::Delay => unreachable!(),
            }
        };
        updates.push((output, scalar_real(value)?));
        for (arg, value) in updates {
            memory.write(&arg, value)?;
        }
        if let Some(warming) = delay_alarm {
            let alarms = memory.block_word_arg(&self.output, 2)?;
            let flags = memory.read(&alarms)?.integer()?;
            memory.write(&alarms, Scalar::Int((flags & !1) | i64::from(warming)))?;
        }
        Ok(())
    }

    fn delay(
        &self,
        memory: &mut Memory,
        output: &Arg,
        current: f64,
        time: f64,
        cycle: f64,
        updates: &mut Vec<(Arg, Scalar)>,
    ) -> Result<(f64, bool)> {
        let count = block_word(memory, &self.constants, 2)? as u32;
        if count > 48 || time.min(cycle) < 0.0 {
            return Err(format!("process_delay_range: {count}, {time}, {cycle}"));
        }
        if count != 0 && cycle == 0.0 {
            return Err("process_division_by_zero: 0".into());
        }
        let ratio = if cycle == 0.0 { 0.0 } else { time / cycle };
        if ratio > 32767.0 {
            return Err(format!("process_delay_range: {ratio}"));
        }
        let interval = ((ratio + 0.5) as u32).max(1);
        let work = &self.work.as_ref().unwrap().0;
        memory.validate_word_block(work, 3 + 2 * count)?;
        let reset = block_word(memory, &self.input, 2)? & 1;
        let previous = block_word(memory, work, 0)?;
        let mut remaining = block_word(memory, work, 1)? as u32;
        let mut used = block_word(memory, work, 2)? as u32;
        let mut value = current;
        if reset != 0 || count == 0 {
            remaining = 0;
            used = 0;
        } else {
            value = process_real(memory.read(output)?.real()?)?;
            if previous != 0 || used == 0 {
                value = if block_word(memory, &self.constants, 5)? & 1 != 0 {
                    block_real(memory, &self.constants, 3)?
                } else {
                    current
                };
            }
            if used > count {
                return Err(format!("process_delay_work_invalid: {used}"));
            }
            if remaining <= 1 {
                if used == count {
                    value = block_real(memory, work, 3)?;
                    for k in 0..used - 1 {
                        let item = block_real(memory, work, 5 + 2 * k)?;
                        updates.push((memory.block_real_arg(work, 3 + 2 * k)?, scalar_real(item)?));
                    }
                }
                used = (used + 1).min(count);
                updates.push((
                    memory.block_real_arg(work, 1 + 2 * used)?,
                    scalar_real(current)?,
                ));
                remaining = interval;
            } else {
                remaining -= 1;
            }
        }
        for (offset, value) in [i64::from(reset), i64::from(remaining), i64::from(used)]
            .into_iter()
            .enumerate()
        {
            updates.push((
                memory.block_word_arg(work, offset as u32)?,
                Scalar::Int(value),
            ));
        }
        Ok((value, used < count))
    }
}

fn block_real(memory: &Memory, arg: &Arg, offset: u32) -> Result<f64> {
    process_real(memory.read_block_real(arg, offset)?)
}

fn block_word(memory: &Memory, arg: &Arg, offset: u32) -> Result<u16> {
    Ok(memory
        .read(&memory.block_word_arg(arg, offset)?)?
        .integer()? as u16)
}

fn scalar_real(value: f64) -> Result<Scalar> {
    Ok(Scalar::Float(Real32::new(value)?))
}
