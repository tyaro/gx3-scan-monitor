//! S.AT1 step-response auto-tuning (SH-081749ENG §21.8), including the
//! countdowns and the end of the tuning in the CPU simulator of GX Works3.
use crate::memory::{Arg, Memory, Scalar};
use crate::process::{checked_process_reals, count_period, process_real, read_process_reals};
use crate::real::Real32;
use gx3sim_ir::{Instruction, LabelShapes};

type Result<T> = std::result::Result<T, String>;
const DONE: i64 = 1 << 15;
const ALARM: i64 = 1;
const TAG_REALS: [u32; 10] = [12, 18, 20, 52, 54, 56, 70, 72, 74, 76];
const WORK_REALS: [u32; 7] = [8, 10, 12, 14, 16, 18, 20];
const SAMPLE: usize = 0;
const TIMEOUT: usize = 2;
const AFTER_RAMP: usize = 4;
const STEP_SET: usize = 6;
const COUNTER: usize = 7;

pub(crate) struct ProcessAutoTune {
    input: Arg,
    bb: Arg,
    action: Arg,
    tag: Arg,
    work: Arg,
    cycle: Arg,
}

impl ProcessAutoTune {
    pub(crate) fn compile(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let block = |index: usize, target, count: u32| -> Result<Arg> {
            let base = Arg::word_block(&i.operands[index].operand, "A16", target, labels)?;
            base.word_at(count - 1)?;
            Ok(base)
        };
        Ok(Self {
            input: block(0, false, 3)?,
            bb: Arg::for_ld(&i.operands[1].operand, "A16", true, labels)?,
            action: Arg::for_ld(&i.operands[2].operand, "A16", false, labels)?,
            tag: block(3, true, 78)?,
            work: block(4, true, 22)?,
            cycle: Arg::parse("SD816", "Ar32", false)?,
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        for (base, size) in [(&self.input, 3), (&self.tag, 78), (&self.work, 22)] {
            memory.validate_word_block(base, size)?;
        }
        let word = |base, offset| {
            memory
                .read(&memory.block_word_arg(base, offset)?)?
                .integer()
        };
        let mut flags = [0; 8];
        for (index, flag) in flags.iter_mut().enumerate() {
            *flag = word(&self.work, index as u32)?;
        }
        let tag = read_process_reals(memory, &self.tag, TAG_REALS)?;
        let stored = read_process_reals(memory, &self.work, WORK_REALS)?;
        let state = State {
            tag,
            stored,
            flags,
            mode: word(&self.tag, 1)?,
            alarm: word(&self.tag, 3)?,
            input: memory.read_block_real(&self.input, 0)?,
            start: word(&self.input, 2)? & 1 != 0,
            direct: memory.read(&self.action)?.integer()? & 1 != 0,
            bb: memory.read(&self.bb)?.integer()?,
            cycle: memory.read(&self.cycle)?.real()?,
        };
        let updates = state.evaluate()?;
        // Resolve all output addresses against the old pointer values, even
        // when BB or a tag write aliases the pointer of the work block.
        let mut writes = Vec::new();
        for (base, updates) in [(&self.tag, updates.tag), (&self.work, updates.work)] {
            for (offset, value) in updates {
                let dest = match value {
                    Scalar::Float(_) => memory.block_real_arg(base, offset)?,
                    _ => memory.block_word_arg(base, offset)?,
                };
                writes.push((dest, value));
            }
        }
        memory.write(&self.bb, Scalar::Int(updates.bb))?;
        for (dest, value) in writes {
            memory.write(&dest, value)?;
        }
        Ok(())
    }
}

struct State {
    tag: [Real32; 10],
    stored: [Real32; 7],
    flags: [i64; 8],
    mode: i64,
    alarm: i64,
    input: Real32,
    start: bool,
    direct: bool,
    bb: i64,
    cycle: Real32,
}

struct Updates {
    bb: i64,
    tag: Vec<(u32, Scalar)>,
    work: Vec<(u32, Scalar)>,
}

impl Updates {
    // The after-ramp counter can be decremented then restarted on the same
    // call. Keep Python's first-write order in case destination blocks overlap.
    fn flag(&mut self, index: usize, value: i64) {
        let offset = index as u32;
        let value = Scalar::Int(value);
        if let Some((_, previous)) = self.work.iter_mut().find(|(key, _)| *key == offset) {
            *previous = value;
        } else {
            self.work.push((offset, value));
        }
    }

    fn reached(&mut self, flags: &[i64; 8], index: usize, count: i64) -> bool {
        let (flag, left, ends) = count_period(flags[index], flags[index + 1], count);
        self.flag(index, flag);
        self.flag(index + 1, left);
        ends
    }
}

fn real(value: f64) -> Result<Scalar> {
    Real32::new(value).map(Scalar::Float)
}

impl State {
    fn withdraw(&self, result: &mut Updates) -> Result<()> {
        if self.flags[STEP_SET] != 0 {
            result.tag.push((
                12,
                real(process_real(self.tag[0])? - process_real(self.tag[6])?)?,
            ));
            result.flag(STEP_SET, 0);
        }
        Ok(())
    }

    /// Every end with an alarm also sets the summary bit. It was compared for the timeout.
    fn evaluate(&self) -> Result<Updates> {
        let mut result = self.step()?;
        if result.bb & DONE != 0 && self.bb & DONE == 0 && result.bb & 0xfe != 0 {
            result.bb |= ALARM;
        }
        Ok(result)
    }

    /// The timeout and the identification take the step back and clear the flags, with the sampling countdown.
    fn finish(&self, result: &mut Updates) -> Result<()> {
        result.bb |= DONE;
        self.withdraw(result)?;
        for index in [SAMPLE, SAMPLE + 1, TIMEOUT, AFTER_RAMP] {
            result.flag(index, 0);
        }
        Ok(())
    }

    fn step(&self) -> Result<Updates> {
        let mut result = Updates {
            bb: self.bb,
            tag: Vec::new(),
            work: Vec::new(),
        };
        if !self.start {
            if self.bb & DONE != 0 {
                result.bb &= !DONE;
            } else {
                self.withdraw(&mut result)?;
                result.bb &= !0xff;
            }
            return Ok(result);
        }
        if self.bb & DONE != 0 {
            return Ok(result);
        }
        if self.alarm & (1 << 14) != 0 {
            self.withdraw(&mut result)?;
            result.bb |= DONE;
            return Ok(result);
        }
        if (self.mode & 0x07ff).count_ones() != 1 {
            return Err(format!("process_mode_invalid: {:#x}", self.mode));
        }
        if self.mode & (1 | 1 << 3 | 1 << 6 | 1 << 9) == 0 {
            self.withdraw(&mut result)?;
            result.bb |= DONE | 1 << 6;
            return Ok(result);
        }
        if self.alarm & (1 << 6 | 1 << 8) != 0 {
            result.bb |= DONE | 1 << 1;
            return Ok(result);
        }
        if self.alarm & (1 << 5 | 1 << 7) != 0 {
            result.bb |= DONE | 1 << 2;
            return Ok(result);
        }

        let [mv, high, low, _p, i, d, step, period, timeout, after_ramp] =
            checked_process_reals(self.tag)?;
        let cycle = process_real(self.cycle)?;
        if [period, timeout, after_ramp, cycle]
            .iter()
            .any(|t| *t < 0.0)
        {
            return Err(format!(
                "process_time_negative: {period} / {timeout} / {after_ramp} / {cycle}"
            ));
        }
        if cycle == 0.0 {
            return Err(format!("process_division_by_zero: {cycle}"));
        }
        let count = |time| {
            let ratio: f64 = time / cycle;
            if ratio > 32767.0 {
                return Err(format!("process_count_range: {ratio}"));
            }
            Ok((ratio + 0.5) as i64)
        };
        let (sample_count, timeout_count, after_count) =
            (count(period)?, count(timeout)?, count(after_ramp)?);
        if result.reached(&self.flags, TIMEOUT, timeout_count) {
            result.bb |= 1 << 5;
            self.finish(&mut result)?;
            return Ok(result);
        }

        let [pv0, last, peak, peak_count, peak_pv, _, _] = checked_process_reals(self.stored)?;
        if self.flags[AFTER_RAMP] != 0 && result.reached(&self.flags, AFTER_RAMP, after_count) {
            if period == 0.0 {
                return Err("process_division_by_zero: AT1ST".into());
            }
            let slope = peak / period;
            let speed = slope.abs() / 100.0;
            self.finish(&mut result)?;
            if speed == 0.0 {
                result.bb |= 1 << 7;
                result.work.push((18, real(speed)?));
            } else {
                let intercept = peak_pv - slope * peak_count * period;
                let dead = (pv0 - intercept) / slope;
                if dead <= 0.0 {
                    result.bb |= 1 << 7;
                } else {
                    // In single precision like the CPU, whose P was compared to the last bit.
                    let k = step.abs() as f32 / 100.0 / (speed as f32 * dead as f32);
                    let k = f64::from(k);
                    let constants = if i <= 0.0 {
                        [k, 0.0, 0.0]
                    } else if d <= 0.0 {
                        [0.9 * k, 3.33 * dead, 0.0]
                    } else {
                        [1.2 * k, 2.0 * dead, 0.5 * dead]
                    };
                    for (offset, value) in [52, 54, 56].into_iter().zip(constants) {
                        result.tag.push((offset, real(value)?));
                    }
                }
                result.work.push((18, real(speed)?));
                result.work.push((20, real(dead)?));
            }
            return Ok(result);
        }

        if self.flags[STEP_SET] == 0 {
            let output = mv + step;
            if output > high {
                result.bb |= DONE | 1 << 3;
            } else if output < low {
                result.bb |= DONE | 1 << 4;
            } else {
                result.tag.push((12, real(output)?));
                result.flag(STEP_SET, 1);
                result.flag(COUNTER, 0);
                let input = process_real(self.input)?;
                for offset in WORK_REALS {
                    result
                        .work
                        .push((offset, real(if offset <= 10 { input } else { 0.0 })?));
                }
                result.bb &= !(1 << 3 | 1 << 4);
            }
            return Ok(result);
        }

        if result.reached(&self.flags, SAMPLE, sample_count) {
            let counter = (self.flags[COUNTER] + 1) & 0xffff;
            result.flag(COUNTER, counter);
            let input = process_real(self.input)?;
            let ramp = input - last;
            result.work.push((10, real(input)?));
            let rising = self.direct == (step < 0.0);
            if (rising && peak <= ramp) || (!rising && peak >= ramp) {
                for (offset, value) in [(12, ramp), (14, counter as f64), (16, input)] {
                    result.work.push((offset, real(value)?));
                }
                result.flag(AFTER_RAMP, 1);
                result.flag(AFTER_RAMP + 1, after_count);
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arg(raw: &str, ty: &str) -> Arg {
        Arg::parse(raw, ty, false).unwrap()
    }

    fn fixture() -> (ProcessAutoTune, Memory) {
        let op = ProcessAutoTune {
            input: arg("D0", "A16"),
            bb: arg("D3", "A16"),
            action: arg("D4", "A16"),
            tag: arg("D100", "A16"),
            work: arg("D200", "A16"),
            cycle: arg("SD816", "Ar32"),
        };
        let mut mem = Memory::default();
        for (offset, value) in TAG_REALS
            .into_iter()
            .zip([40.0, 100.0, 0.0, 1.0, 10.0, 5.0, 10.0, 1.0, 100.0, 3.0])
        {
            set_real(&mut mem, 100 + offset, value);
        }
        mem.write(&arg("D101", "A16"), Scalar::Int(8)).unwrap();
        mem.write(&arg("D2", "A16"), Scalar::Int(1)).unwrap();
        mem.write(&op.cycle, real(1.0).unwrap()).unwrap();
        (op, mem)
    }

    fn set_real(mem: &mut Memory, address: u32, value: f64) {
        mem.write(&arg(&format!("D{address}"), "Ar32"), real(value).unwrap())
            .unwrap();
    }

    fn read(mem: &Memory, address: u32, ty: &str) -> Scalar {
        mem.read(&arg(&format!("D{address}"), ty)).unwrap()
    }

    #[test]
    fn identifies_pid_from_the_sampled_ramp_then_withdraws_the_step() {
        let (op, mut mem) = fixture();
        // The step goes out in the first call. The period of one call samples in each of the others.
        for pv in [20.0, 20.0, 22.0, 26.0, 28.0, 29.0] {
            set_real(&mut mem, 0, pv);
            op.run(&mut mem).unwrap();
            assert_eq!(read(&mem, 3, "A16"), Scalar::Int(0));
            assert_eq!(read(&mem, 112, "Ar32"), real(50.0).unwrap());
        }
        for (offset, value) in [(12, 4.0), (14, 3.0), (16, 26.0)] {
            assert_eq!(read(&mem, 200 + offset, "Ar32"), real(value).unwrap());
        }
        set_real(&mut mem, 0, 29.5);
        op.run(&mut mem).unwrap();
        assert_eq!(read(&mem, 3, "A16"), Scalar::Int(DONE));
        for (address, value) in [
            (112, 40.0),
            (152, 2.0),
            (154, 3.0),
            (156, 0.75),
            (218, 0.04),
            (220, 1.5),
        ] {
            assert_eq!(read(&mem, address, "Ar32"), real(value).unwrap());
        }
        assert_eq!(read(&mem, 206, "A16"), Scalar::Int(0));
    }

    #[test]
    fn timeout_takes_the_step_back_and_clears_the_flags() {
        let (op, mut mem) = fixture();
        set_real(&mut mem, 174, 3.0);
        for (bb, mv, flag) in [(0, 50.0, 1), (0, 50.0, 1), (DONE | ALARM | 1 << 5, 40.0, 0)] {
            op.run(&mut mem).unwrap();
            assert_eq!(read(&mem, 3, "A16"), Scalar::Int(bb));
            assert_eq!(read(&mem, 112, "Ar32"), real(mv).unwrap());
            for address in [202, 206] {
                assert_eq!(read(&mem, address, "A16"), Scalar::Int(flag));
            }
        }
        mem.write(&arg("D2", "A16"), Scalar::Int(0)).unwrap();
        for (bb, mv) in [(ALARM | 1 << 5, 40.0), (0, 40.0)] {
            op.run(&mut mem).unwrap();
            assert_eq!(read(&mem, 3, "A16"), Scalar::Int(bb));
            assert_eq!(read(&mem, 112, "Ar32"), real(mv).unwrap());
        }
    }

    #[test]
    fn identification_division_error_leaves_countdown_unwritten() {
        let (op, mut mem) = fixture();
        for (addr, value) in [(202, 1), (203, 12), (204, 1), (205, 1)] {
            mem.write(&arg(&format!("D{addr}"), "A16"), Scalar::Int(value))
                .unwrap();
        }
        set_real(&mut mem, 172, 0.0);
        assert_eq!(
            op.run(&mut mem).unwrap_err(),
            "process_division_by_zero: AT1ST"
        );
        assert_eq!(read(&mem, 203, "A16"), Scalar::Int(12));
        assert_eq!(read(&mem, 3, "A16"), Scalar::Int(0));
    }
}
