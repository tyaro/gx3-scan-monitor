//! LD process functions with their saved work-word layout.
use crate::memory::{Arg, Code, Memory, Scalar};
use crate::real::Real32;
use gx3sim_ir::{Instruction, LabelShapes};

type Result<T> = std::result::Result<T, String>;
const MAX_POINTS: u32 = 48;

pub(crate) fn process_real(real: Real32) -> Result<f64> {
    let value = real.as_f64();
    if value != 0.0 && value.abs() < f64::from(f32::MIN_POSITIVE) {
        return Err(format!("process_input_invalid: {value}"));
    }
    Ok(value)
}

/// One call of a countdown that a process instruction keeps in two words, a flag and what is left: returns the new
/// words and whether the period ends in this call. The first call already counts, and a period of up to one call ends in
/// every call without touching the words (CPU simulator of GX Works3 1.130).
pub(crate) fn count_period(flag: i64, left: i64, period: i64) -> (i64, i64, bool) {
    let left = if flag == 0 { period } else { left } - 1;
    if left > 0 { (1, left, false) } else { (0, 0, true) }
}

pub(crate) fn read_process_reals<const N: usize>(
    memory: &Memory,
    block: &Arg,
    offsets: [u32; N],
) -> Result<[Real32; N]> {
    let mut result = [Real32::new(0.0)?; N];
    for (value, offset) in result.iter_mut().zip(offsets) {
        *value = memory.read_block_real(block, offset)?;
    }
    Ok(result)
}

pub(crate) fn checked_process_reals<const N: usize>(values: [Real32; N]) -> Result<[f64; N]> {
    let mut result = [0.0; N];
    for (dest, value) in result.iter_mut().zip(values) {
        *dest = process_real(value)?;
    }
    Ok(result)
}

pub(crate) struct ProcessAbsolute {
    input: Arg,
    magnitude: Arg,
    flags: Arg,
    invalid_string: Option<String>,
}

impl ProcessAbsolute {
    pub(crate) fn compile(instruction: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operands = &instruction.operands;
        let work = &operands[1].operand;
        let invalid_string = operands[2..]
            .iter()
            .find(|operand| operand.operand != r#"c{s=String:v=:t=""}"#)
            .map(|operand| operand.operand.clone());
        Ok(Self {
            input: Arg::for_ld(&operands[0].operand, "Ar32", false, labels)?,
            magnitude: Arg::word_block(work, "Ar32", true, labels)?.word_at(0)?,
            flags: Arg::word_block(work, "A16", true, labels)?.word_at(2)?,
            invalid_string,
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        if let Some(raw) = &self.invalid_string {
            return Err(format!("process_string_not_empty: {raw}"));
        }
        let input = process_real(memory.read(&self.input)?.real()?)?;
        let flags = memory.read(&self.flags)?.integer()?;
        let sign = i64::from(input > 0.0) | (i64::from(input < 0.0) << 1);
        memory.write(&self.magnitude, Scalar::Float(Real32::new(input.abs())?))?;
        memory.write(&self.flags, Scalar::Int((flags & !3) | sign))
    }
}

/// S.IN, analog input (SH-081749ENG §21.3). Output BW and BB occupy
/// three words. MODE, ALM, INH and the REAL filter coefficient are in the loop tag.
pub(crate) struct ProcessInput {
    input: Arg,
    output: Arg,
    constants: Arg,
    tag: Arg,
    hold: Arg,
}

impl ProcessInput {
    pub(crate) fn compile(instruction: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operands = &instruction.operands;
        let block = |index: usize, target, count: u32| -> Result<Arg> {
            let base = Arg::word_block(&operands[index].operand, "A16", target, labels)?;
            base.word_at(count - 1)?;
            Ok(base)
        };
        Ok(Self {
            input: Arg::for_ld(&operands[0].operand, "Ar32", false, labels)?,
            output: block(1, true, 3)?,
            constants: block(2, false, 16)?,
            tag: block(3, true, 40)?,
            hold: Arg::parse("SM816", "Abl", false)?,
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        const LOOP_STOP: i64 = 1 << 14;
        const SENSOR_ALARM: i64 = 1 << 9;
        const INHIBIT_ALL: i64 = 1 << 15;
        memory.validate_word_block(&self.output, 3)?;
        memory.validate_word_block(&self.constants, 16)?;
        memory.validate_word_block(&self.tag, 40)?;
        // Keep all output addresses from before the first write, including
        // when BW aliases the pointer to the tag.
        let bw = memory.block_real_arg(&self.output, 0)?;
        let bb = memory.block_word_arg(&self.output, 2)?;
        let mode_word = memory.block_word_arg(&self.tag, 1)?;
        let alarm_word = memory.block_word_arg(&self.tag, 3)?;
        let hold = memory.read(&self.hold)?.bit()?;
        let input = memory.read(&self.input)?.real()?;
        let mut constants = [input; 8];
        for (index, value) in constants.iter_mut().enumerate() {
            *value = memory.read_block_real(&self.constants, 2 * index as u32)?;
        }
        let previous = memory.read(&bw)?.real()?;
        let mut flags = memory.read(&bb)?.integer()?;
        let mut mode = memory.read(&mode_word)?.integer()?;
        let mut alarm = memory.read(&alarm_word)?.integer()?;
        let inhibit = memory
            .read(&memory.block_word_arg(&self.tag, 4)?)?
            .integer()?;
        let alpha = memory.read_block_real(&self.tag, 38)?;

        if alarm & LOOP_STOP != 0 {
            mode = (mode & !0x07ff) | 0x0008; // MAN
            flags &= !7;
            alarm &= !SENSOR_ALARM;
        } else {
            let input = process_real(input)?;
            let mut parameters = [0.0; 8];
            for (parameter, value) in parameters.iter_mut().zip(constants) {
                *parameter = process_real(value)?;
            }
            let [emax, emin, nmax, nmin, hh, h, l, ll] = parameters;
            let previous = process_real(previous)?;
            let alpha = process_real(alpha)?;
            if hh < h || l < ll || nmax < nmin {
                return Err(format!(
                    "process_limit_order: {hh} {h} {l} {ll} {nmax} {nmin}"
                ));
            }
            let enabled = inhibit & (INHIBIT_ALL | SENSOR_ALARM) == 0;
            let upper = enabled && (input >= hh || (input > h && flags & 2 != 0));
            let lower = enabled && (input <= ll || (input < l && flags & 4 != 0));
            let excess = upper || lower;
            flags = (flags & !7)
                | i64::from(excess)
                | (i64::from(upper) << 1)
                | (i64::from(lower) << 2);
            alarm = (alarm & !SENSOR_ALARM) | if excess { SENSOR_ALARM } else { 0 };
            if !(hold && excess) {
                if nmax == nmin {
                    return Err(format!("process_division_by_zero: {nmax} - {nmin}"));
                }
                let scaled =
                    (emax - emin) * (input.clamp(nmin, nmax) - nmin) / (nmax - nmin) + emin;
                let filtered = scaled + alpha * (previous - scaled);
                // SH-082493ENG §32.3: an operation underflow returns positive zero.
                let value = Real32::new(if filtered.abs() < f64::from(f32::MIN_POSITIVE) {
                    0.0
                } else {
                    filtered
                })?;
                memory.write(&bw, Scalar::Float(value))?;
            }
        }
        memory.write(&bb, Scalar::Int(flags))?;
        memory.write(&mode_word, Scalar::Int(mode))?;
        memory.write(&alarm_word, Scalar::Int(alarm))
    }
}

pub(crate) struct ProcessGenerator {
    input: Arg,
    output: Arg,
    count: Arg,
    points: Arg,
    inverse: bool,
}

impl ProcessGenerator {
    pub(crate) fn compile(instruction: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operands = &instruction.operands;
        Ok(Self {
            input: Arg::for_ld(&operands[0].operand, "Ar32", false, labels)?,
            output: Arg::for_ld(&operands[1].operand, "Ar32", true, labels)?,
            count: Arg::for_ld(&operands[2].operand, "A16u", false, labels)?,
            points: Arg::word_block(&operands[3].operand, "A16", false, labels)?,
            inverse: instruction.operation == "S_IFG",
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        let count = memory.read(&self.count)?.integer()? as u32;
        if count > MAX_POINTS {
            return Err(format!("process_count_range: {count}"));
        }
        memory.validate_word_block(&self.points, count * 4)?;
        let mut points = Vec::with_capacity(count as usize);
        for i in 0..count {
            points.push((
                memory.read_block_real(&self.points, 4 * i)?,
                memory.read_block_real(&self.points, 4 * i + 2)?,
            ));
        }
        let input = process_real(memory.read(&self.input)?.real()?)?;
        if let Some(output) = interpolate(input, &points, self.inverse)? {
            memory.write(&self.output, Scalar::Float(output))?;
        }
        Ok(())
    }
}

fn interpolate(input: f64, points: &[(Real32, Real32)], inverse: bool) -> Result<Option<Real32>> {
    // A decrease in the original X ends the pattern, including for IFG.
    let mut end = points.len();
    for (i, &(x, y)) in points.iter().enumerate() {
        process_real(x)?;
        process_real(y)?;
        if i > 0 && points[i - 1].0 > x {
            end = i;
            break;
        }
    }
    let mut pattern = points[..end].iter().map(|&(x, y)| {
        if inverse {
            (y.as_f64(), x.as_f64())
        } else {
            (x.as_f64(), y.as_f64())
        }
    });
    let Some((mut x0, mut y0)) = pattern.next() else {
        return Ok(None);
    };
    if input > x0 {
        for (x1, y1) in pattern {
            if x0 < input && input <= x1 {
                return Ok(Some(Real32::new(
                    (y1 - y0) / (x1 - x0) * (input - x0) + y0,
                )?));
            }
            (x0, y0) = (x1, y1);
        }
    }
    Ok(Some(Real32::new(y0)?))
}

enum Conversion {
    Engineering,
    InverseEngineering,
    SquareRoot,
}

impl Conversion {
    fn evaluate(&self, input: f64, first: f64, second: f64) -> Result<Real32> {
        let result = match self {
            Self::Engineering => (first - second) / 100.0 * input + second,
            Self::InverseEngineering if first == second => 0.0,
            Self::InverseEngineering => 100.0 / (first - second) * (input - second),
            Self::SquareRoot if input < 0.0 => 0.0,
            Self::SquareRoot => {
                // The CPU rounds the root to single precision before it multiplies.
                let value = second * f64::from(input.sqrt() as f32);
                if value <= first {
                    0.0
                } else {
                    value
                }
            }
        };
        Real32::new(result)
    }
}

pub(crate) struct ProcessConversion {
    operation: Conversion,
    input: Arg,
    output: Arg,
    constants: Arg,
    invalid_string: Option<String>,
}

impl ProcessConversion {
    pub(crate) fn compile(instruction: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operation = match instruction.operation.as_str() {
            "S_ENG" => Conversion::Engineering,
            "S_IENG" => Conversion::InverseEngineering,
            "S_SQR" => Conversion::SquareRoot,
            other => return Err(format!("unsupported process conversion: {other}")),
        };
        let operands = &instruction.operands;
        let constants = Arg::word_block(&operands[2].operand, "A16", false, labels)?;
        constants.word_at(3)?;
        let parameter = &operands[3].operand;
        Ok(Self {
            operation,
            input: Arg::for_ld(&operands[0].operand, "Ar32", false, labels)?,
            output: Arg::for_ld(&operands[1].operand, "Ar32", true, labels)?,
            constants,
            invalid_string: (parameter != r#"c{s=String:v=:t=""}"#).then(|| parameter.clone()),
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        if let Some(raw) = &self.invalid_string {
            return Err(format!("process_string_not_empty: {raw}"));
        }
        memory.validate_word_block(&self.constants, 4)?;
        let first = memory.read_block_real(&self.constants, 0)?;
        let second = memory.read_block_real(&self.constants, 2)?;
        let input = process_real(memory.read(&self.input)?.real()?)?;
        let value = self
            .operation
            .evaluate(input, process_real(first)?, process_real(second)?)?;
        memory.write(&self.output, Scalar::Float(value))
    }
}

/// S.LLAG (SH-081749ENG §21.4). BW and the previous E1 persist between calls.
pub(crate) struct ProcessLeadLag {
    inputs: Arg,
    output: Arg,
    constants: Arg,
    last_input: Arg,
    cycle: Arg,
}

impl ProcessLeadLag {
    pub(crate) fn compile(instruction: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operands = &instruction.operands;
        let inputs = Arg::word_block(&operands[0].operand, "A16", false, labels)?;
        let constants = Arg::word_block(&operands[2].operand, "A16", false, labels)?;
        inputs.word_at(2)?;
        constants.word_at(3)?;
        Ok(Self {
            inputs,
            output: Arg::for_ld(&operands[1].operand, "Ar32", true, labels)?,
            constants,
            last_input: Arg::for_ld(&operands[3].operand, "Ar32", true, labels)?,
            cycle: Arg::parse("SD816", "Ar32", false)?,
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        memory.validate_word_block(&self.inputs, 3)?;
        memory.validate_word_block(&self.constants, 4)?;
        let flags = memory.block_word_arg(&self.inputs, 2)?;
        let bypass = memory.read(&flags)?.integer()? & 1 != 0;
        let input = memory.read_block_real(&self.inputs, 0)?;
        let e1 = process_real(input)?;
        let [lag, lead] =
            checked_process_reals(read_process_reals(memory, &self.constants, [0, 2])?)?;
        let previous_bw = process_real(memory.read(&self.output)?.real()?)?;
        let previous_e1 = process_real(memory.read(&self.last_input)?.real()?)?;
        let cycle = process_real(memory.read(&self.cycle)?.real()?)?;
        if lag < 0.0 || lead < 0.0 || cycle < 0.0 {
            return Err(format!("process_time_negative: {lag} / {lead} / {cycle}"));
        }
        let output = if bypass {
            e1
        } else if lag + cycle == 0.0 {
            0.0
        } else {
            // The CPU rounds every step to single precision. The difference shows, since each output enters the next.
            let [lag, lead, cycle, e1, last_e1, last_bw] =
                [lag, lead, cycle, e1, previous_e1, previous_bw].map(|value| value as f32);
            f64::from((lead * (e1 - last_e1) + lag * last_bw + cycle * e1) / (lag + cycle))
        };
        memory.write(&self.output, Scalar::Float(Real32::new(output)?))?;
        memory.write(&self.last_input, Scalar::Float(input))
    }
}

enum LimitMode {
    Level,
    DeadBand,
    Rate { cycle: Arg, hold_at_limit: bool },
}

pub(crate) struct ProcessLimiter {
    input: Arg,
    output: Arg,
    constants: Arg,
    mode: LimitMode,
    invalid_string: Option<String>,
}

impl ProcessLimiter {
    pub(crate) fn compile(instruction: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operands = &instruction.operands;
        let output = Arg::word_block(&operands[1].operand, "A16", true, labels)?;
        let constants = Arg::word_block(&operands[2].operand, "A16", false, labels)?;
        output.word_at(2)?;
        constants.word_at(if instruction.operation == "S_DBND" {
            3
        } else {
            7
        })?;
        let parameter = &operands[3].operand;
        Ok(Self {
            input: Arg::for_ld(&operands[0].operand, "Ar32", false, labels)?,
            output,
            constants,
            mode: match instruction.operation.as_str() {
                "S_LIMT" => LimitMode::Level,
                "S_DBND" => LimitMode::DeadBand,
                "S_VLMT1" | "S_VLMT2" => LimitMode::Rate {
                    cycle: Arg::parse("SD816", "Ar32", false)?,
                    hold_at_limit: instruction.operation == "S_VLMT2",
                },
                other => return Err(format!("unsupported process limiter: {other}")),
            },
            invalid_string: (parameter != r#"c{s=String:v=:t=""}"#).then(|| parameter.clone()),
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        if let Some(raw) = &self.invalid_string {
            return Err(format!("process_string_not_empty: {raw}"));
        }
        let dead_band = matches!(self.mode, LimitMode::DeadBand);
        memory.validate_word_block(&self.constants, if dead_band { 4 } else { 8 })?;
        memory.validate_word_block(&self.output, 3)?;
        let output = memory.block_real_arg(&self.output, 0)?;
        let alarms = memory.block_word_arg(&self.output, 2)?;
        let input = process_real(memory.read(&self.input)?.real()?)?;
        let constant = |offset| process_real(memory.read_block_real(&self.constants, offset)?);
        let (v1, v2) = (constant(0)?, constant(2)?);
        if dead_band {
            let inside = v2 <= input && input <= v1;
            let value = Real32::new(if inside { (v1 + v2) / 2.0 } else { input })?;
            let flags = memory.read(&alarms)?.integer()?;
            memory.write(&output, Scalar::Float(value))?;
            return memory.write(&alarms, Scalar::Int((flags & !1) | i64::from(inside)));
        }
        let (hs1, hs2) = (constant(4)?, constant(6)?);
        if hs1 < 0.0 || hs2 < 0.0 {
            return Err(format!("process_hysteresis_negative: {hs1} / {hs2}"));
        }
        let (value, bits) = match &self.mode {
            LimitMode::Level => {
                let (high, low) = (v1, v2);
                if low > high {
                    return Err(format!("process_limit_order: {low} > {high}"));
                }
                if input >= high {
                    (high, Some(1))
                } else if input <= low {
                    (low, Some(2))
                } else if low + hs2 < input && input < high - hs1 {
                    (input, Some(0))
                } else {
                    (input, None)
                }
            }
            LimitMode::Rate {
                cycle,
                hold_at_limit,
            } => {
                let last = process_real(memory.read(&output)?.real()?)?;
                let cycle = process_real(memory.read(cycle)?.real()?)?;
                // SH-081749ENG §21.4: equality belongs to the positive direction.
                let (step, hysteresis, limited, direction) = if input >= last {
                    let step = v1 * cycle;
                    (step, hs1, last + step, 1)
                } else {
                    let step = v2 * cycle;
                    (step, hs2, last - step, 2)
                };
                let change = (input - last).abs();
                if change >= step {
                    (if *hold_at_limit { last } else { limited }, Some(direction))
                } else if change < step - hysteresis {
                    (input, Some(0))
                } else {
                    (if *hold_at_limit { last } else { input }, None)
                }
            }
            LimitMode::DeadBand => unreachable!(),
        };
        let value = Real32::new(value)?;
        let flags = memory.read(&alarms)?.integer()?;
        memory.write(&output, Scalar::Float(value))?;
        memory.write(
            &alarms,
            Scalar::Int(bits.map_or(flags, |b| (flags & !3) | b)),
        )
    }
}

pub(crate) struct ProcessFilter {
    input: Arg,
    output: Arg,
    alarms: Arg,
    interval: Arg,
    count: Arg,
    cycle: Arg,
    work: Arg,
}

fn real_at(block: &Arg, offset: u32) -> Result<Arg> {
    let mut arg = block.word_at(offset)?;
    arg.code = Code::Real32;
    Ok(arg)
}

impl ProcessFilter {
    pub(crate) fn compile(instruction: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operands = &instruction.operands;
        let block = Arg::word_block(&operands[1].operand, "A16", true, labels)?;
        let constants = Arg::word_block(&operands[2].operand, "A16", false, labels)?;
        let work = Arg::word_block(&operands[3].operand, "A16", true, labels)?;
        work.word_at(7)?;
        Ok(Self {
            input: Arg::for_ld(&operands[0].operand, "Ar32", false, labels)?,
            output: real_at(&block, 0)?,
            alarms: block.word_at(2)?,
            interval: real_at(&constants, 0)?,
            count: constants.word_at(2)?,
            cycle: Arg::parse("SD816", "Ar32", false)?,
            work,
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        let interval = process_real(memory.read(&self.interval)?.real()?)?;
        let count = memory.read(&self.count)?.integer()? as u32;
        let cycle = process_real(memory.read(&self.cycle)?.real()?)?;
        if count > MAX_POINTS || interval < 0.0 || cycle < 0.0 {
            return Err(format!(
                "process_filter_range: ({count}, {interval}, {cycle})"
            ));
        }
        if cycle == 0.0 && count != 0 {
            return Err(format!("process_division_by_zero: {cycle}"));
        }
        let ratio = if cycle == 0.0 { 0.0 } else { interval / cycle };
        if ratio > 32767.0 {
            return Err(format!("process_filter_range: {ratio}"));
        }
        self.work.word_at(7 + count * 2)?;
        let stored_interval = real_at(&self.work, 0)?;
        let stored_count = self.work.word_at(2)?;
        let countdown = self.work.word_at(3)?;
        let used_word = self.work.word_at(4)?;
        let slot_word = self.work.word_at(5)?;
        let mut used = 0;
        let mut slot = 0;
        if memory.read(&stored_interval)?.real()?.as_f64() == interval
            && memory.read(&stored_count)?.integer()? == i64::from(count)
        {
            let remaining = memory.read(&countdown)?.integer()?;
            used = memory.read(&used_word)?.integer()? as u32;
            slot = memory.read(&slot_word)?.integer()? as u32;
            if count != 0 && (used > count || slot >= count) {
                return Err(format!("process_filter_work_invalid: ({used}, {slot})"));
            }
            if remaining > 1 && count != 0 {
                memory.read(&self.output)?.real()?;
                return memory.write(&countdown, Scalar::Int(remaining - 1));
            }
        }
        let alarms = memory.read(&self.alarms)?.integer()?;
        let mut output = Real32::new(0.0)?;
        if count != 0 {
            let sample = memory.read(&self.input)?.real()?;
            let sample_value = process_real(sample)?;
            used = (used + 1).min(count);
            let mut total = 0.0;
            for i in 0..used {
                total += if i == slot {
                    sample_value
                } else {
                    process_real(memory.read(&real_at(&self.work, 8 + 2 * i)?)?.real()?)?
                };
            }
            output = Real32::new(total / f64::from(used))?;
            memory.write(&real_at(&self.work, 8 + 2 * slot)?, Scalar::Float(sample))?;
            slot = (slot + 1) % count;
        }
        memory.write(&stored_interval, Scalar::Float(Real32::new(interval)?))?;
        memory.write(&stored_count, Scalar::Int(i64::from(count)))?;
        memory.write(&countdown, Scalar::Int((ratio + 0.5) as i64))?;
        memory.write(&used_word, Scalar::Int(i64::from(used)))?;
        memory.write(&slot_word, Scalar::Int(i64::from(slot)))?;
        memory.write(&self.output, Scalar::Float(output))?;
        memory.write(
            &self.alarms,
            Scalar::Int((alarms & !1) | i64::from(used < count)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_filters_samples_and_retains_hysteresis_through_hold_and_stop() {
        let arg = |raw, code| Arg::parse(raw, code, false).unwrap();
        let op = ProcessInput {
            input: arg("D0", "Ar32"),
            output: arg("D10", "A16"),
            constants: arg("D20", "A16"),
            tag: arg("D100", "A16"),
            hold: arg("SM816", "Abl"),
        };
        let real = |n| Scalar::Float(Real32::new(n).unwrap());
        let mut memory = Memory::default();
        for (index, value) in [100.0, 0.0, 4000.0, 0.0, 3900.0, 3800.0, 200.0, 100.0]
            .into_iter()
            .enumerate()
        {
            memory
                .write(
                    &real_at(&op.constants, 2 * index as u32).unwrap(),
                    real(value),
                )
                .unwrap();
        }
        let bw = real_at(&op.output, 0).unwrap();
        let bb = op.output.word_at(2).unwrap();
        let mode = op.tag.word_at(1).unwrap();
        let alarm = op.tag.word_at(3).unwrap();
        let inhibit = op.tag.word_at(4).unwrap();
        memory
            .write(&real_at(&op.tag, 38).unwrap(), real(0.5))
            .unwrap();
        memory.write(&bw, real(10.0)).unwrap();
        memory.write(&bb, Scalar::Int(0x80)).unwrap();
        memory.write(&mode, Scalar::Int(0x8010)).unwrap();
        memory.write(&op.hold, Scalar::Bool(true)).unwrap();
        for (input, flags, expected, sensor) in [
            (2000.0, 0x80, 30.0, 0),
            (3900.0, 0x83, 30.0, 0x200),
            (3850.0, 0x83, 30.0, 0x200),
            (3800.0, 0x80, 62.5, 0),
            (100.0, 0x85, 62.5, 0x200),
        ] {
            memory.write(&op.input, real(input)).unwrap();
            op.run(&mut memory).unwrap();
            assert_eq!(memory.read(&bw).unwrap(), real(expected));
            assert_eq!(memory.read(&bb).unwrap(), Scalar::Int(flags));
            assert_eq!(memory.read(&alarm).unwrap(), Scalar::Int(sensor));
        }
        memory.write(&inhibit, Scalar::Int(0x200)).unwrap();
        op.run(&mut memory).unwrap();
        assert_eq!(memory.read(&bb).unwrap(), Scalar::Int(0x80));
        assert_eq!(memory.read(&bw).unwrap(), real(32.5));

        // A stopped loop bypasses invalid process inputs and retains BW.
        memory
            .write(&op.input, Scalar::Float(Real32::from_bits(1).unwrap()))
            .unwrap();
        memory.write(&alarm, Scalar::Int(0x4201)).unwrap();
        op.run(&mut memory).unwrap();
        assert_eq!(memory.read(&bw).unwrap(), real(32.5));
        assert_eq!(memory.read(&mode).unwrap(), Scalar::Int(0x8008));
        assert_eq!(memory.read(&alarm).unwrap(), Scalar::Int(0x4001));

        memory.write(&alarm, Scalar::Int(0)).unwrap();
        memory.write(&op.input, real(4000.0)).unwrap();
        memory
            .write(&real_at(&op.constants, 4).unwrap(), real(0.0))
            .unwrap();
        let before = memory.digest();
        assert!(op
            .run(&mut memory)
            .unwrap_err()
            .starts_with("process_division_by_zero:"));
        assert_eq!(memory.digest(), before);

        memory
            .write(&real_at(&op.constants, 4).unwrap(), real(4000.0))
            .unwrap();
        memory.write(&op.input, real(0.0)).unwrap();
        for previous in [f64::from(f32::MIN_POSITIVE), -f64::from(f32::MIN_POSITIVE)] {
            memory.write(&bw, real(previous)).unwrap();
            op.run(&mut memory).unwrap();
            assert_eq!(memory.read(&bw).unwrap().real().unwrap().bits(), 0);
        }
        memory.write(&op.input, real(2.0_f64.powi(-127))).unwrap();
        let before = memory.digest();
        assert!(op
            .run(&mut memory)
            .unwrap_err()
            .contains("process_input_invalid"));
        assert_eq!(memory.digest(), before);
    }

    #[test]
    fn conversion_uses_the_saved_parameter_order_and_limits() {
        use Conversion::*;
        for (op, input, first, second, result) in [
            (SquareRoot, 16.0, 1.0, 2.0, 8.0),
            (SquareRoot, -4.0, -1.0, 1.0, 0.0),
            (SquareRoot, 4.0, 2.0, 1.0, 0.0),
            (Engineering, 50.0, 10.0, -10.0, 0.0),
            (Engineering, 120.0, 20.0, 10.0, 22.0),
            (InverseEngineering, 16.0, 20.0, 0.0, 80.0),
            (InverseEngineering, 16.0, 5.0, 5.0, 0.0),
        ] {
            assert_eq!(op.evaluate(input, first, second).unwrap().as_f64(), result);
        }
    }

    #[test]
    fn lead_lag_preserves_input_history_even_when_bypassed() {
        let arg = |raw, code| Arg::parse(raw, code, false).unwrap();
        let op = ProcessLeadLag {
            inputs: arg("D0", "A16"),
            output: arg("D10", "Ar32"),
            constants: arg("D20", "A16"),
            last_input: arg("D30", "Ar32"),
            cycle: arg("SD816", "Ar32"),
        };
        let real = |n| Scalar::Float(Real32::new(n).unwrap());
        let mut memory = Memory::default();
        for (raw, n) in [
            ("D0", 10.0),
            ("D10", 4.0),
            ("D20", 1.5),
            ("D22", 2.0),
            ("D30", 6.0),
            ("SD816", 0.5),
        ] {
            memory.write(&arg(raw, "Ar32"), real(n)).unwrap();
        }
        op.run(&mut memory).unwrap();
        assert_eq!(memory.read(&op.output).unwrap(), real(9.5));
        assert_eq!(memory.read(&op.last_input).unwrap(), real(10.0));
        memory.write(&arg("D0", "Ar32"), real(12.5)).unwrap();
        memory.write(&arg("D2", "A16"), Scalar::Int(1)).unwrap();
        op.run(&mut memory).unwrap();
        assert_eq!(memory.read(&op.output).unwrap(), real(12.5));
        assert_eq!(memory.read(&op.last_input).unwrap(), real(12.5));
        memory.write(&op.cycle, real(-1.0)).unwrap();
        let before = memory.digest();
        assert!(op
            .run(&mut memory)
            .unwrap_err()
            .starts_with("process_time_negative"));
        assert_eq!(memory.digest(), before);
    }

    #[test]
    fn rate_limit_uses_previous_bw_and_preserves_alarms_at_the_hysteresis_boundary() {
        let arg = |raw, code| Arg::parse(raw, code, false).unwrap();
        let cycle = arg("SD816", "Ar32");
        let op = ProcessLimiter {
            input: arg("D0", "Ar32"),
            output: arg("D10", "A16"),
            constants: arg("D20", "A16"),
            mode: LimitMode::Rate {
                cycle: cycle.clone(),
                hold_at_limit: false,
            },
            invalid_string: None,
        };
        let real = |n| Scalar::Float(Real32::new(n).unwrap());
        let mut memory = Memory::default();
        let bw = real_at(&op.output, 0).unwrap();
        let bb = op.output.word_at(2).unwrap();
        memory.write(&bw, real(40.0)).unwrap();
        memory.write(&bb, Scalar::Int(0x80)).unwrap();
        memory.write(&cycle, real(0.5)).unwrap();
        for (offset, value) in [(0, 10.0), (2, 20.0), (4, 1.0), (6, 2.0)] {
            memory
                .write(&real_at(&op.constants, offset).unwrap(), real(value))
                .unwrap();
        }
        for (input, expected, flags) in [
            (50.0, 45.0, 0x81), // exceeds +5
            (49.0, 49.0, 0x81), // +4 is exactly the hysteresis boundary
            (51.0, 51.0, 0x80),
            (41.0, 41.0, 0x82), // reaches -10
            (33.0, 33.0, 0x82), // -8 keeps BB2
            (32.0, 32.0, 0x80),
        ] {
            memory.write(&op.input, real(input)).unwrap();
            op.run(&mut memory).unwrap();
            assert_eq!(memory.read(&bw).unwrap(), real(expected));
            assert_eq!(memory.read(&bb).unwrap(), Scalar::Int(flags));
        }
        memory.write(&cycle, real(0.0)).unwrap();
        op.run(&mut memory).unwrap();
        assert_eq!(memory.read(&bb).unwrap(), Scalar::Int(0x81));
        memory
            .write(&real_at(&op.constants, 6).unwrap(), real(-1.0))
            .unwrap();
        let before = memory.digest();
        assert!(op
            .run(&mut memory)
            .unwrap_err()
            .starts_with("process_hysteresis_negative:"));
        assert_eq!(memory.digest(), before);
    }

    #[test]
    fn level_limiter_clamps_and_preserves_alarm_bits_inside_hysteresis() {
        let arg = |raw, code| Arg::parse(raw, code, false).unwrap();
        let op = ProcessLimiter {
            input: arg("D0", "Ar32"),
            output: arg("D10", "A16"),
            constants: arg("D20", "A16"),
            mode: LimitMode::Level,
            invalid_string: None,
        };
        let real = |value| Scalar::Float(Real32::new(value).unwrap());
        let bw = real_at(&op.output, 0).unwrap();
        let bb = op.output.word_at(2).unwrap();
        let mut memory = Memory::default();
        for (offset, value) in [(0, 10.0), (2, -5.0), (4, 2.0), (6, 1.0)] {
            memory
                .write(&real_at(&op.constants, offset).unwrap(), real(value))
                .unwrap();
        }
        memory.write(&bb, Scalar::Int(0x80)).unwrap();
        for (input, expected, flags) in [
            (11.0, 10.0, 0x81),
            (8.0, 8.0, 0x81),
            (7.0, 7.0, 0x80),
            (-7.0, -5.0, 0x82),
            (-4.0, -4.0, 0x82),
            (0.0, 0.0, 0x80),
            (10.0, 10.0, 0x81),
            (-5.0, -5.0, 0x82),
        ] {
            memory.write(&op.input, real(input)).unwrap();
            op.run(&mut memory).unwrap();
            assert_eq!(memory.read(&bw).unwrap(), real(expected));
            assert_eq!(memory.read(&bb).unwrap(), Scalar::Int(flags));
        }
        memory
            .write(&real_at(&op.constants, 2).unwrap(), real(11.0))
            .unwrap();
        let before = memory.digest();
        assert!(op
            .run(&mut memory)
            .unwrap_err()
            .starts_with("process_limit_order"));
        assert_eq!(memory.digest(), before);
    }

    #[test]
    fn generator_truncates_before_inverse_lookup_and_prefers_first_duplicate() {
        let points = [
            (2.0, 0.0),
            (4.0, 10.0),
            (8.0, 10.0),
            (10.0, 20.0),
            (1.0, 50.0),
        ]
        .map(|(x, y)| (Real32::new(x).unwrap(), Real32::new(y).unwrap()));
        for (input, inverse, expected) in [
            (3.0, false, 5.0),
            (11.0, false, 20.0),
            (-1.0, true, 2.0),
            (5.0, true, 3.0),
            (10.0, true, 4.0),
            (15.0, true, 9.0),
            (30.0, true, 10.0),
        ] {
            assert_eq!(
                interpolate(input, &points, inverse)
                    .unwrap()
                    .unwrap()
                    .as_f64(),
                expected
            );
        }
        assert!(interpolate(0.0, &[], false).unwrap().is_none());
    }

    #[test]
    fn filter_cycles_samples_and_resets_on_changed_parameters() {
        let arg = |raw, code| Arg::parse(raw, code, false).unwrap();
        let op = ProcessFilter {
            input: arg("D0", "Ar32"),
            output: arg("D10", "Ar32"),
            alarms: arg("D12", "A16"),
            interval: arg("D20", "Ar32"),
            count: arg("D22", "A16"),
            cycle: arg("SD816", "Ar32"),
            work: arg("D30", "A16"),
        };
        let real = |v| Scalar::Float(Real32::new(v).unwrap());
        let mut mem = Memory::default();
        mem.write(&op.interval, real(1.0)).unwrap();
        mem.write(&op.cycle, real(0.5)).unwrap();
        mem.write(&op.count, Scalar::Int(2)).unwrap();
        mem.write(&op.alarms, Scalar::Int(0x10)).unwrap();
        for (sample, expected, alarm) in [
            (2.0, 2.0, 0x11),
            (6.0, 2.0, 0x11),
            (10.0, 6.0, 0x10),
            (14.0, 6.0, 0x10),
            (18.0, 14.0, 0x10),
        ] {
            mem.write(&op.input, real(sample)).unwrap();
            op.run(&mut mem).unwrap();
            assert_eq!(mem.read(&op.output).unwrap(), real(expected));
            assert_eq!(mem.read(&op.alarms).unwrap(), Scalar::Int(alarm));
        }
        mem.write(&op.count, Scalar::Int(0)).unwrap();
        mem.write(&op.cycle, real(0.0)).unwrap();
        op.run(&mut mem).unwrap();
        assert_eq!(mem.read(&op.output).unwrap(), real(0.0));
        assert_eq!(mem.read(&op.alarms).unwrap(), Scalar::Int(0x10));
        mem.write(&op.count, Scalar::Int(1)).unwrap();
        let before = mem.digest();
        assert!(op
            .run(&mut mem)
            .unwrap_err()
            .contains("process_division_by_zero"));
        assert_eq!(before, mem.digest());
    }

    #[test]
    fn absolute_preserves_other_flags_and_rejects_subnormals_before_writing() {
        let op = ProcessAbsolute {
            input: Arg::parse("D10", "Ar32", false).unwrap(),
            magnitude: Arg::parse("D20", "Ar32", true).unwrap(),
            flags: Arg::parse("D22", "A16", true).unwrap(),
            invalid_string: None,
        };
        let mut mem = Memory::default();
        mem.write(&op.flags, Scalar::Int(0xa5ff)).unwrap();
        for (value, sign) in [(-12.25_f64, 2), (4.5, 1), (-0.0, 0), (0.0, 0)] {
            mem.write(&op.input, Scalar::Float(Real32::new(value).unwrap()))
                .unwrap();
            op.run(&mut mem).unwrap();
            assert_eq!(
                mem.read(&op.magnitude).unwrap().real().unwrap().bits(),
                (value.abs() as f32).to_bits()
            );
            assert_eq!(mem.read(&op.flags).unwrap(), Scalar::Int(0xa5fc | sign));
        }

        mem.write(&op.input, Scalar::Float(Real32::from_bits(1).unwrap()))
            .unwrap();
        let before = mem.digest();
        assert!(op
            .run(&mut mem)
            .unwrap_err()
            .contains("process_input_invalid"));
        assert_eq!(mem.digest(), before);
    }
}
