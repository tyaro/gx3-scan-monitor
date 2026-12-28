//! S.2PID two-degree-of-freedom PID, following SH-081749ENG §21.4 and
//! the countdown and rounding of the CPU simulator of GX Works3 1.130.
use crate::memory::{Arg, Memory, Scalar};
use crate::process::{checked_process_reals, count_period, process_real, read_process_reals};
use crate::real::Real32;
use gx3sim_ir::{Instruction, LabelShapes};

type Result<T> = std::result::Result<T, String>;

const MODE: u32 = 1;
const ALARM: u32 = 3;
const INHIBIT: u32 = 4;
const SV: u32 = 14;
const DV: u32 = 16;
const FLAG: u32 = 96;
const COUNTER: u32 = 97;
const ALARM2: u32 = 116;
const PARAMETERS: [u32; 14] = [18, 20, 22, 24, 46, 50, 52, 54, 56, 58, 60, 62, 64, 66];
const HISTORY: [u32; 7] = [102, 104, 106, 108, 110, 112, 114];
const MODE_BITS: i64 = 0x07ff;
const MANUAL: i64 = 1 << 3;
const SETTING_MODES: i64 = (1 << 5) | (1 << 8) | (1 << 10); // CAS, CCB, CSV
const NO_DERIVATIVE: i64 = MANUAL | 1 | (1 << 9); // MAN, LCM, CMV
const LOOP_STOP: i64 = 1 << 14;
const DEVIATION_ALARM: i64 = 1 << 2;
const INHIBIT_ALL: i64 = 1 << 15;

pub(crate) struct ProcessPid {
    two_degree: bool,
    input: Arg,
    work: Arg,
    constants: Arg,
    tag: Arg,
    // A constant or inaccessible s3 is an error only if SVPTN selects E2.
    e2: Result<Arg>,
    cycle: Arg,
}

impl ProcessPid {
    pub(crate) fn compile(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let operands = &i.operands;
        let block = |index: usize, target, count| -> Result<Arg> {
            let base = Arg::word_block(&operands[index].operand, "A16", target, labels)?;
            base.word_at(count - 1)?;
            Ok(base)
        };
        let e2 = &operands[4].operand;
        Ok(Self {
            two_degree: i.operation == "S_2PID",
            input: Arg::for_ld(&operands[0].operand, "Ar32", false, labels)?,
            work: block(1, true, 3)?,
            constants: block(2, false, 7)?,
            tag: block(3, true, ALARM2 + 1)?,
            e2: if e2.starts_with("c{") {
                Err(format!("constant_target: {e2}"))
            } else {
                Arg::for_ld(e2, "Ar32", true, labels)
            },
            cycle: Arg::parse("SD816", "Ar32", false)?,
        })
    }

    pub(crate) fn run(&self, memory: &mut Memory) -> Result<()> {
        memory.validate_word_block(&self.work, 3)?;
        memory.validate_word_block(&self.constants, 7)?;
        memory.validate_word_block(&self.tag, ALARM2 + 1)?;
        let bw = memory.block_real_arg(&self.work, 0)?;
        let bb = memory.block_word_arg(&self.work, 2)?;
        let word = |base, offset| {
            memory
                .read(&memory.block_word_arg(base, offset)?)?
                .integer()
        };
        let tag = PidTag {
            parameters: self.read_fields(memory, PARAMETERS, 12)?,
            history: self.read_fields(memory, HISTORY, 5)?,
            sv: memory.read_block_real(&self.tag, SV)?,
            mode: word(&self.tag, MODE)?,
            alarm: word(&self.tag, ALARM)?,
            inhibit: word(&self.tag, INHIBIT)?,
            flag: word(&self.tag, FLAG)?,
            counter: word(&self.tag, COUNTER)?,
            alarm2: word(&self.tag, ALARM2)?,
        };
        let [mtd, dvls] = read_process_reals(memory, &self.constants, [0, 2])?;
        let direct = word(&self.constants, 4)? & 1 != 0;
        let track = word(&self.constants, 5)? & 1 != 0;
        let pattern = word(&self.constants, 6)?;
        let e2 = if pattern & 1 == 0 {
            let arg = self.e2.as_ref().map_err(Clone::clone)?;
            Some(memory.read(arg)?.real()?)
        } else {
            None
        };
        let input = memory.read(&self.input)?.real()?;
        let flags = memory.read(&bb)?.integer()?;
        let cycle = memory.read(&self.cycle)?.real()?;
        let update = tag.evaluate(PidInputs {
            two_degree: self.two_degree,
            input,
            e2,
            cycle,
            mtd: process_real(mtd)?,
            dvls: process_real(dvls)?,
            direct,
            track,
            flags,
        })?;
        let tracking_flag = if update.e2.is_some() && pattern & 2 == 0 {
            Some(memory.upper_tracking_flag(self.e2.as_ref().map_err(Clone::clone)?)?)
        } else {
            None
        };

        // Freeze the tag block addresses before BW, BB, or a tag word can
        // overwrite the pointer. Python writes the separate E2 operand last.
        let mut writes = vec![(bw, Scalar::Float(update.bw)), (bb, Scalar::Int(update.bb))];
        for (offset, value) in update.tag {
            let dest = match value {
                Scalar::Float(_) => memory.block_real_arg(&self.tag, offset)?,
                _ => memory.block_word_arg(&self.tag, offset)?,
            };
            writes.push((dest, value));
        }
        for (dest, value) in writes {
            memory.write(&dest, value)?;
        }
        if let Some(value) = update.e2 {
            memory.write(
                self.e2.as_ref().map_err(Clone::clone)?,
                Scalar::Float(value),
            )?;
        }
        if let Some((target, value)) = tracking_flag {
            memory.write(&target, value)?;
        }
        Ok(())
    }

    fn read_fields<const N: usize>(
        &self,
        memory: &Memory,
        offsets: [u32; N],
        single_count: usize,
    ) -> Result<[Real32; N]> {
        if self.two_degree {
            return read_process_reals(memory, &self.tag, offsets);
        }
        let mut values = [Real32::new(0.0)?; N];
        for (value, offset) in values.iter_mut().zip(offsets).take(single_count) {
            *value = memory.read_block_real(&self.tag, offset)?;
        }
        Ok(values)
    }
}

struct PidTag {
    parameters: [Real32; 14],
    history: [Real32; 7],
    sv: Real32,
    mode: i64,
    alarm: i64,
    inhibit: i64,
    flag: i64,
    counter: i64,
    alarm2: i64,
}

struct PidInputs {
    two_degree: bool,
    input: Real32,
    e2: Option<Real32>,
    cycle: Real32,
    mtd: f64,
    dvls: f64,
    direct: bool,
    track: bool,
    flags: i64,
}

struct PidUpdate {
    bw: Real32,
    bb: i64,
    tag: Vec<(u32, Scalar)>,
    e2: Option<Real32>,
}

impl PidTag {
    fn evaluate(&self, inputs: PidInputs) -> Result<PidUpdate> {
        let mut result = PidUpdate {
            bw: Real32::new(0.0)?,
            bb: inputs.flags,
            tag: Vec::new(),
            e2: None,
        };
        if self.alarm & LOOP_STOP != 0 {
            result.bb &= !1;
            result
                .tag
                .push((MODE, Scalar::Int((self.mode & !MODE_BITS) | MANUAL)));
            result
                .tag
                .push((ALARM, Scalar::Int(self.alarm & !DEVIATION_ALARM)));
            return Ok(result);
        }
        if (self.mode & MODE_BITS).count_ones() != 1 {
            return Err(format!("process_mode_invalid: {:#x}", self.mode));
        }
        let [mh, ml, rh, rl, ct, dvl, p, ti, td, gw, gg, mvp, alpha, beta] =
            checked_process_reals(self.parameters)?;
        let cycle = process_real(inputs.cycle)?;
        if ct < 0.0 || cycle < 0.0 {
            return Err(format!("process_time_negative: {ct} / {cycle}"));
        }
        if cycle == 0.0 {
            return Err(format!("process_division_by_zero: {cycle}"));
        }
        let ratio = ct / cycle;
        if ratio > 32767.0 {
            return Err(format!("process_count_range: {ratio}"));
        }
        let (flag, left, ends) = count_period(self.flag, self.counter, (ratio + 0.5) as i64);
        result.tag.push((FLAG, Scalar::Int(flag)));
        result.tag.push((COUNTER, Scalar::Int(left)));
        if !ends {
            return Ok(result);
        }

        if rh == rl {
            return Err(format!("process_division_by_zero: {rh} - {rl}"));
        }
        let mut sv = process_real(self.sv)?;
        let setting = self.mode & SETTING_MODES != 0;
        if let Some(e2) = inputs.e2 {
            let e2 = process_real(e2)?;
            if setting {
                let new_sv = Real32::new((rh - rl) / 100.0 * e2 + rl)?;
                result.tag.push((SV, Scalar::Float(new_sv)));
                sv = new_sv.as_f64();
            }
        }
        let percent = 100.0 / (rh - rl) * (sv - rl);
        if inputs.track && inputs.e2.is_some() && !setting {
            result.e2 = Some(Real32::new(percent)?);
        }
        let pv = process_real(inputs.input)?;
        let deviation = Real32::new(if inputs.direct {
            pv - percent
        } else {
            percent - pv
        })?;
        result.tag.push((DV, Scalar::Float(deviation)));
        let dv = deviation.as_f64();
        let gain = if dv.abs() <= gw {
            gg
        } else {
            if dv == 0.0 {
                return Err("process_division_by_zero: gap gain".into());
            }
            1.0 - (1.0 - gg) * gw / dv.abs()
        };
        // From here the CPU rounds every step to single precision, in the order written below. Both were found by
        // comparing the last bit of BW and of the history with the CPU simulator of GX Works3 1.130.
        let [last_b, pv1, pv2, _, dv1, dv2, last_d] =
            checked_process_reals(self.history)?.map(|value| value as f32);
        let [ct, p, ti, td, gain, alpha, beta, pv, dv, mtd] =
            [ct, p, ti, td, gain, alpha, beta, pv, dv, inputs.mtd].map(|value| value as f32);
        let sign = if inputs.direct { 1.0 } else { -1.0 };
        let change = sign * (pv - pv1);
        let (b, d) = if td == 0.0 || self.mode & NO_DERIVATIVE != 0 {
            (0.0, 0.0)
        } else {
            let denominator = mtd * ct + td;
            if denominator == 0.0 {
                return Err("process_division_by_zero: derivative filter".into());
            }
            let filter = |last: f32, change: f32| last + mtd * td * (change - ct * last / td) / denominator;
            let measured = sign * (pv - 2.0 * pv1 + pv2);
            if inputs.two_degree {
                (
                    filter(last_b, dv - 2.0 * dv1 + dv2),
                    filter(last_d, measured),
                )
            } else {
                (filter(last_b, measured), 0.0)
            }
        };
        let mut integral = if ti == 0.0 { 0.0 } else { ct * dv / ti };
        if self.alarm2 & 0b110 != 0
            && ((mvp > mh && integral > 0.0) || (mvp < ml && integral < 0.0))
        {
            integral = 0.0;
        }
        let output = gain
            * p
            * if inputs.two_degree {
                (1.0 - alpha) * (dv - dv1) + alpha * change + beta * d + integral + (1.0 - beta) * b
            } else {
                dv - dv1 + integral + b
            };
        let count = if inputs.two_degree { HISTORY.len() } else { 5 };
        for (offset, value) in HISTORY
            .into_iter()
            .zip([b, pv, pv1, pv2, dv, dv1, d])
            .take(count)
        {
            result
                .tag
                .push((offset, Scalar::Float(Real32::new(f64::from(value))?)));
        }
        let mut large = self.alarm & DEVIATION_ALARM != 0;
        let dv = f64::from(dv);
        if dvl < dv.abs() {
            large = true;
        } else if dv.abs() <= dvl - inputs.dvls {
            large = false;
        }
        if self.inhibit & (INHIBIT_ALL | DEVIATION_ALARM) != 0 {
            large = false;
        }
        result.tag.push((
            ALARM,
            Scalar::Int((self.alarm & !DEVIATION_ALARM) | (i64::from(large) << 2)),
        ));
        result.bb = (result.bb & !1) | i64::from(large);
        result.bw = Real32::new(f64::from(output))?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_cells::Address;

    fn arg(raw: &str, code: &str) -> Arg {
        Arg::parse(raw, code, false).unwrap()
    }

    fn real(mem: &mut Memory, raw: &str, value: f64) {
        mem.write(
            &arg(raw, "Ar32"),
            Scalar::Float(Real32::new(value).unwrap()),
        )
        .unwrap();
    }

    fn word(mem: &mut Memory, raw: &str, value: i64) {
        mem.write(&arg(raw, "A16"), Scalar::Int(value)).unwrap();
    }

    fn read_real(mem: &Memory, raw: &str) -> Real32 {
        mem.read(&arg(raw, "Ar32")).unwrap().real().unwrap()
    }

    fn read_word(mem: &Memory, raw: &str) -> i64 {
        mem.read(&arg(raw, "A16")).unwrap().integer().unwrap()
    }

    fn fixture() -> (ProcessPid, Memory) {
        let op = ProcessPid {
            two_degree: true,
            input: arg("D0", "Ar32"),
            work: arg("R0", "A16"),
            constants: arg("D10", "A16"),
            tag: arg("D100", "A16"),
            e2: Ok(arg("D2", "Ar32")),
            cycle: arg("SD816", "Ar32"),
        };
        let mut mem = Memory::default();
        for (offset, value) in PARAMETERS.into_iter().zip([
            100.0, 0.0, 100.0, 0.0, 1.0, 100.0, 2.0, 10.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0,
        ]) {
            real(&mut mem, &format!("D{}", 100 + offset), value);
        }
        for (raw, value) in [
            ("D0", 50.0),
            ("D2", 30.0),
            ("D10", 8.0),
            ("D12", 2.0),
            ("D114", 60.0),
            ("D204", 50.0),
            ("D206", 50.0),
            ("D208", 50.0),
            ("SD816", 0.2),
        ] {
            real(&mut mem, raw, value);
        }
        word(&mut mem, "D101", 0x10);
        word(&mut mem, "D16", 3);
        word(&mut mem, "R2", 0x100);
        (op, mem)
    }

    #[test]
    fn counter_holds_history_and_alarms_between_control_cycles() {
        let (op, mut mem) = fixture();
        real(&mut mem, "D150", 9.0);
        // With an unused E2, even an unreadable value there is immaterial.
        word(&mut mem, "D3", 0x7fc0);
        // The first call only starts the countdown. The PID runs in the call where it reaches zero.
        for (index, expected_bw) in [0.0, 0.0, 0.0, 0.0, 22.0, 0.0, 0.0, 0.0, 0.0, -4.6].into_iter().enumerate() {
            if index == 5 {
                real(&mut mem, "D0", 53.0);
            }
            op.run(&mut mem).unwrap();
            assert_eq!(read_real(&mem, "R0"), Real32::new(expected_bw).unwrap());
            let left = 4 - (index % 5) as i64;
            assert_eq!((read_word(&mem, "D197"), read_word(&mem, "D196")), (left, i64::from(left > 0)));
            let alarm = (4..9).contains(&index);
            assert_eq!(read_real(&mem, "D116").as_f64(), if index < 4 { 0.0 } else if alarm { 10.0 } else { 7.0 });
            assert_eq!(read_word(&mem, "R2"), 0x100 | i64::from(alarm));
            assert_eq!(read_word(&mem, "D103"), if alarm { DEVIATION_ALARM } else { 0 });
        }
    }

    #[test]
    fn cascaded_setpoint_and_two_degree_history_keep_their_float_words() {
        let (op, mut mem) = fixture();
        word(&mut mem, "D101", 1 << 5);
        word(&mut mem, "D15", 1);
        word(&mut mem, "D16", 2);
        for (raw, value) in [
            ("D0", 59.0),
            ("D2", 60.012345),
            ("D122", 18381.123),
            ("D124", -15783.346),
            ("D150", 3.5),
            ("D156", 2.0),
            ("D158", 6.2),
            ("D160", 0.87),
            ("D164", 0.278),
            ("D166", 0.509),
            ("D202", 1.25),
            ("D206", 49.0),
            ("D208", 47.0),
            ("D210", -0.77),
            ("D212", 3.15),
            ("D214", -2.4),
            ("SD816", 1.0),
        ] {
            real(&mut mem, raw, value);
        }
        for expected in [
            [
                0xc0b61ffd, 0x4115fae2, 0xc1547ae2, 0x42480000, 0x42440000, 0xbf451eb8,
            ],
            [
                0x411be1e3, 0xbf7a1cb0, 0x413be76c, 0x426c0000, 0x42480000, 0x3f81947b,
            ],
        ] {
            op.run(&mut mem).unwrap();
            assert_eq!(read_real(&mem, "D114").bits(), 0x45937c6c);
            assert_eq!(read_real(&mem, "D116").bits(), 0x3f81947b);
            let actual = ["R0", "D202", "D214", "D206", "D208", "D212"]
                .map(|raw| read_real(&mem, raw).bits());
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn loop_stop_clears_mode_and_alarms_through_an_aliased_tag_pointer() {
        let (mut op, mut mem) = fixture();
        op.tag = arg(
            "M{b=M{b=d{s=R:a=0:vt=nn}:m=d{s=Zs:a=0:vt=nn}}:m=c{s=Ats:v=0}}",
            "A16",
        );
        mem.store_address(
            &arg("R0", "A32"),
            Address {
                base: "D100".into(),
                offset: 0,
            },
        )
        .unwrap();
        word(&mut mem, "D101", 0x8018);
        word(&mut mem, "D103", LOOP_STOP | DEVIATION_ALARM | 1);
        word(&mut mem, "D197", 0xffff);
        word(&mut mem, "R2", 0xffff);
        real(&mut mem, "SD816", 0.0);
        op.run(&mut mem).unwrap();
        assert_eq!(read_real(&mem, "R0").as_f64(), 0.0);
        assert_eq!(read_word(&mem, "R2"), 0xfffe);
        assert_eq!(read_word(&mem, "D101"), 0x8008);
        assert_eq!(read_word(&mem, "D103"), LOOP_STOP | 1);
        assert_eq!(read_word(&mem, "D197"), 0xffff);
    }

    #[test]
    fn direct_manual_tracking_blocks_integral_at_lower_output_limit() {
        let (op, mut mem) = fixture();
        word(&mut mem, "D101", MANUAL);
        word(&mut mem, "D14", 1);
        word(&mut mem, "D15", 1);
        word(&mut mem, "D16", 2);
        word(&mut mem, "D216", 1 << 2);
        real(&mut mem, "D156", 2.0);
        real(&mut mem, "D162", -1.0);
        for _ in 0..5 {
            op.run(&mut mem).unwrap();
        }
        assert_eq!(read_real(&mem, "R0").as_f64(), -20.0);
        assert_eq!(read_real(&mem, "D2").as_f64(), 60.0);
        assert_eq!(read_real(&mem, "D202").as_f64(), 0.0);
        assert_eq!(read_real(&mem, "D214").as_f64(), 0.0);
    }

    #[test]
    fn invalid_mode_cycle_and_upper_loop_tracking_leave_state_untouched() {
        for (mode, ct, cycle, track, error) in [
            (0x18, 1.0, 1.0, 0, "process_mode_invalid"),
            (0x10, 1.0, 0.0, 0, "process_division_by_zero"),
            (0x10, -1.0, 1.0, 0, "process_time_negative"),
            (0x10, 32767.5, 1.0, 0, "process_count_range"),
            (0x10, 1.0, 1.0, 1, "process_tracking_upper_loop"),
        ] {
            let (op, mut mem) = fixture();
            word(&mut mem, "D101", mode);
            real(&mut mem, "D146", ct);
            real(&mut mem, "SD816", cycle);
            word(&mut mem, "D15", track);
            word(&mut mem, "D16", 0);
            let before = mem.digest();
            assert_eq!(op.run(&mut mem).unwrap_err().split(':').next(), Some(error));
            assert_eq!(mem.digest(), before);
        }
    }
}
