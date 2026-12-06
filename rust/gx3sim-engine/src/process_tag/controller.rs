//! Position PID, sampling PI, I-PD, batch PI, and ratio.
use super::{
    checked_ratio, mode, real, to_manual, word, Result, ALARM, ALARM2, INHIBIT, INHIBIT_ALL,
    LIMITS, LOOP_STOP, MANUAL_MODES, MODE, MV, RATE_LIMIT, TRACK,
};
use crate::memory::{Arg, Memory, Scalar};
use crate::process::process_real;
use crate::real::Real32;
use gx3sim_ir::{Instruction, LabelShapes};

const NO_DERIVATIVE: i64 = 1 | (1 << 3) | (1 << 9);
const SETTING: i64 = (1 << 5) | (1 << 8) | (1 << 10);
const DEVIATION: i64 = 1 << 2;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    Position,
    Sampling,
    Ipd,
    Batch,
    Ratio,
}

pub(crate) struct Controller {
    kind: Kind,
    input: Arg,
    output: Arg,
    constants: Arg,
    tag: Arg,
    target: Arg,
    cycle: Arg,
    tracking_enabled: Arg,
    constant_span: u32,
    tag_span: u32,
}

impl Controller {
    pub(crate) fn compile(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let (kind, constant_span, tag_span) = match i.operation.as_str() {
            "S_PIDP" => (Kind::Position, 11, 117),
            "S_SPI" => (Kind::Sampling, 5, 117),
            "S_IPD" => (Kind::Ipd, 7, 117),
            "S_BPI" => (Kind::Batch, 5, 100),
            "S_R" => (Kind::Ratio, 2, 100),
            other => return Err(format!("unsupported_process_controller: {other}")),
        };
        let real = |n: usize, writes| Arg::for_ld(&i.operands[n].operand, "Ar32", writes, labels);
        let block =
            |n: usize, writes| Arg::word_block(&i.operands[n].operand, "A16", writes, labels);
        Ok(Self {
            kind,
            input: real(0, false)?,
            output: if kind == Kind::Ratio {
                real(1, true)?
            } else {
                block(1, true)?
            },
            constants: block(2, false)?,
            tag: block(3, true)?,
            target: real(4, false)?,
            cycle: Arg::parse("SD816", "Ar32", false)?,
            tracking_enabled: Arg::parse("SD818", "A16", false)?,
            constant_span,
            tag_span,
        })
    }

    pub(crate) fn run(&self, mem: &mut Memory) -> Result<()> {
        if self.kind != Kind::Ratio {
            mem.validate_word_block(&self.output, 3)?;
        }
        mem.validate_word_block(&self.constants, self.constant_span)?;
        mem.validate_word_block(&self.tag, self.tag_span)?;
        let mut scan = Scan {
            op: self,
            mem,
            writes: Vec::new(),
        };
        if let Some(value) = scan.calculate()? {
            let dest = if self.kind == Kind::Ratio {
                self.output.clone()
            } else {
                scan.mem.block_real_arg(&self.output, 0)?
            };
            scan.writes.push((dest, Scalar::Float(Real32::new(value)?)));
        }
        for (target, value) in scan.writes {
            mem.write(&target, value)?;
        }
        Ok(())
    }
}

struct Scan<'a> {
    op: &'a Controller,
    mem: &'a Memory,
    writes: Vec<(Arg, Scalar)>,
}

impl Scan<'_> {
    fn tag(&self, offset: u32) -> Result<f64> {
        real(self.mem, &self.op.tag, offset)
    }

    fn tag_word(&self, offset: u32) -> Result<i64> {
        word(self.mem, &self.op.tag, offset)
    }

    fn constant(&self, offset: u32) -> Result<f64> {
        real(self.mem, &self.op.constants, offset)
    }

    fn constant_word(&self, offset: u32) -> Result<i64> {
        word(self.mem, &self.op.constants, offset)
    }

    fn set(&mut self, offset: u32, value: f64) -> Result<()> {
        let target = self.mem.block_real_arg(&self.op.tag, offset)?;
        self.writes
            .push((target, Scalar::Float(Real32::new(value)?)));
        Ok(())
    }

    fn set_word(&mut self, offset: u32, value: i64) -> Result<()> {
        let target = self.mem.block_word_arg(&self.op.tag, offset)?;
        self.writes.push((target, Scalar::Int(value)));
        Ok(())
    }

    fn status(&mut self, bits: i64) -> Result<()> {
        let target = self.mem.block_word_arg(&self.op.output, 2)?;
        self.writes.push((target, Scalar::Int(bits)));
        Ok(())
    }

    fn setpoint(
        &mut self,
        mode: i64,
        start: u32,
        high: f64,
        low: f64,
        cascade: bool,
    ) -> Result<f64> {
        let track = self.constant_word(start)?;
        let pattern = self.constant_word(start + 1)?;
        let span = high - low;
        if span == 0.0 {
            return Err("process_division_by_zero: engineering range".into());
        }
        let mut sv = self.tag(14)?;
        if pattern & 1 == 0 {
            if mode & SETTING != 0 {
                if cascade {
                    let input = process_real(self.mem.read(&self.op.target)?.real()?)?;
                    sv = Real32::new(span * input / 100.0 + low)?.as_f64();
                    self.set(14, sv)?;
                }
            } else if track & 1 != 0 {
                if pattern & 2 == 0 {
                    if self.op.kind != Kind::Position {
                        return Err(format!("process_tracking_upper_loop: {pattern:x}"));
                    }
                    self.writes
                        .push(self.mem.upper_tracking_flag(&self.op.target)?);
                }
                self.writes.push((
                    self.op.target.clone(),
                    Scalar::Float(Real32::new((sv - low) * 100.0 / span)?),
                ));
            }
        }
        Ok(sv)
    }

    fn ratio(&mut self, mode: i64) -> Result<f64> {
        let high = self.tag(52)?;
        let low = self.tag(54)?;
        let target = self.setpoint(mode, 0, high, low, true)?;
        let rate = self.tag(50)?;
        let previous = self.tag(98)?;
        let change = target - self.tag(56)?;
        let ratio = if change >= rate {
            previous + rate
        } else if change <= -rate {
            previous - rate
        } else {
            target
        };
        self.set(56, ratio)?;
        self.set(98, ratio)?;
        let input = process_real(self.mem.read(&self.op.input)?.real()?)?;
        Ok((ratio - low) / (high - low) * input + self.tag(16)?)
    }

    fn active(&mut self, ct: f64, cycle: f64) -> Result<Option<bool>> {
        let ticks = (checked_ratio(ct, cycle)? + 0.5) as i64;
        let flag = self.tag_word(96)?;
        let count = self.tag_word(97)?;
        if self.op.kind == Kind::Sampling {
            let ratio = checked_ratio(self.tag(56)?, cycle)?;
            if ratio < 1.0 {
                return Ok(None);
            }
            let total = (ratio + 0.5) as i64;
            let remaining = if flag == 0 || count == 0 || count > total {
                total
            } else {
                count
            };
            let hold = (total - ticks).max(0);
            self.set_word(96, 1)?;
            self.set_word(97, remaining - 1)?;
            self.set_word(98, (remaining - hold - 1).max(0))?;
            self.set_word(99, hold.min(remaining - 1))?;
            return Ok(Some(remaining > hold));
        }
        let active = flag == 0 || count <= 1;
        self.set_word(96, 1)?;
        self.set_word(97, if active { ticks } else { count - 1 })?;
        Ok(Some(active))
    }

    fn position_output(
        &mut self,
        mode: i64,
        alarm: i64,
        inhibit: i64,
        bb: i64,
        target: f64,
        reached: bool,
    ) -> Result<f64> {
        let mut mv = self.tag(MV)?;
        let alarm2 = self.tag_word(ALARM2)? & !6;
        let mut alarm = alarm & !LIMITS;
        let mut bb = bb & !0x1d;
        if mode & MANUAL_MODES != 0 {
            self.set_word(ALARM2, alarm2)?;
            if self.mem.read(&self.op.tracking_enabled)?.integer()? & 1 != 0 {
                self.set_word(INHIBIT, inhibit | TRACK)?;
            }
        } else {
            let high = self.tag(18)?;
            let low = self.tag(20)?;
            let rate = self.tag(48)?;
            if high < low || rate < 0.0 {
                return Err(format!(
                    "process_output_invalid_limits: {high}, {low}, {rate}"
                ));
            }
            let limited = target.min(mv + rate).max(mv - rate);
            let upper = limited > high;
            let lower = limited < low;
            mv = limited.min(high).max(low);
            self.set(MV, mv)?;
            if reached {
                self.set_word(
                    ALARM2,
                    alarm2 | i64::from(upper) << 1 | i64::from(lower) << 2,
                )?;
            }
            for (active, flag, index) in [
                (upper, 2, 2),
                (lower, 1, 3),
                (limited != target, RATE_LIMIT, 4),
            ] {
                if active && inhibit & (INHIBIT_ALL | flag) == 0 {
                    alarm |= flag;
                    bb |= 1 << index;
                }
            }
        }
        self.set_word(ALARM, alarm)?;
        self.status(bb | i64::from(bb & 0x1e != 0))?;
        let high = self.constant(7)?;
        let low = self.constant(9)?;
        Ok((high - low) * mv / 100.0 + low)
    }

    fn stopped(&mut self, mode: i64, alarm: i64) -> Result<Option<f64>> {
        self.set_word(MODE, to_manual(mode))?;
        if self.op.kind == Kind::Ratio {
            return Ok(None);
        }
        let status = word(self.mem, &self.op.output, 2)?;
        if self.op.kind == Kind::Position {
            self.set_word(ALARM, alarm & !(7 | RATE_LIMIT))?;
            self.set_word(ALARM2, self.tag_word(ALARM2)? & !6)?;
            self.status(status & !31)?;
            return Ok(None);
        }
        self.set_word(ALARM, alarm & !DEVIATION)?;
        self.status(status & !1)?;
        Ok(Some(0.0))
    }

    fn calculate(&mut self) -> Result<Option<f64>> {
        let kind = self.op.kind;
        let word_mode = self.tag_word(MODE)?;
        let mut alarm = self.tag_word(ALARM)?;
        if alarm & LOOP_STOP != 0 {
            return self.stopped(word_mode, alarm);
        }
        let mode = mode(word_mode)?;
        let ct = self.tag(46)?;
        let cycle = process_real(self.mem.read(&self.op.cycle)?.real()?)?;
        let Some(active) = self.active(ct, cycle)? else {
            return Ok(None);
        };
        if !active && !matches!(kind, Kind::Sampling | Kind::Position) {
            return Ok(Some(0.0));
        }
        if kind == Kind::Ratio {
            return self.ratio(mode).map(Some);
        }
        let mut bb = word(self.mem, &self.op.output, 2)?;
        let mut inhibit = self.tag_word(INHIBIT)?;
        if kind == Kind::Position && !active {
            return self
                .position_output(mode, alarm, inhibit, bb, self.tag(MV)?, false)
                .map(Some);
        }
        let start = if matches!(kind, Kind::Ipd | Kind::Position) {
            4
        } else {
            2
        };
        let high = self.tag(22)?;
        let low = self.tag(24)?;
        let sv = self.setpoint(mode, start + 1, high, low, active)?;
        let sign = if self.constant_word(start)? & 1 != 0 {
            1.0
        } else {
            -1.0
        };
        let pv = process_real(self.mem.read(&self.op.input)?.real()?)?;
        let dv = if active {
            let value = sign * (pv - (sv - low) * 100.0 / (high - low));
            self.set(16, value)?;
            value
        } else {
            self.tag(16)?
        };
        let alarm_bit = if kind == Kind::Position { 2 } else { 1 };
        let limit = self.tag(50)?;
        let hysteresis = self.constant(start - 2)?;
        let mut large = alarm & DEVIATION != 0;
        if dv.abs() > limit {
            large = true;
        } else if dv.abs() <= limit - hysteresis {
            large = false;
        }
        large &= inhibit & (INHIBIT_ALL | DEVIATION) == 0;
        alarm = (alarm & !DEVIATION) | i64::from(large) << 2;
        bb = (bb & !alarm_bit) | if large { alarm_bit } else { 0 };
        self.set_word(ALARM, alarm)?;
        self.status(bb)?;
        if !active {
            return Ok(Some(0.0));
        }
        let gap = self.tag(58)?;
        let gg = self.tag(60)?;
        let gain = self.tag(52)?
            * if dv.abs() <= gap {
                gg
            } else {
                if dv == 0.0 {
                    return Err("process_division_by_zero: gap gain".into());
                }
                1.0 - (1.0 - gg) * gap / dv.abs()
            };
        let ti = self.tag(54)?;
        if kind == Kind::Batch {
            let integral = if ti == 0.0 || alarm & 3 != 0 {
                self.tag(98)?
            } else {
                let cumulative = self.tag(56)? + dv;
                let integral = ct * cumulative / ti;
                self.set(56, cumulative)?;
                self.set(98, integral)?;
                integral
            };
            return Ok(Some(gain * cycle * (dv + integral)));
        }
        let period = if kind == Kind::Sampling { cycle } else { ct };
        let mut integral = if ti == 0.0 { 0.0 } else { period * dv / ti };
        let alarm2 = self.tag_word(ALARM2)?;
        if kind == Kind::Position {
            if mode & NO_DERIVATIVE != 0
                || alarm2 & 2 != 0 && integral > 0.0
                || alarm2 & 4 != 0 && integral < 0.0
            {
                integral = 0.0;
            }
        } else if alarm2 & 3 != 0 {
            let mv = self.tag(62)?;
            if mv > self.tag(18)? && integral > 0.0 || mv < self.tag(20)? && integral < 0.0 {
                integral = 0.0;
            }
        }
        if kind == Kind::Sampling {
            let previous = self.tag(100)?;
            self.set(100, dv)?;
            return Ok(Some(gain * (dv - previous + integral)));
        }
        let previous = self.tag(104)?;
        let change = sign * (pv - previous);
        self.set(104, pv)?;
        self.set(106, previous)?;
        let mut difference = change;
        if kind == Kind::Ipd {
            let older = self.tag(106)?;
            difference -= sign * (previous - older);
            self.set(108, older)?;
        }
        let td = self.tag(56)?;
        let derivative = if td == 0.0 || mode & NO_DERIVATIVE != 0 {
            0.0
        } else {
            let md = self.constant(0)?;
            let denominator = md * ct + td;
            if denominator == 0.0 {
                return Err("process_division_by_zero: derivative".into());
            }
            let previous = self.tag(102)?;
            previous + md * td / denominator * (difference - ct * previous / td)
        };
        self.set(102, derivative)?;
        if kind == Kind::Ipd {
            return Ok(Some(gain * (integral + change + derivative)));
        }
        let mut last = self.tag(100)?;
        if mode & NO_DERIVATIVE == 0
            && inhibit & TRACK != 0
            && self.mem.read(&self.op.tracking_enabled)?.integer()? & 1 != 0
        {
            if gain == 0.0 {
                return Err("process_division_by_zero: PIDP gain".into());
            }
            last = self.tag(MV)? / gain - dv - derivative;
            inhibit &= !TRACK;
            self.set_word(INHIBIT, inhibit)?;
        }
        self.set(100, last + integral)?;
        self.position_output(
            mode,
            alarm,
            inhibit,
            bb,
            gain * (dv + last + integral + derivative),
            true,
        )
        .map(Some)
    }
}
