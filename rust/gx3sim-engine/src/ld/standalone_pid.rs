//! The PID instruction without a loop table. As in the CPU, its history lives in the work area
//! after the parameters, in hundredths, so a cleared work area starts again from the first sample.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;
use std::collections::BTreeMap;

/// Whether a trial ran the instruction, in the place where a checkpoint of version 0.3.0 has the history. That version
/// kept the history outside the devices, so neither version can resume such a trial of the other. The bytes of the
/// trials without the instruction stay the same.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct Used(pub(crate) bool);

/// The history of version 0.3.0 begins with an `Option`, whose byte is 0 or 1, so it refuses this one.
const USED: (usize, u8) = (0, 2);

impl serde::Serialize for Used {
    fn serialize<S: serde::Serializer>(&self, out: S) -> std::result::Result<S::Ok, S::Error> {
        serde::Serialize::serialize(&BTreeMap::from_iter(self.0.then_some(USED)), out)
    }
}
impl<'de> serde::Deserialize<'de> for Used {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> std::result::Result<Self, D::Error> {
        struct Entries;
        impl<'de> serde::de::Visitor<'de> for Entries {
            type Value = Used;
            fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                out.write_str("the use of the PID instruction")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<Used, A::Error> {
                let old = || {
                    serde::de::Error::custom(
                        "a trial with the PID instruction saved by version 0.3.0 or earlier cannot be resumed: \
                         start a new trial, or resume it with the version that saved it",
                    )
                };
                // The first entry tells the versions apart. The rest of an old one has another shape.
                match map.next_entry::<usize, u8>()? {
                    None => Ok(Used(false)),
                    Some(USED) if map.next_entry::<usize, u8>()?.is_none() => Ok(Used(true)),
                    Some(_) => Err(old()),
                }
            }
        }
        input.deserialize_map(Entries)
    }
}

// The words of the work area.
const PROGRESS: u32 = 7;
const NEXT_TIME: u32 = 8;
const LAST_TIME: u32 = 9;
const PV: u32 = 10;
const PV_CHANGE: u32 = 12;
const DERIVATIVE: u32 = 14;
const ERROR: u32 = 16;
const OUTPUT: u32 = 18;
const WORDS: u32 = 20;

// What `PROGRESS` says.
const STARTED: i64 = 1;
const DIFFERENTIATED: i64 = 4;

pub(crate) struct Standalone {
    parameters: Arg,
    mv: Arg,
}
/// The instruction of a ladder. ST calculates the set value and the process value itself.
pub(super) struct Written {
    sv: Arg,
    pv: Arg,
    control: Standalone,
}
impl Written {
    pub(super) fn compile(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let arg = |n: usize, w| Arg::for_ld(&i.operands[n].operand, "A16s", w, labels);
        Ok(Self {
            sv: arg(0, false)?,
            pv: arg(1, false)?,
            control: Standalone::new(Arg::word_block(&i.operands[2].operand, "A16", false, labels)?, arg(3, true)?),
        })
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let (sv, pv) = (mem.read(&self.sv)?.integer()?, mem.read(&self.pv)?.integer()?);
        self.control.run(mem, sv, pv)
    }
}

/// The quotient without its fraction, whatever the signs.
fn quotient(value: i128, divisor: i128) -> Result<i64> {
    i64::try_from(value / divisor)
        .ok()
        .filter(|v| i32::try_from(*v).is_ok())
        .ok_or_else(|| "standalone_pid_output_overflow: 11ACH".into())
}

impl Standalone {
    pub(crate) fn new(parameters: Arg, mv: Arg) -> Self {
        Self { parameters, mv }
    }
    fn word(&self, mem: &Memory, offset: u32) -> Result<i64> {
        Ok(mem.read(&mem.block_word_arg(&self.parameters, offset)?)?.integer()? as i16 as i64)
    }
    fn put(&self, mem: &mut Memory, offset: u32, value: i64) -> Result<()> {
        let target = mem.block_word_arg(&self.parameters, offset)?;
        mem.write(&target, Scalar::Int(value & 0xffff))
    }
    pub(crate) fn run(&self, mem: &mut Memory, sv: i64, pv: i64) -> Result<()> {
        // Also when it only waits: the project may start with a history in the work area.
        mem.standalone_pid = Used(true);
        let param = |i| self.word(mem, i);
        let (ts, act, alpha, kp, ti, kd, td) =
            (param(0)?, param(1)?, param(2)?, param(3)?, param(4)?, param(5)?, param(6)?);
        if act & !0x27 != 0 || act & 0x24 == 0x24 {
            return Err("standalone_pid_act_unsupported".into());
        }
        if ts <= 0 {
            return Err("standalone_pid_sampling: 11A0H".into());
        }
        if !(0..100).contains(&alpha) {
            return Err("standalone_pid_filter: 11A1H".into());
        }
        if kp < 0 || ti < 0 || !(0..=200).contains(&kd) || td < 0 {
            return Err("standalone_pid_parameters".into());
        }
        mem.validate_word_block(&self.parameters, if act & 0x26 != 0 { 25 } else { WORDS })?;
        let (sv, pv) = (i64::from(sv as i16) * 100, i64::from(pv as i16) * 100);
        // The area keeps the low words of the times.
        let now = mem.now_ms as i64;
        let progress = param(PROGRESS)?;
        let started = progress & STARTED != 0;
        if started && i64::from((now - param(NEXT_TIME)?) as i16) < 0 {
            return Ok(());
        }
        let long = |i| Ok::<_, String>((param(i)? & 0xffff) | (param(i + 1)? << 16));
        // The increase of the output for a larger error: down in forward action, up in reverse action.
        let direction = if act & 1 != 0 { -1 } else { 1 };
        let (filtered, pv_change, derivative, error, last_output, change);
        if started {
            let last_pv = long(PV)?;
            filtered = ((100 - alpha) * pv + alpha * last_pv) / 100;
            pv_change = filtered - last_pv;
            error = filtered - sv;
            last_output = long(OUTPUT)?;
            // The derivative term as a fraction. The area keeps it without the fraction, the output with it.
            let (top, bottom) = if td == 0 {
                (0, 1)
            } else {
                let turn = pv_change - long(PV_CHANGE)?;
                (
                    i128::from(100 * td * 10) * i128::from(turn)
                        + i128::from(kd * td * 10) * i128::from(long(DERIVATIVE)?),
                    i128::from(100 * ts + kd * td * 10),
                )
            };
            derivative = quotient(top, bottom)?;
            let mut value = i128::from(error - long(ERROR)?) * bottom + top;
            let mut divisor = 100 * bottom;
            if ti != 0 {
                value = value * i128::from(ti * 100) + i128::from(ts * error) * bottom;
                divisor *= i128::from(ti * 100);
            }
            value *= i128::from(direction * kp);
            if ti != 0 && td != 0 && progress & DIFFERENTIATED == 0 {
                value *= 10;
                divisor *= 22;
            }
            change = quotient(value, divisor)?;
        } else {
            (filtered, pv_change, derivative, error) = (pv, 0, 0, pv - sv);
            last_output = i64::from(mem.read(&self.mv)?.integer()? as i16) * 100;
            let (top, bottom) = match (ti, td) {
                (0, 0) => (1, 1),
                (_, 0) => (10, 9),
                _ => (10, 12),
            };
            change = quotient(i128::from(direction * kp * error * top), i128::from(100 * bottom))?;
        }
        let mut output = last_output + change;
        let mut alarm = None;
        if act & 0x26 != 0 {
            let (in_up, in_down, out_up, out_down) = (param(20)?, param(21)?, param(22)?, param(23)?);
            if act & 2 != 0 && in_up.min(in_down) < 0 || act & 4 != 0 && out_up.min(out_down) < 0 {
                return Err("standalone_pid_alarm_range: 11AEH".into());
            }
            if act & 0x20 != 0 {
                if out_up < out_down {
                    return Err("standalone_pid_output_limits: 11ADH".into());
                }
                output = output.clamp(out_down * 100, out_up * 100);
            }
            let mut bits = 0;
            if act & 2 != 0 {
                bits |= i64::from(pv_change > in_up * 100) | (i64::from(-pv_change > in_down * 100) << 1)
            }
            if act & 4 != 0 {
                bits |= (i64::from(change > out_up * 100) << 2) | (i64::from(-change > out_down * 100) << 3)
            }
            alarm = Some(bits);
        }
        let mv = i16::try_from(output / 100).map_err(|_| "standalone_pid_output_overflow: 11ACH")?;
        // Samples missed while the instruction did not run are not made up for.
        let next = if started {
            let late = i64::from((now - param(NEXT_TIME)?) as i16);
            now - late + (late / ts + 1) * ts
        } else {
            now + ts
        };
        let differentiated = if started && td != 0 { DIFFERENTIATED } else { 0 };
        for (offset, value) in
            [(PROGRESS, STARTED | differentiated), (NEXT_TIME, next), (LAST_TIME, now)]
        {
            self.put(mem, offset, value)?;
        }
        for (offset, value) in [
            (PV, filtered),
            (PV_CHANGE, pv_change),
            (DERIVATIVE, derivative),
            (ERROR, error),
            (OUTPUT, output),
        ] {
            self.put(mem, offset, value)?;
            self.put(mem, offset + 1, value >> 16)?;
        }
        if let Some(bits) = alarm {
            self.put(mem, 24, bits)?;
        }
        mem.write(&self.mv, Scalar::Int(i64::from(mv)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use bincode::Options;

    /// One history of version 0.3.0: the time, and four fractions of a sign and digits.
    type Fraction = ((i8, Vec<u32>), (i8, Vec<u32>));
    type Old = BTreeMap<usize, (Option<f64>, Fraction, Fraction, Fraction, Fraction)>;

    #[test]
    fn a_checkpoint_resumes_the_instruction_and_versions_refuse_the_history_of_each_other() {
        let codec = bincode::DefaultOptions::new;
        let unused = codec().serialize(&Used(false)).unwrap();
        assert_eq!(unused, codec().serialize(&Old::new()).unwrap());
        assert_eq!(codec().deserialize::<Used>(&unused).unwrap(), Used(false));
        let used = codec().serialize(&Used(true)).unwrap();
        assert_eq!(codec().deserialize::<Used>(&used).unwrap(), Used(true));
        assert!(codec().deserialize::<Old>(&used).is_err());
        for time in [None, Some(250.)] {
            let one = || ((1, vec![3]), (1, vec![7]));
            let old = codec().serialize(&Old::from([(0, (time, one(), one(), one(), one()))])).unwrap();
            assert!(codec().deserialize::<Old>(&old).is_ok());
            let error = codec().deserialize::<Used>(&old).unwrap_err().to_string();
            assert!(error.contains("start a new trial"), "{error}");
        }

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
        let doc = gx3sim_ir::read_ir(path).unwrap();
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        let word = |device: &str| Arg::parse(device, "A16", true).unwrap();
        for (i, v) in [1, 1, 0, 150, 40, 0, 80].into_iter().enumerate() {
            cpu.state.memory.write(&word(&format!("D{i}")), Scalar::Int(v)).unwrap();
        }
        let area = Arg::word_block("D0", "A16", false, &LabelShapes::default()).unwrap();
        let pid = Standalone::new(area, word("D30"));
        let sample = |cpu: &mut Engine, pv| {
            cpu.state.memory.now_ms += 1.;
            pid.run(&mut cpu.state.memory, 500, pv).unwrap();
            cpu.state.memory.read(&word("D30")).unwrap().integer().unwrap()
        };
        for pv in [400, 407, 413] {
            sample(&mut cpu, pv);
        }
        let resumed = |cpu: &Engine| {
            let restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
            assert_eq!(restored.state.memory.standalone_pid, Used(true));
            restored
        };
        let mut restored = resumed(&cpu);
        for pv in [413, 440, 455] {
            assert_eq!(sample(&mut cpu, pv), sample(&mut restored, pv));
        }
        assert!(cpu.export_end().unwrap() == restored.export_end().unwrap());

        // A project that starts with a history whose next sample is still to come.
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        let next = cpu.state.memory.now_ms as i64 + 100;
        for (i, v) in [1000, 1, 0, 150, 40, 0, 80, STARTED, next].into_iter().enumerate() {
            cpu.state.memory.write(&word(&format!("D{i}")), Scalar::Int(v)).unwrap();
        }
        assert_eq!(cpu.state.memory.standalone_pid, Used(false));
        assert_eq!(sample(&mut cpu, 400), 0);
        resumed(&cpu);
    }

    #[test]
    fn the_history_is_in_the_work_area_and_a_cleared_one_starts_again() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
        let mut cpu = Engine::new(&gx3sim_ir::read_ir(path).unwrap()).unwrap();
        cpu.scan().unwrap();
        let mem = &mut cpu.state.memory;
        let word = |device: &str| Arg::parse(device, "A16", true).unwrap();
        // Ts 1 s, reverse action, Kp 150 %, Ti 4 s, Td 0.8 s.
        for (i, v) in [1000, 1, 0, 150, 40, 0, 80].into_iter().enumerate() {
            mem.write(&word(&format!("D{i}")), Scalar::Int(v)).unwrap();
        }
        let area = Arg::word_block("D0", "A16", false, &LabelShapes::default()).unwrap();
        let pid = Standalone::new(area, word("D30"));
        let sample = |mem: &mut Memory, now: f64, pv| {
            mem.now_ms = now;
            pid.run(mem, 500, pv).unwrap();
            mem.read(&word("D30")).unwrap().integer().unwrap()
        };
        // Values of the CPU simulator of GX Works3 (samples/st-pid.gx3).
        assert_eq!([(250., 400), (1250., 400), (2250., 407), (3250., 413)].map(|(t, pv)| sample(mem, t, pv)), [125, 142, 158, 182]);
        // Between two samples nothing changes.
        assert_eq!(sample(mem, 4249., 480), 182);
        // The time in the area is a word, so it goes past 32767 and 65535.
        mem.write(&word("D8"), Scalar::Int(65_000)).unwrap();
        assert_eq!(sample(mem, 64_999., 480), 182);
        assert_ne!(sample(mem, 65_000., 480), 182);
        assert_eq!(mem.read(&word("D8")).unwrap().integer().unwrap() & 0xffff, 66_000 - 65_536);
        // The first sample adds to the output that is there.
        mem.write(&word("D7"), Scalar::Int(0)).unwrap();
        mem.write(&word("D30"), Scalar::Int(1000)).unwrap();
        assert_eq!(sample(mem, 65_001., 400), 1125);
    }
}
