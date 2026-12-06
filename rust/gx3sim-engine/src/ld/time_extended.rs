//! Time-zone comparisons and HOURM operating-hour counters.
use super::{Arg, Code, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

enum ClockInput {
    Fields([Arg; 3]),
    Block(Arg),
}

impl ClockInput {
    fn fields(&self, mem: &Memory) -> Result<[i64; 3]> {
        let values = match self {
            Self::Fields(args) => args
                .each_ref()
                .map(|arg| mem.read(arg).and_then(Scalar::integer)),
            Self::Block(base) => {
                [0, 1, 2].map(|offset| mem.read(&mem.block_word_arg(base, offset)?)?.integer())
            }
        };
        let [h, m, s] = values;
        let time = [h?, m?, s?];
        if time
            .into_iter()
            .zip([24, 60, 60])
            .any(|(item, limit)| item >= limit)
        {
            return Err(format!("time_out_of_range: 3405H: {time:?}"));
        }
        Ok(time)
    }
}

enum Operation {
    Compare {
        low: ClockInput,
        high: Option<Box<ClockInput>>,
        sample: Box<ClockInput>,
        bits: Arg,
    },
    Meter {
        setting: Arg,
        stored: Arg,
        alarm: Arg,
        wide: bool,
    },
}

pub(super) struct TimeExtended(Operation);

impl TimeExtended {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("time condition".into()),
        };
        let raw = |n: usize| i.operands[n].operand.as_str();
        let arg = |n, code, write| Arg::for_ld(raw(n), code, write, labels);
        let words = |n, write| Arg::word_block(raw(n), "A16", write, labels);
        let named = |name| i.ld_operation == format!("{name}{pulse}");
        Ok(Self(match (i.operation.as_str(), types) {
            ("CMP", ["A16", "A16", "A16", "A16a", "Aba"]) if named("TCMP") => Operation::Compare {
                low: ClockInput::Fields([
                    arg(0, "A16", false)?,
                    arg(1, "A16", false)?,
                    arg(2, "A16", false)?,
                ]),
                high: None,
                sample: Box::new(ClockInput::Block(words(3, false)?)),
                bits: arg(4, "Abl", true)?,
            },
            ("ZCP", ["A16a", "A16a", "A16a", "Aba"]) if named("TZCP") => Operation::Compare {
                low: ClockInput::Block(words(0, false)?),
                high: Some(Box::new(ClockInput::Block(words(1, false)?))),
                sample: Box::new(ClockInput::Block(words(2, false)?)),
                bits: arg(3, "Abl", true)?,
            },
            ("HOURM", [source, out, "Abl"])
                if pulse.is_empty()
                    && matches!(*source, "A16" | "A32")
                    && *out == format!("{source}a")
                    && named(if *source == "A32" { "DHOURM" } else { "HOURM" }) =>
            {
                let wide = *source == "A32";
                Operation::Meter {
                    setting: arg(0, if wide { "A32s" } else { "A16s" }, false)?,
                    stored: words(1, true)?,
                    alarm: arg(2, "Abl", true)?,
                    wide,
                }
            }
            _ => return Err("time signature".into()),
        }))
    }

    pub(super) fn run(&self, mem: &mut Memory, site: usize, enabled: bool) -> Result<()> {
        match &self.0 {
            Operation::Compare {
                low,
                high,
                sample,
                bits,
            } => {
                if !enabled {
                    return Ok(());
                }
                let low = low.fields(mem)?;
                let high = high
                    .as_ref()
                    .map(|input| input.fields(mem))
                    .transpose()?
                    .unwrap_or(low)
                    .max(low);
                let sample = sample.fields(mem)?;
                let targets = [
                    bits.bit_span_at(0)?,
                    bits.bit_span_at(1)?,
                    bits.bit_span_at(2)?,
                ];
                for (target, value) in targets.iter().zip([
                    sample < low,
                    low <= sample && sample <= high,
                    sample > high,
                ]) {
                    mem.write(target, Scalar::Bool(value))?;
                }
                Ok(())
            }
            Operation::Meter {
                setting,
                stored,
                alarm,
                wide,
            } => {
                let (previous, remainder) = mem.hour_meter.get(&site).copied().unwrap_or_default();
                if !enabled {
                    if previous.is_some() {
                        mem.hour_meter.insert(site, (None, remainder));
                    }
                    return Ok(());
                }
                let setting = mem.read(setting)?.integer()?;
                if setting < 0 {
                    return Err(format!("hour_meter_setting_range: 3405H: {setting}"));
                }
                let width = if *wide { 2 } else { 1 };
                mem.validate_word_block(stored, width + 1)?;
                let mut hours = mem.block_word_arg(stored, 0)?;
                hours.code = if *wide {
                    Code::Signed32
                } else {
                    Code::Signed16
                };
                let seconds = mem.block_word_arg(stored, width)?;
                let now = mem.now_ms;
                let elapsed = remainder + previous.map_or(0.0, |before| (now - before).max(0.0));
                let ticks = elapsed.div_euclid(1000.0);
                let remainder = elapsed.rem_euclid(1000.0);
                let maximum = if *wide {
                    i64::from(i32::MAX)
                } else {
                    i64::from(i16::MAX)
                };
                let total = (mem.read(&hours)?.integer()? * 3600
                    + mem.read(&seconds)?.integer()?
                    + ticks as i64)
                    .min(maximum * 3600 + 3599);
                let stored_hours = total.div_euclid(3600);
                mem.write(&hours, Scalar::Int(stored_hours))?;
                mem.write(&seconds, Scalar::Int(total.rem_euclid(3600)))?;
                mem.write(alarm, Scalar::Bool(stored_hours >= setting))?;
                mem.hour_meter.insert(site, (Some(now), remainder));
                Ok(())
            }
        }
    }
}
