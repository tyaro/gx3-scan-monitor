//! Scan-clocked sequence timers and special relay outputs.
use super::{Arg, LabelShapes, Memory, Result, Scalar, TimedDevice};
use gx3sim_ir::Instruction;
use std::collections::BTreeMap;

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Runtime {
    sites: BTreeMap<usize, State>,
    duty: BTreeMap<String, (u32, u32, u32)>,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
enum State {
    Measure(f64),
    Timer(bool, Option<f64>, bool),
    Ramp(i64),
    Rotate(bool),
    Duty(bool),
}

impl Runtime {
    pub(crate) fn finish(mem: &mut Memory) -> Result<()> {
        let mut duty = std::mem::take(&mut mem.sequence_clock.duty);
        let result = duty.iter_mut().try_for_each(|(relay, (on, off, phase))| {
            mem.write(&Arg::parse(relay, "Abl", true)?, Scalar::Bool(*phase < *on))?;
            *phase = (*phase + 1) % (*on + *off).max(1);
            Ok(())
        });
        mem.sequence_clock.duty = duty;
        result
    }
}

pub(super) enum SequenceClock {
    Measure(Arg, Arg, Option<Arg>),
    SpecialTimer(Arg, Arg, Arg),
    Ramp([Arg; 2], Arg, Arg, Arg),
    Rotate(Arg, Arg, Arg, Arg),
    Duty(Arg, Arg, String),
}

impl SequenceClock {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        if i.condition != "a" || i.ld_operation != i.operation {
            return Err("invalid sequence timing form".into());
        }
        let raw = |n: usize| i.operands[n].operand.as_str();
        let scalar = |n, code, write| Arg::for_ld(raw(n), code, write, labels);
        let word = |n, write| Arg::word_block(raw(n), "A16", write, labels);
        let bit = |n| scalar(n, "Abl", true);
        Ok(match (i.operation.as_str(), types) {
            ("TTMR", ["A16a", "A16"]) => {
                Self::Measure(word(0, true)?, scalar(1, "A16", false)?, None)
            }
            ("TIMCHK", ["A16", "A16", "Abl"]) => Self::Measure(
                scalar(0, "A16", true)?,
                scalar(1, "A16", false)?,
                Some(bit(2)?),
            ),
            ("STMR", ["A", "A16", "Aba"]) => {
                let timer = scalar(0, "A16", false)?;
                if !matches!(timer.timer(), Some((_, TimedDevice::Timer))) {
                    return Err("timer_label_unresolved".into());
                }
                Self::SpecialTimer(timer, scalar(1, "A16", false)?, bit(2)?)
            }
            ("RAMPQ", ["A16", "A16", "A16a", "A16", "Aba"]) => Self::Ramp(
                [scalar(0, "A16s", false)?, scalar(1, "A16s", false)?],
                word(2, true)?,
                scalar(3, "A16", false)?,
                bit(4)?,
            ),
            ("ROTC", ["A16a", "A16", "A16", "Aba"]) => Self::Rotate(
                word(0, true)?,
                scalar(1, "A16", false)?,
                scalar(2, "A16", false)?,
                bit(3)?,
            ),
            ("DUTY", ["A16", "A16", "Abl"])
                if matches!(raw(2), "SM420" | "SM421" | "SM422" | "SM423" | "SM424") =>
            {
                Self::Duty(
                    scalar(0, "A16", false)?,
                    scalar(1, "A16", false)?,
                    raw(2).into(),
                )
            }
            _ => return Err("invalid sequence timing signature".into()),
        })
    }

    pub(super) fn run(&self, mem: &mut Memory, site: usize, power: bool) -> Result<()> {
        let state = mem.sequence_clock.sites.get(&site).copied();
        let next = match self {
            Self::Measure(target, setting, done) => {
                if !power {
                    mem.sequence_clock.sites.remove(&site);
                    return Ok(());
                }
                let setting = read(mem, setting)?;
                let rising = state.is_none();
                let Some(State::Measure(start)) = state.or(Some(State::Measure(mem.now_ms))) else {
                    return Err("sequence timer state".into());
                };
                let elapsed = mem.now_ms - start;
                if let Some(done) = done {
                    let ticks = ((elapsed / 100.0).floor() as i64).min(32767);
                    word(mem, target, ticks)?;
                    mem.write(
                        done,
                        Scalar::Bool(!rising && (setting > 32767 || ticks >= setting)),
                    )?;
                } else {
                    if setting > 2 {
                        return Ok(());
                    }
                    mem.validate_word_block(target, 2)?;
                    if rising {
                        let reset_word = mem.block_word_arg(target, 1)?;
                        word(mem, &reset_word, 0)?;
                    }
                    let value = ((elapsed * 10_i64.pow(setting as u32) as f64 / 1000.0).floor()
                        as i64)
                        & 0xffff;
                    word(mem, target, value)?;
                }
                Some(State::Measure(start))
            }
            Self::SpecialTimer(timer, setting, dest) => {
                let setting = read(mem, setting)?;
                if setting > 32767 {
                    return Ok(());
                }
                let (previous, mut start, mut delayed) = match state {
                    Some(State::Timer(previous, start, delayed)) => (previous, start, delayed),
                    _ => (false, None, false),
                };
                if !power && start.is_none() && !previous {
                    bit_span(mem, dest, 0, &[false; 4])?;
                    return Ok(());
                }
                let (raw, _) = timer.timer().ok_or("timer_label_unresolved")?;
                let unit = mem
                    .timer_units_ms
                    .map(|(low, _)| low)
                    .filter(|low| *low > 0.0)
                    .ok_or_else(|| format!("timer_unit_unknown: {raw}"))?;
                let (_, mut contact, coil) = mem.timing_image(raw);
                if power && !previous {
                    start = Some(mem.now_ms);
                    contact = true;
                }
                if previous && !power && !coil {
                    start = Some(mem.now_ms);
                    contact = false;
                }
                let elapsed = mem.now_ms - start.ok_or("timer_clock_unknown")?;
                let ticks = ((elapsed / unit).floor() as i64).min(setting);
                let coil = ticks < setting;
                if !coil {
                    delayed = power;
                    if !power {
                        contact = false;
                    }
                }
                mem.set_timing_image(raw, ticks as u32, contact, coil);
                bit_span(
                    mem,
                    dest,
                    0,
                    &[power || coil, !power && coil, power && coil, delayed],
                )?;
                Some(State::Timer(
                    power,
                    if power || coil { start } else { None },
                    delayed,
                ))
            }
            Self::Ramp(points, dest, count, flags) => {
                mem.validate_word_block(dest, 2)?;
                let index = mem.block_word_arg(dest, 1)?;
                if !power {
                    bit_span(mem, flags, 0, &[false])?;
                    word(mem, &index, 0)?;
                    mem.sequence_clock.sites.remove(&site);
                    return Ok(());
                }
                let count = read(mem, count)?;
                if !(1..32768).contains(&count) {
                    return Ok(());
                }
                let i = match state {
                    Some(State::Ramp(i)) => i,
                    _ => 0,
                };
                if i >= count && mem.read(&flags.bit_span_at(1)?)?.bit()? {
                    return Ok(());
                }
                let i = if i >= count { 0 } else { i + 1 };
                let a = read(mem, &points[0])?;
                let b = read(mem, &points[1])?;
                word(mem, dest, (a + (b - a) * i / count) & 0xffff)?;
                word(mem, &index, i)?;
                bit_span(mem, flags, 0, &[i == count])?;
                Some(State::Ramp(i))
            }
            Self::Rotate(base, size, slow, dest) => {
                if !power {
                    bit_span(mem, dest, 3, &[false; 5])?;
                    mem.sequence_clock.sites.remove(&site);
                    return Ok(());
                }
                mem.validate_word_block(base, 3)?;
                let mut position = read(mem, base)?;
                let window = read(mem, &mem.block_word_arg(base, 1)?)?;
                let item = read(mem, &mem.block_word_arg(base, 2)?)?;
                let (size, slow) = (read(mem, size)?, read(mem, slow)?);
                if size < 2 || position.max(window).max(item).max(slow) >= size {
                    return Ok(());
                }
                let (a, b, zero) = (
                    mem.read(&dest.bit_span_at(0)?)?.bit()?,
                    mem.read(&dest.bit_span_at(1)?)?.bit()?,
                    mem.read(&dest.bit_span_at(2)?)?.bit()?,
                );
                if zero {
                    position = 0;
                } else if a && b != matches!(state, Some(State::Rotate(true))) {
                    position = (position + if b { 1 } else { -1 }).rem_euclid(size);
                }
                let forward = (item - window - position).rem_euclid(size);
                let reverse = (-forward).rem_euclid(size);
                if forward > 0 && forward == reverse {
                    return Err(format!("rotc_equal_distance_unresolved: {forward}"));
                }
                let distance = forward.min(reverse);
                let fast = distance > slow;
                word(mem, base, position)?;
                bit_span(
                    mem,
                    dest,
                    3,
                    &[
                        forward < reverse && fast,
                        forward < reverse && !fast,
                        distance == 0,
                        reverse < forward && !fast,
                        reverse < forward && fast,
                    ],
                )?;
                Some(State::Rotate(b))
            }
            Self::Duty(on, off, relay) => {
                if power && !matches!(state, Some(State::Duty(true))) {
                    let settings = (read(mem, on)? as u32, read(mem, off)? as u32, 0);
                    mem.sequence_clock.duty.insert(relay.clone(), settings);
                }
                Some(State::Duty(power))
            }
        };
        if let Some(next) = next {
            mem.sequence_clock.sites.insert(site, next);
        }
        Ok(())
    }
}

fn read(mem: &Memory, arg: &Arg) -> Result<i64> {
    mem.read(arg)?.integer()
}

fn word(mem: &mut Memory, arg: &Arg, value: i64) -> Result<()> {
    mem.write(arg, Scalar::Int(value))
}

fn bit_span(mem: &mut Memory, base: &Arg, first: u32, values: &[bool]) -> Result<()> {
    for (i, &value) in values.iter().enumerate() {
        mem.write(&base.bit_span_at(first + i as u32)?, Scalar::Bool(value))?;
    }
    Ok(())
}
