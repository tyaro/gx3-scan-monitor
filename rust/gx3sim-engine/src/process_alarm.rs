//! S.PHPL and S.PHPL2 upper and lower process alarms (SH-081749ENG, 21.4).
use crate::memory::{Arg, Memory, Scalar};
use crate::process::{count_period, process_real};
use crate::real::Real32;
use gx3sim_ir::{Instruction, LabelShapes};

type Result<T> = std::result::Result<T, String>;

// Bit masks of the loop tag's ALM and INH words.
const DPNA: i64 = 1 << 3;
const DPPA: i64 = 1 << 4;
const PLA: i64 = 1 << 5;
const PHA: i64 = 1 << 6;
const LLA: i64 = 1 << 7;
const HHA: i64 = 1 << 8;
const ALARMS: i64 = DPNA | DPPA | PLA | PHA | LLA | HHA;
const LOOP_STOP: i64 = 1 << 14;
const INHIBIT_ALL: i64 = 1 << 15;
const CONSTANT_OFFSETS: [u32; 9] = [22, 24, 26, 28, 30, 32, 40, 42, 44];

pub(crate) struct ProcessAlarm {
    input: Arg,
    work: Arg,
    tag: Arg,
    cycle: Arg,
    output_mode: Option<Arg>,
    invalid_string: Option<String>,
}

impl ProcessAlarm {
    pub(crate) fn compile(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operands = &i.operands;
        let work = Arg::word_block(&operands[1].operand, "A16", true, labels)?;
        let tag = Arg::word_block(&operands[3].operand, "A16", true, labels)?;
        work.word_at(2)?;
        let power_factor = i.operation == "S_PHPL2";
        tag.word_at(127)?;
        let parameter = &operands[2].operand;
        Ok(Self {
            input: Arg::for_ld(&operands[0].operand, "Ar32", false, labels)?,
            work,
            tag,
            cycle: Arg::parse("SD816", "Ar32", false)?,
            output_mode: power_factor
                .then(|| Arg::parse("SD819", "A16", false))
                .transpose()?,
            invalid_string: (parameter != r#"c{s=String:v=:t=""}"#).then(|| parameter.clone()),
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        if let Some(raw) = &self.invalid_string {
            return Err(format!("process_string_not_empty: {raw}"));
        }
        memory.validate_word_block(&self.work, 3)?;
        if let Some(mode) = &self.output_mode {
            return self.run_power_factor(memory, mode);
        }
        memory.validate_word_block(&self.tag, 128)?;
        let input = memory.read(&self.input)?.real()?;
        let mut constants = [0.0; 9];
        for (value, offset) in constants.iter_mut().zip(CONSTANT_OFFSETS) {
            *value = process_real(memory.read_block_real(&self.tag, offset)?)?;
        }
        let [high, low, ph, pl, hh, ll, hysteresis, check_time, rate_limit] = constants;
        // Resolve both word blocks before writes, including a tag pointer
        // that can itself occupy the block's output words.
        let bw_word = memory.block_real_arg(&self.work, 0)?;
        let bb_word = memory.block_word_arg(&self.work, 2)?;
        let alm_word = memory.block_word_arg(&self.tag, 3)?;
        let pv_word = memory.block_real_arg(&self.tag, 10)?;
        let flag_word = memory.block_word_arg(&self.tag, 124)?;
        let left_word = memory.block_word_arg(&self.tag, 125)?;
        let last_word = memory.block_real_arg(&self.tag, 126)?;
        let pv = memory.read(&pv_word)?.real()?;
        let mut bb = memory.read(&bb_word)?.integer()? & !0b11111;
        let mut alm = memory.read(&alm_word)?.integer()?;
        let inhibit = memory.read(&self.tag.word_at(4)?)?.integer()?;
        let cycle = memory.read(&self.cycle)?.real()?;

        if high == low {
            return Err(format!("process_division_by_zero: {high} - {low}"));
        }
        let percent = |value| 100.0 / (high - low) * (value - low);
        let mut countdown = None;
        let (output, next_pv) = if alm & LOOP_STOP != 0 {
            alm &= !ALARMS;
            (Real32::new(percent(process_real(pv)?))?, None)
        } else {
            let e1 = process_real(input)?;
            let cycle = process_real(cycle)?;
            if check_time < 0.0 || cycle < 0.0 || rate_limit < 0.0 {
                return Err(format!(
                    "process_time_negative: {check_time} / {cycle} / {rate_limit}"
                ));
            }
            if cycle == 0.0 {
                return Err(format!("process_division_by_zero: {cycle}"));
            }
            let count = check_time / cycle;
            if count > 32767.0 {
                return Err(format!("process_count_range: {count}"));
            }
            // Every call compares with the reference input, which is replaced when a countdown starts. A window
            // shorter than the cycle keeps the rate bits, and replaces the reference in every call.
            let mut flag = memory.read(&flag_word)?.integer()?;
            let mut left = memory.read(&left_word)?.integer()?;
            let replace = flag == 0 || count < 1.0;
            if count >= 1.0 {
                let change = e1 - process_real(memory.read(&last_word)?.real()?)?;
                alm &= !(DPPA | DPNA);
                if inhibit & (INHIBIT_ALL | DPPA) == 0 && change >= rate_limit {
                    alm |= DPPA;
                }
                if inhibit & (INHIBIT_ALL | DPNA) == 0 && change <= -rate_limit {
                    alm |= DPNA;
                }
                (flag, left, _) = count_period(flag, left, (count + 0.5) as i64);
            }
            countdown = Some((flag, left, replace));
            for (mask, limit, upper) in [
                (PHA, ph, true),
                (PLA, pl, false),
                (HHA, hh, true),
                (LLA, ll, false),
            ] {
                let limit = percent(limit);
                if inhibit & (INHIBIT_ALL | mask) != 0 {
                    alm &= !mask;
                } else if (upper && e1 > limit) || (!upper && e1 < limit) {
                    alm |= mask;
                } else if (upper && e1 <= limit - hysteresis)
                    || (!upper && e1 >= limit + hysteresis)
                {
                    alm &= !mask;
                }
            }
            bb |= i64::from(alm & ALARMS != 0)
                | (i64::from(alm & PHA != 0) << 1)
                | (i64::from(alm & PLA != 0) << 2)
                | (i64::from(alm & DPPA != 0) << 3)
                | (i64::from(alm & DPNA != 0) << 4);
            (input, Some(Real32::new((high - low) / 100.0 * e1 + low)?))
        };
        memory.write(&bw_word, Scalar::Float(output))?;
        memory.write(&bb_word, Scalar::Int(bb))?;
        memory.write(&alm_word, Scalar::Int(alm))?;
        if let Some(value) = next_pv {
            memory.write(&pv_word, Scalar::Float(value))?;
        }
        if let Some((flag, left, replace)) = countdown {
            memory.write(&flag_word, Scalar::Int(flag))?;
            memory.write(&left_word, Scalar::Int(left))?;
            if replace {
                memory.write(&last_word, Scalar::Float(input))?;
            }
        }
        Ok(())
    }

    fn run_power_factor(&self, memory: &mut Memory, mode: &Arg) -> Result<()> {
        memory.validate_word_block(&self.tag, 128)?;
        let bw = memory.block_real_arg(&self.work, 0)?;
        let bb = memory.block_word_arg(&self.work, 2)?;
        let alarm = memory.block_word_arg(&self.tag, 3)?;
        let pv_word = memory.block_real_arg(&self.tag, 10)?;
        let mut flags = memory.read(&alarm)?.integer()?;
        let summary = memory.read(&bb)?.integer()? & !31;
        let scale = match memory.read(mode)?.integer()? {
            0 => 100.0,
            1 => 1.0,
            mode => return Err(format!("process_output_type_invalid: {mode}")),
        };
        if flags & LOOP_STOP != 0 {
            let pv = process_real(memory.read(&pv_word)?.real()?)? * scale;
            let stopped_input = if (50.0..=100.0).contains(&pv) {
                Some(150.0 - pv)
            } else if pv > -100.0 && pv <= -50.0 {
                Some(-50.0 - pv)
            } else {
                None
            };
            if let Some(value) = stopped_input {
                memory.write(&bw, Scalar::Float(Real32::new(value)?))?;
            }
            memory.write(&bb, Scalar::Int(summary))?;
            return memory.write(&alarm, Scalar::Int(flags & !ALARMS));
        }

        let input = memory.read(&self.input)?.real()?;
        let e1 = process_real(input)?;
        let inhibit = memory
            .read(&memory.block_word_arg(&self.tag, 4)?)?
            .integer()?;
        let digits = memory
            .read(&memory.block_word_arg(&self.tag, 9)?)?
            .integer()?
            .min(4);
        let real = |offset| process_real(memory.read_block_real(&self.tag, offset)?);
        let (hysteresis, check_time, rate_limit) = (real(40)?, real(42)?, real(44)?);
        let cycle = process_real(memory.read(&self.cycle)?.real()?)?;
        if check_time < 0.0 || cycle < 0.0 || rate_limit < 0.0 {
            return Err(format!(
                "process_time_negative: {check_time} / {cycle} / {rate_limit}"
            ));
        }
        if cycle == 0.0 {
            return Err(format!("process_division_by_zero: {cycle}"));
        }
        let window = check_time / cycle;
        if window > 32767.0 {
            return Err(format!("process_count_range: {window}"));
        }
        let rate_enabled = Real32::new(window)?.as_f64() >= 1.0;
        for (mask, offset, upper) in [
            (PHA, 26, true),
            (PLA, 28, false),
            (HHA, 30, true),
            (LLA, 32, false),
        ] {
            let scaled = Real32::new(scale * real(offset)?)?.as_f64();
            let limit = Real32::new((if upper { 150.0 } else { -50.0 }) - scaled)?.as_f64();
            if (upper && e1 > limit) || (!upper && e1 < limit) {
                flags |= mask;
            } else if (upper && e1 <= limit - hysteresis) || (!upper && e1 >= limit + hysteresis) {
                flags &= !mask;
            }
        }
        let clipped = e1.clamp(0.0, 100.0);
        let mut pv = Real32::new(((if e1 < 50.0 { -50.0 } else { 150.0 }) - clipped) / scale)?;
        let unity = 100.0 / scale;
        let rounding_limit = Real32::new(-unity + 0.5 * 10_f64.powi(-(digits as i32)))?;
        if pv.as_f64() <= rounding_limit.as_f64() {
            pv = Real32::new(unity)?;
        }
        let checked_alarms = if rate_enabled {
            let initialized = memory.block_word_arg(&self.tag, 124)?;
            let counter = memory.block_word_arg(&self.tag, 125)?;
            let previous = memory.block_real_arg(&self.tag, 126)?;
            let delta = e1 - process_real(memory.read(&previous)?.real()?)?;
            flags &= !(DPPA | DPNA);
            if delta >= rate_limit {
                flags |= DPPA;
            }
            if delta <= -rate_limit {
                flags |= DPNA;
            }
            let remaining = memory.read(&counter)?.integer()?;
            if memory.read(&initialized)?.integer()? == 0 || remaining <= 1 {
                memory.write(&initialized, Scalar::Int(1))?;
                memory.write(&counter, Scalar::Int((window + 0.5) as i64))?;
                memory.write(&previous, Scalar::Float(input))?;
            } else {
                memory.write(&counter, Scalar::Int(remaining - 1))?;
            }
            ALARMS
        } else {
            ALARMS & !(DPPA | DPNA)
        };
        flags &= !(checked_alarms
            & if inhibit & INHIBIT_ALL != 0 {
                ALARMS
            } else {
                inhibit
            });
        let summary = summary
            | i64::from(flags & ALARMS != 0)
            | (i64::from(flags & PHA != 0) << 1)
            | (i64::from(flags & PLA != 0) << 2)
            | (i64::from(flags & DPPA != 0) << 3)
            | (i64::from(flags & DPNA != 0) << 4);
        memory.write(&bw, Scalar::Float(input))?;
        memory.write(&bb, Scalar::Int(summary))?;
        memory.write(&alarm, Scalar::Int(flags))?;
        memory.write(&pv_word, Scalar::Float(pv))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arg(raw: &str, code: &str) -> Arg {
        Arg::parse(raw, code, false).unwrap()
    }

    fn real(value: f64) -> Scalar {
        Scalar::Float(Real32::new(value).unwrap())
    }

    fn fixture() -> (ProcessAlarm, Memory) {
        let op = ProcessAlarm {
            input: arg("D0", "Ar32"),
            work: arg("R0", "A16"),
            tag: arg("D100", "A16"),
            cycle: arg("SD816", "Ar32"),
            output_mode: None,
            invalid_string: None,
        };
        let mut mem = Memory::default();
        for (offset, value) in CONSTANT_OFFSETS
            .into_iter()
            .zip([200.0, 0.0, 160.0, 40.0, 180.0, 20.0, 5.0, 0.5, 100.0])
        {
            mem.write(&arg(&format!("D{}", 100 + offset), "Ar32"), real(value))
                .unwrap();
        }
        mem.write(&op.cycle, real(1.0)).unwrap();
        (op, mem)
    }

    #[test]
    fn limits_latch_and_clear_at_the_hysteresis_boundary() {
        let (op, mut mem) = fixture();
        let alm = arg("D103", "A16");
        let bb = arg("R2", "A16");
        mem.write(&alm, Scalar::Int(1 | DPPA | DPNA)).unwrap();
        mem.write(&bb, Scalar::Int(0x20)).unwrap();
        for (e1, inhibit, limits, flags) in [
            (80.0, 0, 0, 0),
            (95.0, 0, PHA | HHA, 2),
            (77.0, 0, PHA, 2),
            (75.0, 0, 0, 0),
            (5.0, PLA, LLA, 0),
            (20.0, 0, 0, 0),
            (15.0, 0, PLA, 4),
            (24.0, 0, PLA, 4),
            (25.0, 0, 0, 0),
            (95.0, INHIBIT_ALL, 0, 0),
        ] {
            mem.write(&op.input, real(e1)).unwrap();
            mem.write(&arg("D104", "A16"), Scalar::Int(inhibit))
                .unwrap();
            op.run(&mut mem).unwrap();
            assert_eq!(
                mem.read(&alm).unwrap(),
                Scalar::Int(1 | DPPA | DPNA | limits)
            );
            assert_eq!(mem.read(&bb).unwrap(), Scalar::Int(0x20 | 0b11001 | flags));
            assert_eq!(mem.read(&arg("R0", "Ar32")).unwrap(), real(e1));
            assert_eq!(mem.read(&arg("D110", "Ar32")).unwrap(), real(2.0 * e1));
        }
    }

    #[test]
    fn loop_stop_with_an_indirect_tag_holds_pv_and_clears_all_six_alarms() {
        let (mut op, mut mem) = fixture();
        // Writing BW destroys the tag pointer at R0. ALM must still land in D103.
        let pointer = arg("R0", "A32");
        mem.store_address(
            &pointer,
            crate::address_cells::Address {
                base: "D100".into(),
                offset: 0,
            },
        )
        .unwrap();
        op.tag = arg(
            "M{b=M{b=d{s=R:a=0:vt=nn}:m=d{s=Zs:a=0:vt=nn}}:m=c{s=Ats:v=0}}",
            "A16",
        );
        mem.write(&arg("D103", "A16"), Scalar::Int(LOOP_STOP | ALARMS | 1))
            .unwrap();
        mem.write(&arg("R2", "A16"), Scalar::Int(0x3f)).unwrap();
        mem.write(&arg("D110", "Ar32"), real(50.0)).unwrap();
        mem.write(&op.cycle, real(0.0)).unwrap();
        op.run(&mut mem).unwrap();
        assert_eq!(mem.read(&arg("R0", "Ar32")).unwrap(), real(25.0));
        assert_eq!(mem.read(&arg("R2", "A16")).unwrap(), Scalar::Int(0x20));
        assert_eq!(
            mem.read(&arg("D103", "A16")).unwrap(),
            Scalar::Int(LOOP_STOP | 1)
        );
        assert_eq!(mem.read(&arg("D110", "Ar32")).unwrap(), real(50.0));
    }

    #[test]
    fn the_rate_check_compares_in_every_call_with_the_input_at_the_start_of_the_countdown() {
        let (op, mut mem) = fixture();
        mem.write(&arg("D142", "Ar32"), real(3.0)).unwrap();
        mem.write(&arg("D144", "Ar32"), real(5.0)).unwrap();
        // The input, INH, the rate alarms, the flag, what is left, and the reference after the call.
        for (e1, inhibit, rate, flag, left, reference) in [
            (50.0, 0, DPPA, 1, 2, 50.0),
            (52.0, 0, 0, 1, 1, 50.0),
            (60.0, 0, DPPA, 0, 0, 50.0),
            (60.0, 0, DPPA, 1, 2, 60.0),
            (54.0, 0, DPNA, 1, 1, 60.0),
            (54.0, DPNA, 0, 0, 0, 60.0),
        ] {
            mem.write(&op.input, real(e1)).unwrap();
            mem.write(&arg("D104", "A16"), Scalar::Int(inhibit)).unwrap();
            op.run(&mut mem).unwrap();
            assert_eq!(mem.read(&arg("D103", "A16")).unwrap(), Scalar::Int(rate));
            assert_eq!(mem.read(&arg("D224", "A16")).unwrap(), Scalar::Int(flag));
            assert_eq!(mem.read(&arg("D225", "A16")).unwrap(), Scalar::Int(left));
            assert_eq!(mem.read(&arg("D226", "Ar32")).unwrap(), real(reference));
        }
    }

    #[test]
    fn rate_window_errors_leave_outputs_untouched() {
        let (op, mut mem) = fixture();
        for (time, cycle, error) in [
            (32767.5, 1.0, "process_count_range"),
            (-1.0, 1.0, "process_time_negative"),
            (0.0, 0.0, "process_division_by_zero"),
        ] {
            mem.write(&arg("D142", "Ar32"), real(time)).unwrap();
            mem.write(&op.cycle, real(cycle)).unwrap();
            let before = mem.digest();
            assert_eq!(op.run(&mut mem).unwrap_err().split(':').next(), Some(error));
            assert_eq!(mem.digest(), before);
        }
    }

    #[test]
    fn power_factor_uses_both_scales_and_replaces_rate_reference_after_comparing() {
        let (mut op, mut mem) = fixture();
        op.output_mode = Some(arg("SD819", "A16"));
        let pv = arg("D110", "Ar32");
        let alm = arg("D103", "A16");
        let bb = arg("R2", "A16");
        for (raw, value) in [
            ("D126", 0.8),
            ("D128", -0.8),
            ("D130", 0.6),
            ("D132", -0.6),
            ("D140", 0.0),
            ("D142", 0.0),
            ("D144", 20.0),
        ] {
            mem.write(&arg(raw, "Ar32"), real(value)).unwrap();
        }
        mem.write(&arg("D109", "A16"), Scalar::Int(1)).unwrap();
        for (input, expected, flags, summary) in [
            (60.0, 0.9, 0, 0),
            (80.0, 0.7, PHA, 3),
            (95.0, 0.55, PHA | HHA, 3),
            (60.0, 0.9, 0, 0),
            (20.0, -0.7, PLA, 5),
            (60.0, 0.9, 0, 0),
        ] {
            mem.write(&op.input, real(input)).unwrap();
            op.run(&mut mem).unwrap();
            assert_eq!(mem.read(&pv).unwrap(), real(expected));
            assert_eq!(mem.read(&alm).unwrap(), Scalar::Int(flags));
            assert_eq!(mem.read(&bb).unwrap(), Scalar::Int(summary));
        }

        mem.write(op.output_mode.as_ref().unwrap(), Scalar::Int(1))
            .unwrap();
        mem.write(&arg("D142", "Ar32"), real(2.0)).unwrap();
        let reference = arg("D226", "Ar32");
        for (input, past, rate, expected) in [
            (50.0, 50.0, 8, 100.0),
            (70.0, 50.0, 8, 80.0),
            (30.0, 30.0, 16, -80.0),
        ] {
            mem.write(&op.input, real(input)).unwrap();
            op.run(&mut mem).unwrap();
            assert_eq!(mem.read(&reference).unwrap(), real(past));
            assert_eq!(mem.read(&pv).unwrap(), real(expected));
            assert_eq!(mem.read(&bb).unwrap().integer().unwrap() & 24, rate);
        }
        mem.write(&alm, Scalar::Int(LOOP_STOP | ALARMS)).unwrap();
        op.run(&mut mem).unwrap();
        assert_eq!(mem.read(&arg("R0", "Ar32")).unwrap(), real(30.0));
        assert_eq!(mem.read(&pv).unwrap(), real(-80.0));
        assert_eq!(mem.read(&alm).unwrap(), Scalar::Int(LOOP_STOP));
    }
}
