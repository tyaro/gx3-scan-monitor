//! Scan-sampled CPU pulse inputs, pulse outputs and matrix selection.
use super::{Arg, LabelShapes, Memory, Result, Scalar, TimedDevice};
use gx3sim_ir::Instruction;
use std::collections::BTreeMap;

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
enum State {
    Counter(bool, bool, u16),
    Speed(i64, f64, bool, u16),
    Pulse(f64, i64, i64),
    Matrix(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Kind {
    UpDown1,
    UpDown2,
    Speed,
    Pulses,
    Modulate,
    Matrix,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Runtime(BTreeMap<usize, (Kind, State)>);

struct Bits {
    area: String,
    first: u32,
}

impl Bits {
    fn compile(raw: &str, allowed: &[&str]) -> Result<Self> {
        for &area in allowed {
            if let Some(n) = raw.strip_prefix(area) {
                let value = u32::from_str_radix(n, Self::radix(area));
                if let Ok(first) = value {
                    return Ok(Self {
                        area: area.to_owned(),
                        first,
                    });
                }
            }
        }
        Err(format!("pulse_device_unresolved: {raw}"))
    }

    fn radix(area: &str) -> u32 {
        if matches!(area, "X" | "Y" | "B" | "SB" | "DX" | "DY") {
            16
        } else {
            10
        }
    }

    fn cell(&self, offset: u32, target: bool) -> Result<Arg> {
        let area = &self.area;
        let n = self
            .first
            .checked_add(offset)
            .ok_or("pulse_device_unresolved")?;
        let raw = if Self::radix(area) == 16 {
            format!("{area}{n:X}")
        } else {
            format!("{area}{n}")
        };
        Arg::parse(&raw, "Abl", target)
    }

    fn read(&self, mem: &Memory, offset: u32) -> Result<bool> {
        mem.read(&self.cell(offset, false)?)?.bit()
    }

    fn write(&self, mem: &mut Memory, offset: u32, value: bool) -> Result<()> {
        mem.write(&self.cell(offset, true)?, Scalar::Bool(value))
    }
}

enum Ports {
    Counter(Bits, Arg, Arg),
    Speed(Bits, Arg, Arg),
    Pulse(Arg, Arg, Bits),
    Matrix(Bits, Bits, Bits, Arg),
}

pub(super) struct PulseIo {
    kind: Kind,
    ports: Ports,
}

impl PulseIo {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        if i.condition != "a" || i.ld_operation != i.operation {
            return Err("invalid pulse I/O form".into());
        }
        let raw = |n: usize| i.operands[n].operand.as_str();
        let arg = |n, code, dest| Arg::for_ld(raw(n), code, dest, labels);
        let x = |n| Bits::compile(raw(n), &["X"]);
        let y = |n| Bits::compile(raw(n), &["Y"]);
        let (kind, ports) = match (i.operation.as_str(), types) {
            (op @ ("UDCNT1" | "UDCNT2"), ["Aba", "A", "A16"]) => {
                let target = arg(1, "A16", false)?;
                if !matches!(target.timer(), Some((_, TimedDevice::Counter))) {
                    return Err("pulse_device_unresolved".into());
                }
                (
                    if op == "UDCNT1" {
                        Kind::UpDown1
                    } else {
                        Kind::UpDown2
                    },
                    Ports::Counter(x(0)?, target, arg(2, "A16", false)?),
                )
            }
            ("SPD", ["Aea", "A16", "A16"]) => (
                Kind::Speed,
                Ports::Speed(x(0)?, arg(1, "A16s", false)?, arg(2, "A16", true)?),
            ),
            (op @ ("PLSY" | "PWM"), ["A16", "A16", "Aea"]) => (
                if op == "PLSY" {
                    Kind::Pulses
                } else {
                    Kind::Modulate
                },
                Ports::Pulse(arg(0, "A16", false)?, arg(1, "A16", false)?, y(2)?),
            ),
            ("MTR", ["Abl", "Abl", "Abl", "A16"]) => (
                Kind::Matrix,
                Ports::Matrix(
                    x(0)?,
                    y(1)?,
                    Bits::compile(
                        raw(2),
                        &["X", "Y", "B", "SB", "DX", "DY", "M", "SM", "L", "F", "V"],
                    )?,
                    arg(3, "A16", false)?,
                ),
            ),
            _ => return Err("invalid pulse I/O signature".into()),
        };
        Ok(Self { kind, ports })
    }

    pub(super) fn run(&self, mem: &mut Memory, site: usize, power: bool) -> Result<()> {
        let previous = mem.pulse_io.0.get(&site).map(|(_, state)| *state);
        if !power {
            if let (Some(_), Ports::Pulse(_, _, dst)) = (previous, &self.ports) {
                dst.write(mem, 0, false)?;
            }
            mem.pulse_io.0.remove(&site);
            return Ok(());
        }
        let limit = match self.kind {
            Kind::UpDown1 | Kind::Speed => 6,
            Kind::UpDown2 => 5,
            Kind::Pulses | Kind::Modulate => 1,
            Kind::Matrix => usize::MAX,
        };
        if previous.is_none()
            && mem
                .pulse_io
                .0
                .values()
                .filter(|(k, _)| *k == self.kind)
                .count()
                >= limit
        {
            return Ok(());
        }
        let next = match &self.ports {
            Ports::Counter(src, dst, preset) => {
                if src.first >= 4095 {
                    return Ok(());
                }
                let (raw, _) = dst.timer().ok_or("pulse_device_unresolved")?;
                let a = src.read(mem, 0)?;
                let b = src.read(mem, 1)?;
                let setting = if let Some(State::Counter(prev_a, prev_b, setting)) = previous {
                    let delta = if self.kind == Kind::UpDown1 {
                        if a && !prev_a {
                            if b {
                                -1
                            } else {
                                1
                            }
                        } else {
                            0
                        }
                    } else if a {
                        i32::from(b) - i32::from(prev_b)
                    } else {
                        0
                    };
                    if delta != 0 {
                        let (current, mut contact, coil) = mem.timing_image(raw);
                        let current = (current as u16).wrapping_add_signed(delta as i16);
                        if delta == 1 && current == setting {
                            contact = true;
                        }
                        if delta == -1 && current == setting.wrapping_sub(1) {
                            contact = false;
                        }
                        mem.set_timing_image(raw, u32::from(current), contact, coil);
                    }
                    setting
                } else {
                    mem.read(preset)?.integer()? as u16
                };
                State::Counter(a, b, setting)
            }
            Ports::Speed(src, period, dst) => {
                if src.first >= 4096 {
                    return Ok(());
                }
                let now = mem.now_ms;
                let value = src.read(mem, 0)?;
                if let Some(State::Speed(width, mut start, past, mut count)) = previous {
                    let windows = ((now - start) / width as f64).floor() as i64;
                    if windows != 0 {
                        let result = if windows == 1 { i64::from(count) } else { 0 };
                        mem.write(dst, Scalar::Int(result))?;
                        start += (windows * width) as f64;
                        count = 0;
                    }
                    State::Speed(
                        width,
                        start,
                        value,
                        count.wrapping_add(u16::from(value && !past)),
                    )
                } else {
                    let width = mem.read(period)?.integer()?;
                    if width < 0 {
                        return Err(format!("spd_negative_interval_unresolved: {width}"));
                    }
                    if width == 0 {
                        return Ok(());
                    }
                    State::Speed(width, now, value, 0)
                }
            }
            Ports::Pulse(first, second, dst) => {
                let now = mem.now_ms;
                let (start, a, b) = if let Some(State::Pulse(start, a, b)) = previous {
                    (start, a, b)
                } else {
                    if dst.first >= 4096 {
                        return Ok(());
                    }
                    let (a, b) = (mem.read(first)?.integer()?, mem.read(second)?.integer()?);
                    if self.kind == Kind::Pulses && !(1..=100).contains(&a)
                        || self.kind == Kind::Modulate && !(0 < a && a < b)
                    {
                        return Ok(());
                    }
                    (now, a, b)
                };
                let elapsed = (now - start) as i64;
                let value = if self.kind == Kind::Pulses {
                    let ticks = elapsed * a;
                    (b == 0 || ticks / 1000 < b) && ticks % 1000 < 500
                } else {
                    elapsed % b < a
                };
                dst.write(mem, 0, value)?;
                State::Pulse(start, a, b)
            }
            Ports::Matrix(src, select, dst, count) => {
                let count = mem.read(count)?.integer()? as u32;
                if !(2..=8).contains(&count)
                    || [src.first, select.first, dst.first]
                        .iter()
                        .any(|n| n % 16 != 0)
                    || src.first > 4080
                    || select.first > 4096 - count
                {
                    return Ok(());
                }
                let mut column = 0;
                if let Some(State::Matrix(past)) =
                    previous.filter(|s| matches!(s, State::Matrix(n) if *n < count))
                {
                    let read = (0..16)
                        .map(|i| src.read(mem, i))
                        .collect::<Result<Vec<_>>>()?;
                    for (i, value) in read.into_iter().enumerate() {
                        dst.write(mem, 16 * past + i as u32, value)?;
                    }
                    column = (past + 1) % count;
                }
                for i in 0..count {
                    select.write(mem, i, column == i)?;
                }
                State::Matrix(column)
            }
        };
        mem.pulse_io.0.insert(site, (self.kind, next));
        Ok(())
    }
}
