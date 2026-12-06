//! Scan-local tag utility models. Their persistent state lives in the tag.
use crate::memory::{Arg, Memory, Scalar};
use crate::process::process_real;
use crate::real::Real32;
use gx3sim_ir::{Instruction, LabelShapes};

mod controller;
pub(crate) use controller::Controller;

type Result<T> = std::result::Result<T, String>;
const EMPTY: &str = r#"c{s=String:v=:t=""}"#;

const MODE: u32 = 1;
const ALARM: u32 = 3;
const INHIBIT: u32 = 4;
const MV: u32 = 12;
const LOOP_STOP: i64 = 1 << 14;
const SENSOR: i64 = 1 << 9;
const MANUAL: i64 = 1 << 3;
const MODE_BITS: i64 = 0x7ff;
const MANUAL_MODES: i64 = 0x249;
const RATE_LIMIT: i64 = 1 << 11;
const LIMITS: i64 = RATE_LIMIT | 3;
const INHIBIT_ALL: i64 = 1 << 15;
const TRACK: i64 = 1 << 13;
const ALARM2: u32 = 116;
const DUTY_FLAG: u32 = 118;
const DUTY_COUNT: u32 = 119;
const DUTY_PHASE: u32 = 120;
const DUTY_ON: u32 = 121;

enum Kind {
    ManualOut,
    Out,
    Batch,
    PulseTotal,
    Pattern,
    Selector,
    IncrementalOut,
    Duty,
    TwoPosition,
    ThreePosition,
}

pub(crate) struct ProcessTag {
    kind: Kind,
    args: Vec<Option<Arg>>,
    spans: [u32; 4],
    cycle: Arg,
    sensor_stop: Arg,
    invalid_string: Option<String>,
}

impl ProcessTag {
    pub(crate) fn compile(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let (kind, spans) = match i.operation.as_str() {
            "S_MOUT" => (Kind::ManualOut, [0, 0, 4, 14]),
            "S_OUT2" => (Kind::Out, [0, 3, 4, 50]),
            "S_BC" => (Kind::Batch, [0, 2, 0, 128]),
            "S_PSUM" => (Kind::PulseTotal, [3, 4, 5, 118]),
            "S_PGS" => (Kind::Pattern, [0, 3, 0, 86]),
            "S_SEL" => (Kind::Selector, [0, 3, 6, 50]),
            "S_OUT1" => (Kind::IncrementalOut, [0, 3, 0, 117]),
            "S_DUTY" => (Kind::Duty, [0, 2, 0, 122]),
            "S_ONF2" => (Kind::TwoPosition, [0, 3, 3, 98]),
            "S_ONF3" => (Kind::ThreePosition, [0, 3, 3, 98]),
            other => return Err(format!("unsupported_process_tag: {other}")),
        };
        let mut invalid_string = None;
        let args = i
            .operands
            .iter()
            .enumerate()
            .map(|(index, operand)| {
                let raw = &operand.operand;
                let writes = matches!(index, 1 | 3);
                match operand.type_code.as_str() {
                    "Ass" => {
                        if raw != EMPTY {
                            invalid_string = Some(raw.clone());
                        }
                        Ok(None)
                    }
                    "A16" => Arg::word_block(raw, "A16", writes, labels).map(Some),
                    code => Arg::for_ld(raw, code, writes, labels).map(Some),
                }
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            kind,
            args,
            spans,
            cycle: Arg::parse("SD816", "Ar32", false)?,
            sensor_stop: Arg::parse("SM817", "Abl", false)?,
            invalid_string,
        })
    }

    fn arg(&self, index: usize) -> &Arg {
        self.args[index].as_ref().unwrap()
    }

    pub(crate) fn run(&self, mem: &mut Memory) -> Result<()> {
        for (index, count) in self.spans.into_iter().enumerate() {
            if count != 0 {
                mem.validate_word_block(self.arg(index), count)?;
            }
        }
        if let Some(raw) = &self.invalid_string {
            return Err(format!("process_string_not_empty: {raw}"));
        }
        match self.kind {
            Kind::ManualOut => self.manual_out(mem),
            Kind::Out => self.out(mem),
            Kind::Batch => self.batch(mem),
            Kind::PulseTotal => self.pulse_total(mem),
            Kind::Pattern => self.pattern(mem),
            Kind::Selector => self.selector(mem),
            Kind::IncrementalOut => self.incremental_out(mem, false),
            Kind::Duty => self.incremental_out(mem, true),
            Kind::TwoPosition => self.on_off(mem, false),
            Kind::ThreePosition => self.on_off(mem, true),
        }
    }

    fn incremental_out(&self, mem: &mut Memory, duty: bool) -> Result<()> {
        let output = self.arg(1);
        let tag = self.arg(3);
        let alarm_index = if duty { 1 } else { 2 };
        let mut status = word(mem, output, alarm_index)? & !0xf;
        let mode_word = word(mem, tag, MODE)?;
        let alarm = word(mem, tag, ALARM)?;
        let inhibit = word(mem, tag, INHIBIT)?;
        let alarm2 = word(mem, tag, ALARM2)? & !0b110;
        let cleared = alarm & !LIMITS;
        let stopped = alarm & LOOP_STOP != 0;
        let input = mem.read(self.arg(0))?.real()?;
        let values = [MV, 18, 20, 48, 54, 62].map(|offset| mem.read_block_real(tag, offset));
        let [mv, high, low, rate, integral, previous] = values;
        let [mv, high, low, rate, integral, previous] =
            [mv?, high?, low?, rate?, integral?, previous?];
        let cycle = mem.read(&self.cycle)?.real()?;
        let mut updates = Vec::new();
        let mut tracking = false;
        let mut value = None;
        if stopped {
            updates.extend([
                (ALARM, Scalar::Int(cleared)),
                (ALARM2, Scalar::Int(alarm2)),
                (MODE, Scalar::Int(to_manual(mode_word))),
            ]);
        } else if mode(mode_word)? & MANUAL_MODES != 0 {
            updates.extend([
                (ALARM, Scalar::Int(cleared)),
                (ALARM2, Scalar::Int(alarm2)),
                (INHIBIT, Scalar::Int(inhibit | TRACK)),
            ]);
            value = Some(process_real(mv)?);
        } else if alarm & SENSOR == 0 || !mem.read(&self.sensor_stop)?.bit()? {
            let [mv, high, low, rate, integral, previous] =
                [mv, high, low, rate, integral, previous].map(process_real);
            let (mv, high, low, rate, integral, previous) =
                (mv?, high?, low?, rate?, integral?, previous?);
            tracking = inhibit & TRACK != 0;
            let mut target = if tracking {
                mv
            } else {
                previous + process_real(input)?
            };
            let (limited, alarms, bits) = output_limits(target, mv, high, low, rate, inhibit)?;
            let prelimit = target.min(mv + rate).max(mv - rate);
            let upper = prelimit > high;
            let lower = prelimit < low;
            status |= bits;
            if integral != 0.0 && (upper || lower) {
                let ratio = process_real(cycle)? / integral;
                if ratio <= 1.0 {
                    target += ratio * (limited - target);
                }
            }
            updates.extend([
                (ALARM, Scalar::Int(cleared | alarms)),
                (
                    ALARM2,
                    Scalar::Int(alarm2 | (i64::from(upper) << 1) | (i64::from(lower) << 2)),
                ),
                (INHIBIT, Scalar::Int(inhibit & !TRACK)),
                (MV, Scalar::Float(Real32::new(limited)?)),
                (62, Scalar::Float(Real32::new(target)?)),
            ]);
            value = Some(limited);
        }
        if duty {
            if value.is_some() || stopped {
                let ratio = checked_ratio(real(mem, tag, 68)?, process_real(cycle)?)?;
                let flag = word(mem, tag, DUTY_FLAG)?;
                let mut count = word(mem, tag, DUTY_COUNT)?;
                let mut phase = word(mem, tag, DUTY_PHASE)?;
                let mut on = word(mem, tag, DUTY_ON)?;
                if flag == 0 || count <= 1 {
                    count = (ratio + 0.5) as i64;
                    phase = 0;
                    if let Some(mv) = value {
                        on = (ratio * mv.clamp(0.0, 100.0) / 100.0 + 0.5) as i64;
                    }
                } else {
                    count -= 1;
                    phase += 1;
                }
                updates.extend([
                    (DUTY_FLAG, Scalar::Int(1)),
                    (DUTY_COUNT, Scalar::Int(count)),
                    (DUTY_PHASE, Scalar::Int(phase)),
                    (DUTY_ON, Scalar::Int(on)),
                ]);
                let current = word(mem, output, 0)?;
                put_word(mem, output, 0, (current & !1) | i64::from(phase < on))?;
            }
        } else if let Some(value) = value {
            mem.validate_word_block(self.arg(2), 4)?;
            put_real(mem, output, 0, self.scaled(mem, value)?)?;
        }
        put_word(mem, output, alarm_index, status)?;
        for (offset, value) in updates {
            write_tag(mem, tag, offset, value)?;
        }
        if tracking {
            mem.write(self.arg(0), Scalar::Float(Real32::new(0.0)?))?;
        }
        Ok(())
    }

    fn on_off(&self, mem: &mut Memory, three: bool) -> Result<()> {
        let output = self.arg(1);
        let settings = self.arg(2);
        let tag = self.arg(3);
        let mode_word = word(mem, tag, MODE)?;
        let mask = if three { 3 } else { 1 };
        let status = word(mem, output, 2)? & !mask;
        if word(mem, tag, ALARM)? & LOOP_STOP != 0 {
            put_word(mem, tag, MODE, to_manual(mode_word))?;
            return put_word(mem, output, 2, status);
        }
        let mode = mode(mode_word)?;
        let cycle = process_real(mem.read(&self.cycle)?.real()?)?;
        let ratio = checked_ratio(real(mem, tag, 46)?, cycle)?;
        let manual = mode & MANUAL_MODES != 0;
        let remaining = word(mem, tag, 97)?;
        let mut writes = Vec::new();
        let value = if word(mem, tag, 96)? != 0 && remaining > 1 {
            if !manual {
                return put_word(mem, tag, 97, remaining - 1);
            }
            writes.push((mem.block_word_arg(tag, 97)?, Scalar::Int(remaining - 1)));
            real(mem, tag, MV)?
        } else {
            writes.extend([
                (mem.block_word_arg(tag, 96)?, Scalar::Int(1)),
                (
                    mem.block_word_arg(tag, 97)?,
                    Scalar::Int((ratio + 0.5) as i64),
                ),
            ]);
            let action = word(mem, settings, 0)?;
            let track = word(mem, settings, 1)?;
            let pattern = word(mem, settings, 2)?;
            let high = real(mem, tag, 22)?;
            let low = real(mem, tag, 24)?;
            if high == low {
                return Err("process_division_by_zero: RH - RL".into());
            }
            let used = pattern & 1 == 0;
            let cascade = mode & ((1 << 5) | (1 << 8) | (1 << 10)) != 0;
            let mut sv = real(mem, tag, 14)?;
            if used && cascade {
                let e2 = process_real(mem.read(self.arg(4))?.real()?)?;
                let new = Real32::new(low + (high - low) * e2 / 100.0)?;
                writes.push((mem.block_real_arg(tag, 14)?, Scalar::Float(new)));
                sv = new.as_f64();
            }
            let percent = (sv - low) * 100.0 / (high - low);
            if used && track & 1 != 0 && !cascade {
                writes.push((self.arg(4).clone(), Scalar::Float(Real32::new(percent)?)));
                if pattern & 2 == 0 {
                    writes.push(mem.upper_tracking_flag(self.arg(4))?);
                }
            }
            let pv = process_real(mem.read(self.arg(0))?.real()?)?;
            let difference = Real32::new(if action & 1 != 0 {
                pv - percent
            } else {
                percent - pv
            })?;
            writes.push((mem.block_real_arg(tag, 16)?, Scalar::Float(difference)));
            let deviation = difference.as_f64();
            let h0 = real(mem, tag, 18)?;
            let h1 = if three { real(mem, tag, 20)? } else { 0.0 };
            if h0.min(h1) < 0.0 {
                return Err("process_parameter_range: negative hysteresis".into());
            }
            if manual {
                real(mem, tag, MV)?
            } else {
                let mv = if deviation >= h0 + h1 {
                    100.0
                } else if deviation <= -(h0 + h1) {
                    0.0
                } else if three && -h1 + h0 < deviation && deviation < h1 - h0 {
                    50.0
                } else {
                    real(mem, output, 0)?
                };
                writes.push((
                    mem.block_real_arg(tag, MV)?,
                    Scalar::Float(Real32::new(mv)?),
                ));
                mv
            }
        };
        let bits = if three {
            i64::from(value >= 75.0) | i64::from(value < 25.0) << 1
        } else {
            i64::from(value.abs() >= 50.0)
        };
        writes.push((
            mem.block_real_arg(output, 0)?,
            Scalar::Float(Real32::new(value)?),
        ));
        writes.push((mem.block_word_arg(output, 2)?, Scalar::Int(status | bits)));
        for (target, value) in writes {
            mem.write(&target, value)?;
        }
        Ok(())
    }

    fn scaled(&self, mem: &Memory, value: f64) -> Result<f64> {
        let c = self.arg(2);
        Ok(engineering(value, real(mem, c, 0)?, real(mem, c, 2)?))
    }

    fn manual_out(&self, mem: &mut Memory) -> Result<()> {
        let tag = self.arg(3);
        let word_mode = word(mem, tag, MODE)?;
        if word(mem, tag, ALARM)? & LOOP_STOP != 0 {
            return put_word(mem, tag, MODE, to_manual(word_mode));
        }
        if mode(word_mode)? & MANUAL_MODES != 0 {
            let value = self.scaled(mem, real(mem, tag, MV)?)?;
            mem.write(self.arg(1), Scalar::Float(Real32::new(value)?))?;
        }
        Ok(())
    }

    fn out(&self, mem: &mut Memory) -> Result<()> {
        let out = self.arg(1);
        let tag = self.arg(3);
        let word_mode = word(mem, tag, MODE)?;
        let alarm = word(mem, tag, ALARM)?;
        let inhibit = word(mem, tag, INHIBIT)?;
        if alarm & LOOP_STOP != 0 {
            put_word(mem, tag, MODE, to_manual(word_mode))?;
            put_word(mem, tag, ALARM, alarm & !LIMITS)?;
            return put_word(mem, out, 2, 0);
        }
        let mode = mode(word_mode)?;
        if mode & MANUAL_MODES == 0 && alarm & SENSOR != 0 && mem.read(&self.sensor_stop)?.bit()? {
            return put_word(mem, out, 2, 0);
        }
        let previous = real(mem, tag, MV)?;
        let (mv, flags, status) = if mode & MANUAL_MODES != 0 {
            (previous, 0, 0)
        } else {
            let source = process_real(mem.read(self.arg(0))?.real()?)?;
            output_limits(
                source,
                previous,
                real(mem, tag, 18)?,
                real(mem, tag, 20)?,
                real(mem, tag, 48)?,
                inhibit,
            )?
        };
        let output = self.scaled(mem, mv)?;
        put_real(mem, tag, MV, mv)?;
        put_word(mem, tag, ALARM, (alarm & !LIMITS) | flags)?;
        put_word(mem, out, 2, status)?;
        put_real(mem, out, 0, output)
    }

    fn batch(&self, mem: &mut Memory) -> Result<()> {
        let out = self.arg(1);
        let tag = self.arg(3);
        let value = mem.read(self.arg(0))?.integer()?;
        let alarm = word(mem, tag, ALARM)?;
        let inhibit = word(mem, tag, INHIBIT)?;
        let [sv1, sv2, high, limit] = [14, 16, 26, 44].map(|offset| double(mem, tag, offset));
        let (sv1, sv2, high, limit) = (sv1?, sv2?, high?, limit?);
        let interval = real(mem, tag, 42)?;
        let cycle = process_real(mem.read(&self.cycle)?.real()?)?;
        if interval.min(cycle) < 0.0 {
            return Err("process_time_negative: S_BC".into());
        }
        if cycle == 0.0 {
            return Err("process_division_by_zero: S_BC".into());
        }
        let ratio = interval / cycle;
        if ratio > 32767.0 {
            return Err(format!("process_count_range: {ratio}"));
        }
        let count = (ratio + 0.5) as i64;
        let (pha, dppa) = (1 << 6, 1 << 4);
        let high_alarm = value > high && inhibit & (pha | INHIBIT_ALL) == 0;
        let mut rate_alarm = alarm & dppa != 0;
        if count != 0 {
            let flag = word(mem, tag, 124)?;
            let remaining = word(mem, tag, 125)?;
            let previous = double(mem, tag, 126)?;
            rate_alarm =
                flag != 0 && value - previous >= limit && inhibit & (dppa | INHIBIT_ALL) == 0;
            if flag == 0 || remaining <= 1 {
                put_word(mem, tag, 124, 1)?;
                put_word(mem, tag, 125, count)?;
                put_double(mem, tag, 126, value)?;
            } else {
                put_word(mem, tag, 125, remaining - 1)?;
            }
        }
        let output = if value & 0x80000000 != 0 {
            0
        } else {
            i64::from(value >= sv1) | i64::from(value >= sv2) << 1
        };
        put_word(mem, out, 0, output)?;
        put_word(
            mem,
            out,
            1,
            i64::from(high_alarm || rate_alarm)
                | i64::from(high_alarm) << 1
                | i64::from(rate_alarm) << 2,
        )?;
        put_word(
            mem,
            tag,
            ALARM,
            (alarm & !(pha | dppa))
                | (i64::from(high_alarm) * pha)
                | (i64::from(rate_alarm) * dppa),
        )
    }

    fn pulse_total(&self, mem: &mut Memory) -> Result<()> {
        let input = self.arg(0);
        let out = self.arg(1);
        let c = self.arg(2);
        let tag = self.arg(3);
        let current = double(mem, input, 0)?;
        let flags = word(mem, input, 2)?;
        let previous = double(mem, tag, 116)?;
        let (mut whole, mut fraction) = (double(mem, tag, 10)?, double(mem, tag, 12)?);
        if flags & 1 == 0 {
            (whole, fraction) = (0, 0);
        } else if flags & 2 == 0 {
            let weight = word(mem, c, 0)?;
            let unit = word(mem, c, 1)?;
            let limit = double(mem, c, 2)?;
            let saturate = word(mem, c, 4)?;
            if unit == 0 || limit == 0 {
                return Err("process_division_by_zero: S_PSUM".into());
            }
            let mut difference = current - previous;
            if difference < 0 {
                let width = [16, 24, 32]
                    .into_iter()
                    .find(|&n| current.max(previous) < 1_i64 << n)
                    .unwrap();
                difference += 1_i64 << width;
            }
            if difference > 32767 {
                return Err(format!(
                    "process_count_range: pulse delta {current} - {previous}"
                ));
            }
            let weighted = fraction + difference * weight;
            whole += weighted / unit;
            fraction = weighted % unit;
            if whole >= limit {
                (whole, fraction) = if saturate & 1 != 0 {
                    (limit, 0)
                } else {
                    (whole % limit, fraction)
                };
            }
        }
        for (base, offset, value) in [
            (tag, 116, current),
            (tag, 10, whole),
            (tag, 12, fraction),
            (out, 0, whole),
            (out, 2, fraction),
        ] {
            put_double(mem, base, offset, value)?;
        }
        Ok(())
    }

    fn pattern(&self, mem: &mut Memory) -> Result<()> {
        let out = self.arg(1);
        let tag = self.arg(3);
        let word_mode = word(mem, tag, MODE)?;
        let mut alarm = word(mem, tag, ALARM)? & !3;
        let inhibit = word(mem, tag, INHIBIT)?;
        let count = word(mem, tag, 10)? as u32;
        if count == 0 || alarm & LOOP_STOP != 0 {
            put_word(mem, tag, MODE, to_manual(word_mode))?;
            put_word(mem, tag, ALARM, alarm)?;
            return put_word(mem, out, 2, 0);
        }
        if count > 16 {
            return Err(format!("process_count_range: {count}"));
        }
        let mode = mode(word_mode)?;
        let mut mv = real(mem, tag, MV)?;
        let mut status = 0;
        if mode & (MANUAL_MODES | 6) == 0 {
            let times = (0..count)
                .map(|i| real(mem, tag, 22 + 2 * i))
                .collect::<Result<Vec<_>>>()?;
            let values = (0..count)
                .map(|i| real(mem, tag, 54 + 2 * i))
                .collect::<Result<Vec<_>>>()?;
            if times[0] < 0.0 || times.windows(2).any(|t| t[1] <= t[0]) {
                return Err(format!("process_pattern_invalid: {times:?}"));
            }
            let current = real(mem, tag, 14)?;
            let mut time = current + process_real(mem.read(&self.cycle)?.real()?)?;
            let target = if time > *times.last().unwrap() {
                if mode & ((1 << 5) | (1 << 8) | (1 << 10)) != 0 {
                    time = 0.0;
                    values[0]
                } else {
                    put_word(mem, tag, MODE, to_manual(word_mode))?;
                    time = if word(mem, tag, 16)? & 1 != 0 {
                        0.0
                    } else {
                        current
                    };
                    mv
                }
            } else if current < times[0] || count == 1 {
                values[0]
            } else {
                let i = times
                    .partition_point(|&time| time <= current)
                    .min(times.len() - 1);
                values[i - 1]
                    + (values[i] - values[i - 1]) * (current - times[i - 1])
                        / (times[i] - times[i - 1])
            };
            let (limited, bits, output_status) = output_limits(
                target,
                mv,
                real(mem, tag, 18)?,
                real(mem, tag, 20)?,
                (target - mv).abs(),
                inhibit,
            )?;
            (mv, status) = (limited, output_status);
            alarm |= bits;
            put_real(mem, tag, 14, time)?;
            put_real(mem, tag, MV, mv)?;
        }
        put_word(mem, tag, ALARM, alarm)?;
        put_word(mem, out, 2, status)?;
        put_real(mem, out, 0, mv)
    }

    fn selector(&self, mem: &mut Memory) -> Result<()> {
        let out = self.arg(1);
        let c = self.arg(2);
        let tag = self.arg(3);
        let word_mode = word(mem, tag, MODE)?;
        let mut alarm = word(mem, tag, ALARM)? & !LIMITS;
        let inhibit = word(mem, tag, INHIBIT)?;
        if alarm & LOOP_STOP != 0 {
            put_word(mem, tag, MODE, to_manual(word_mode))?;
            put_word(mem, tag, ALARM, alarm)?;
            return put_word(mem, out, 2, 0);
        }
        let mode = mode(word_mode)?;
        let track = word(mem, c, 4)?;
        let pattern = word(mem, c, 5)?;
        let selected = (pattern & 1) as usize;
        let high = real(mem, tag, 22)?;
        let low = real(mem, tag, 24)?;
        let mut mv = real(mem, tag, MV)?;
        let inputs = [self.arg(0), self.arg(4)];
        let mut measured = [None; 2];
        for (i, input) in inputs.into_iter().enumerate() {
            if i == selected || pattern & (2 << i) == 0 {
                let value = process_real(mem.read(input)?.real()?)?;
                measured[i] = Some(engineering(value, high, low));
            }
        }
        let selected_pv = measured[selected].unwrap();
        let mut status = 0;
        if mode & MANUAL_MODES == 0 {
            if high == low {
                return Err("process_division_by_zero: S_SEL".into());
            }
            let target = 100.0 * (selected_pv - low) / (high - low);
            let (limited, bits, output_status) = output_limits(
                target,
                mv,
                real(mem, tag, 18)?,
                real(mem, tag, 20)?,
                real(mem, tag, 48)?,
                inhibit,
            )?;
            (mv, status) = (limited, output_status);
            alarm |= bits;
        }
        if track & 1 != 0 && (mode & MANUAL_MODES != 0 || status & 1 != 0) {
            if pattern & (8 << selected) == 0 {
                return Err(format!("process_tracking_upper_loop: {pattern:x}"));
            }
            mem.write(inputs[selected], Scalar::Float(Real32::new(mv)?))?;
        }
        let output = self.scaled(mem, mv)?;
        for (i, value) in measured.into_iter().enumerate() {
            if let Some(value) = value {
                put_real(mem, tag, 14 + 2 * i as u32, value)?;
            }
        }
        put_real(mem, tag, 10, selected_pv)?;
        put_word(mem, tag, 26, 1 << selected)?;
        if mode & MANUAL_MODES == 0 {
            put_real(mem, tag, MV, mv)?;
        }
        put_word(mem, tag, ALARM, alarm)?;
        put_word(mem, out, 2, status)?;
        put_real(mem, out, 0, output)
    }
}

fn mode(word: i64) -> Result<i64> {
    let mode = word & MODE_BITS;
    if mode.count_ones() != 1 {
        return Err(format!("process_mode_invalid: {word:x}"));
    }
    Ok(mode)
}

fn to_manual(word: i64) -> i64 {
    (word & !MODE_BITS) | MANUAL
}

fn engineering(value: f64, high: f64, low: f64) -> f64 {
    (high - low) * value / 100.0 + low
}

fn checked_ratio(duration: f64, cycle: f64) -> Result<f64> {
    if duration.min(cycle) < 0.0 {
        return Err(format!("process_time_negative: {duration} / {cycle}"));
    }
    if cycle == 0.0 {
        return Err("process_division_by_zero: SD816".into());
    }
    let ratio = duration / cycle;
    if ratio > 32767.0 {
        return Err(format!("process_count_range: {ratio}"));
    }
    Ok(ratio)
}

fn write_tag(mem: &mut Memory, tag: &Arg, offset: u32, value: Scalar) -> Result<()> {
    let target = if matches!(value, Scalar::Float(_)) {
        mem.block_real_arg(tag, offset)?
    } else {
        mem.block_word_arg(tag, offset)?
    };
    mem.write(&target, value)
}

fn output_limits(
    value: f64,
    previous: f64,
    high: f64,
    low: f64,
    rate: f64,
    inhibit: i64,
) -> Result<(f64, i64, i64)> {
    if high < low || rate < 0.0 {
        return Err(format!(
            "process_output_invalid_limits: {low}, {high}, {rate}"
        ));
    }
    let limited = value.min(previous + rate).max(previous - rate);
    let upper = limited > high && inhibit & (2 | INHIBIT_ALL) == 0;
    let lower = limited < low && inhibit & (1 | INHIBIT_ALL) == 0;
    let limited_rate = value != limited && inhibit & (RATE_LIMIT | INHIBIT_ALL) == 0;
    let alarms = (i64::from(upper) << 1) | i64::from(lower) | (i64::from(limited_rate) << 11);
    let status = i64::from(upper || lower || limited_rate)
        | (i64::from(upper) << 1)
        | (i64::from(lower) << 2)
        | (i64::from(limited_rate) << 3);
    Ok((limited.min(high).max(low), alarms, status))
}

fn real(mem: &Memory, base: &Arg, offset: u32) -> Result<f64> {
    process_real(mem.read_block_real(base, offset)?)
}

fn word(mem: &Memory, base: &Arg, offset: u32) -> Result<i64> {
    mem.read(&mem.block_word_arg(base, offset)?)?.integer()
}

fn double(mem: &Memory, base: &Arg, offset: u32) -> Result<i64> {
    mem.read(&mem.block_unsigned32_arg(base, offset)?)?
        .integer()
}

fn put_real(mem: &mut Memory, base: &Arg, offset: u32, value: f64) -> Result<()> {
    mem.write(
        &mem.block_real_arg(base, offset)?,
        Scalar::Float(Real32::new(value)?),
    )
}

fn put_word(mem: &mut Memory, base: &Arg, offset: u32, value: i64) -> Result<()> {
    mem.write(&mem.block_word_arg(base, offset)?, Scalar::Int(value))
}

fn put_double(mem: &mut Memory, base: &Arg, offset: u32, value: i64) -> Result<()> {
    mem.write(&mem.block_unsigned32_arg(base, offset)?, Scalar::Int(value))
}
