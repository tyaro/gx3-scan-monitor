//! CPU-wide velocity PID banks. As in the CPU, the history of a loop lives in its own
//! input/output area, so a cleared or different area starts from a zero history.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Bank {
    params: Vec<Vec<i64>>,
    loops: Vec<Loop>,
    budget: usize,
    started: bool,
    /// The stop mark of each loop in the area of the last PIDCONT.
    stop_marks: Vec<Arg>,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Loop {
    stopped: bool,
    /// The part of the elapsed time below the 10 ms unit kept in the area.
    below_unit_ms: f64,
    /// Whether there has been a sample, in any area.
    sampled: bool,
}

impl Bank {
    pub(crate) fn in_use(&self) -> bool {
        !self.params.is_empty()
    }
}

/// The place of the banks inside `Memory` in a checkpoint. It keeps the layout of version 0.3.0
/// with unused banks, so that checkpoints of trials without PID stay readable in both directions.
/// The history of 0.3.0 was not in the devices, so a bank in use there cannot be resumed.
pub(crate) mod unused_banks {
    use super::Bank;
    use serde::{de::Error, Deserialize, Deserializer, Serialize, Serializer};

    type Loop = (bool, Option<f64>, [f64; 5], bool);
    type Old = (Vec<Vec<i64>>, Vec<Loop>, usize, bool);

    pub(crate) fn serialize<S: Serializer>(
        _: &[Bank; 2],
        out: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        <[Old; 2]>::default().serialize(out)
    }
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        input: D,
    ) -> std::result::Result<[Bank; 2], D::Error> {
        if <[Old; 2]>::deserialize(input)? != <[Old; 2]>::default() {
            return Err(D::Error::custom(
                "a trial with PID instructions saved by version 0.3.0 or earlier cannot be resumed: \
                 start a new trial, or resume it with the version that saved it",
            ));
        }
        Ok(Default::default())
    }
}

// The words of one loop in the input/output area.
const SV: usize = 0;
const PV: usize = 1;
const MV: usize = 2;
const FILTERED: usize = 3;
const MANUAL_MV: usize = 4;
const MODE: usize = 5;
const ALARM: usize = 6;
const LAST_PV: usize = 7;
const OLDER_PV: usize = 8;
const LAST_ERROR: usize = 9;
const ELAPSED: usize = 10;
const RAW_MV: usize = 11;
const TAKEN_PV: usize = 13;
const STOPPED: usize = 14;
const STATE: usize = 15;
const REMAINDER: usize = 16;
const DERIVATIVE: usize = 18;

// What the last sample left in `STATE`.
/// It was the first automatic one after a manual one, or the error has been large ever since.
const RETURNED: i64 = 0xff;
const WAS_MANUAL: i64 = 0x100;
const NEGATIVE_ERROR: i64 = 0x200;
const LIMITED_MV: i64 = 0x2000;
const LIMITED_PV: i64 = 0x4000;
/// After `RETURNED`, the derivative term stays off while the error is larger. The CPU simulator does so with an
/// error of 21 and not with 16; the values between have not been compared.
const LARGE_ERROR: i64 = 20;
/// The integral time for control without the integral term.
const NO_INTEGRAL: i64 = 32767;

enum Command {
    Init,
    Continue,
    Run,
    Stop,
    Parameters,
}
pub(crate) struct Pid {
    op: Command,
    extended: bool,
    first: Arg,
    table: Option<Arg>,
}

/// What `PIDSTOP`, `PIDRUN` and `PIDPRMW` change in one loop.
enum Change<'a> {
    Stopped(bool),
    Parameters(&'a Arg),
}

fn word(mem: &Memory, base: &Arg, offset: usize) -> Result<i64> {
    mem.read(&mem.block_word_arg(base, offset as u32)?)?
        .integer()
}
fn unlimited(mem: &Memory, extended: bool, index: usize) -> Result<bool> {
    let number = if extended { 794 } else { 792 } + index / 16;
    Ok(mem
        .read(&Arg::parse(&format!("SD{number}"), "A16", false)?)?
        .integer()?
        & (1 << (index % 16))
        != 0)
}
fn params(
    mem: &Memory,
    base: &Arg,
    offset: usize,
    width: usize,
    unlimited: bool,
) -> Result<Vec<i64>> {
    let mut p = (offset..offset + width)
        .map(|i| Ok(word(mem, base, i)? as i16 as i64))
        .collect::<Result<Vec<_>>>()?;
    if p.iter()
        .zip([
            (0, 1),
            (1, 6000),
            (1, 10000),
            (1, 32767),
            (0, 30000),
            (0, 100),
        ])
        .any(|(v, (lo, hi))| !(lo..=hi).contains(v))
        || p[7] < p[6]
        || unlimited && (p[8] < 0 || p[9] < 0)
        || width == 14 && (p[10] != 0 || !(0..=30000).contains(&p[11]) || p[12] != 0 || p[13] != 0)
    {
        return Err(format!("pid_data_out_of_range: 3405H: {p:?}"));
    }
    if !unlimited {
        for v in &mut p[6..8] {
            *v = (*v).clamp(-50, 2050);
        }
        for v in &mut p[8..10] {
            *v = (*v).clamp(0, 2000);
        }
    }
    Ok(p)
}

impl Pid {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let operation = i.operation.trim_start_matches("S_");
        let extended = operation != i.operation;
        let suffix = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("PID condition".into()),
        };
        let name = if extended {
            format!("S{suffix}.{operation}")
        } else {
            format!("{operation}{suffix}")
        };
        let op = match operation {
            "PIDINIT" => Command::Init,
            "PIDCONT" => Command::Continue,
            "PIDRUN" => Command::Run,
            "PIDSTOP" => Command::Stop,
            "PIDPRMW" => Command::Parameters,
            _ => return Err("PID operation".into()),
        };
        let has_table = matches!(op, Command::Parameters);
        if name != i.ld_operation
            || types
                != if has_table {
                    &["A16", "A16"][..]
                } else {
                    &["A16"][..]
                }
        {
            return Err("PID signature".into());
        }
        let first = if matches!(op, Command::Init | Command::Continue) {
            Arg::word_block(&i.operands[0].operand, "A16", false, labels)?
        } else {
            Arg::for_ld(&i.operands[0].operand, "A16", false, labels)?
        };
        let table = if has_table {
            Some(Arg::word_block(
                &i.operands[1].operand,
                "A16",
                false,
                labels,
            )?)
        } else {
            None
        };
        Ok(Self {
            op,
            extended,
            first,
            table,
        })
    }
    /// `PIDINIT` or `PIDCONT` called in ST, with `S_` for incomplete derivation.
    pub(crate) fn statement(name: &str, first: Arg) -> Result<Self> {
        let name = name.to_ascii_uppercase();
        let operation = name.strip_prefix("S_").unwrap_or(&name);
        let op = match operation {
            "PIDINIT" => Command::Init,
            "PIDCONT" => Command::Continue,
            _ => return Err("PID operation".into()),
        };
        Ok(Self { op, extended: operation != name, first, table: None })
    }
    pub(crate) fn run(&self, mem: &mut Memory) -> Result<()> {
        let index = usize::from(self.extended);
        let mut bank = std::mem::take(&mut mem.cpu_pid[index]);
        let result = self.update(mem, &mut bank);
        mem.cpu_pid[index] = bank;
        result
    }
    fn update(&self, mem: &mut Memory, bank: &mut Bank) -> Result<()> {
        let width = if self.extended { 14 } else { 10 };
        if matches!(self.op, Command::Init) {
            let count = word(mem, &self.first, 0)? as usize;
            let budget = word(mem, &self.first, 1)? as usize;
            if !(1..=32).contains(&count) || !(1..=count).contains(&budget) {
                return Err(format!("pid_data_out_of_range: 3405H: ({count}, {budget})"));
            }
            mem.validate_word_block(&self.first, (2 + width * count) as u32)?;
            let parameters = (0..count)
                .map(|i| {
                    params(
                        mem,
                        &self.first,
                        2 + i * width,
                        width,
                        unlimited(mem, self.extended, i)?,
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            bank.params = parameters;
            bank.budget = budget;
            bank.loops.resize_with(count, Loop::default);
            return Ok(());
        }
        if matches!(self.op, Command::Continue) {
            if bank.params.is_empty() {
                return Err("pid_not_initialized: 3422H".into());
            }
            let stride = if self.extended { 23 } else { 18 };
            mem.validate_word_block(&self.first, (10 + stride * bank.loops.len()) as u32)?;
            let budget = if !bank.started && word(mem, &self.first, 0)? == 0 {
                bank.loops.len()
            } else {
                bank.budget
            };
            bank.stop_marks = (0..bank.loops.len())
                .map(|i| {
                    let mark = mem.block_word_arg(&self.first, (10 + stride * i + STOPPED) as u32)?;
                    mem.fixed_word(&mark)
                })
                .collect::<Result<Vec<_>>>()?;
            // Each execution adds the time of the scan, not the time since the last execution.
            let special = |device: &str| -> Result<f64> {
                Ok(mem.read(&Arg::parse(device, "A16", false)?)?.integer()? as f64)
            };
            let scan_ms = special("SD520")? + special("SD521")? / 1000.;
            let mut due = Vec::new();
            for (i, l) in bank.loops.iter_mut().enumerate() {
                if l.stopped {
                    continue;
                }
                let base = 10 + stride * i;
                let period_ms = (bank.params[i][1] * 10) as f64;
                let elapsed = if bank.started {
                    word(mem, &self.first, base + ELAPSED)? as f64 * 10. + l.below_unit_ms + scan_ms
                } else {
                    period_ms
                };
                if elapsed >= period_ms {
                    due.push((elapsed, i));
                }
                self.keep_elapsed(mem, base, l, elapsed)?;
            }
            due.sort_by(|(x, i), (y, j)| y.total_cmp(x).then(i.cmp(j)));
            for (elapsed, i) in due.into_iter().take(budget) {
                let base = 10 + stride * i;
                let unlimited = unlimited(mem, self.extended, i)?;
                let l = &mut bank.loops[i];
                self.sample(mem, base, &bank.params[i], l, unlimited)?;
                self.keep_elapsed(mem, base, l, elapsed % (bank.params[i][1] * 10) as f64)?;
            }
            bank.started = true;
            return Ok(());
        }
        let number = mem.read(&self.first)?.integer()?;
        let change = match &self.table {
            Some(table) => Change::Parameters(table),
            None => Change::Stopped(matches!(self.op, Command::Stop)),
        };
        change.apply(mem, bank, self.extended, number)
    }
    fn keep_elapsed(&self, mem: &mut Memory, base: usize, l: &mut Loop, ms: f64) -> Result<()> {
        let units = (ms / 10.).floor();
        l.below_unit_ms = ms - units * 10.;
        self.put(mem, base + ELAPSED, units as i64)
    }
    fn put(&self, mem: &mut Memory, offset: usize, value: i64) -> Result<()> {
        let target = mem.block_word_arg(&self.first, offset as u32)?;
        mem.write(&target, Scalar::Int(value & 0xffff))
    }
    /// One sample. The rules are those of the CPU simulator of GX Works3 (`samples/ld-pid.gx3`):
    /// every value is an integer, the integral carries its remainder, and the period is the setting.
    fn sample(
        &self,
        mem: &mut Memory,
        base: usize,
        p: &[i64],
        l: &mut Loop,
        unlimited: bool,
    ) -> Result<()> {
        let read = |i| Ok::<_, String>(word(mem, &self.first, base + i)? as i16 as i64);
        let long = |i| {
            let (low, high) = (
                word(mem, &self.first, base + i)? & 0xffff,
                word(mem, &self.first, base + i + 1)? & 0xffff,
            );
            Ok::<_, String>((low | high << 16) as i32 as i64)
        };
        let (mut sv, mut pv, mut mv, mut manual_mv) =
            (read(SV)?, read(PV)?, read(MV)?, read(MANUAL_MV)?);
        let taken = pv;
        let (mode, mut alarm) = (read(MODE)?, read(ALARM)?);
        let (last_pv, older_pv, last_error) = (read(LAST_PV)?, read(OLDER_PV)?, read(LAST_ERROR)?);
        let (last_raw, remainder) = (long(RAW_MV)?, long(REMAINDER)?);
        let last_derivative = if self.extended { long(DERIVATIVE)? } else { 0 };
        if mode != 0 && mode != 1 {
            return Err(format!("pid_data_out_of_range: 3405H: MAN/AUTO={mode}"));
        }
        if !unlimited {
            sv = sv.clamp(0, 2000);
            pv = pv.clamp(-50, 2050);
            manual_mv = manual_mv.clamp(-50, 2050)
        }
        let (period, gain, integral_time, derivative_time) = (p[1], p[2], p[3], p[4]);
        let sign = if p[0] != 0 { -1 } else { 1 };
        let filtered = (pv * 100 + p[5] * (last_pv - pv)) / 100;
        let mut error = (sign * (filtered - sv)).clamp(-32768, 32767);
        let state = read(STATE)?;
        let was_manual = state & WAS_MANUAL != 0;
        if was_manual {
            let relay = if self.extended { "SM794" } else { "SM792" };
            if !mem.read(&Arg::parse(relay, "Abl", false)?)?.bit()? {
                self.put(mem, base + SV, filtered)?;
                error = 0;
            }
        }
        let derivative_off = state & RETURNED != 0 && error.abs() > LARGE_ERROR;
        let acceleration = if derivative_off { 0 } else { sign * (filtered - 2 * last_pv + older_pv) };
        let mut derivative = 0;
        let mut added = 0;
        let proportional = if self.extended {
            // Kept in units of 0.01.
            let divisor = p[11] * period + 100 * derivative_time;
            if derivative_off {
                derivative = last_derivative;
            } else if divisor != 0 {
                derivative =
                    derivative_time * (p[11] * acceleration + last_derivative) * 100 / divisor;
                added = derivative;
            }
            gain * ((error - last_error) * 100 + added) / 10_000
        } else {
            gain * ((error - last_error) * period + derivative_time * acceleration) / (100 * period)
        };
        let accumulated =
            if integral_time == NO_INTEGRAL { 0 } else { error * gain * period + remainder };
        let divisor = integral_time * 1000;
        let raw = mv + proportional + accumulated / divisor;
        if (raw - last_raw).abs() > p[8] {
            alarm |= 2
        }
        if (filtered - last_pv).abs() > p[9] {
            alarm |= 1
        }
        let output = raw.clamp(p[6], p[7]);
        let mut state = match mode {
            1 => WAS_MANUAL,
            _ if was_manual || derivative_off => RETURNED,
            _ => 0,
        };
        for (flag, on) in [
            (NEGATIVE_ERROR, error < 0),
            (LIMITED_MV, raw != output),
            (LIMITED_PV, pv != taken),
        ] {
            if on {
                state |= flag;
            }
        }
        mv = if mode == 1 && !was_manual && l.sampled {
            // The first manual sample after an automatic one, or in another area, hands its output to the
            // manual MV. The very first sample of the loop takes the manual MV instead.
            self.put(mem, base + MANUAL_MV, output)?;
            output
        } else if mode == 1 || was_manual {
            manual_mv
        } else {
            output
        };
        for (i, value) in [
            (PV, pv),
            (MV, mv),
            (FILTERED, filtered),
            (ALARM, alarm),
            (LAST_PV, filtered),
            (OLDER_PV, last_pv),
            (LAST_ERROR, error),
            (RAW_MV, raw),
            (RAW_MV + 1, raw >> 16),
            (TAKEN_PV, taken),
            (STATE, state),
            (REMAINDER, accumulated % divisor),
            (REMAINDER + 1, (accumulated % divisor) >> 16),
        ] {
            self.put(mem, base + i, value)?;
        }
        if self.extended {
            self.put(mem, base + DERIVATIVE, derivative)?;
            self.put(mem, base + DERIVATIVE + 1, derivative >> 16)?;
        }
        l.sampled = true;
        Ok(())
    }
}

impl Change<'_> {
    fn apply(&self, mem: &mut Memory, bank: &mut Bank, extended: bool, number: i64) -> Result<()> {
        if bank.params.is_empty() || matches!(self, Self::Stopped(_)) && !bank.started {
            return Err("pid_not_initialized: 3422H".into());
        }
        let index = (1..=bank.loops.len())
            .position(|known| known as i64 == number)
            .ok_or_else(|| format!("pid_data_out_of_range: 3405H: loop={number}"))?;
        match self {
            Self::Parameters(table) => {
                let width = if extended { 14 } else { 10 };
                bank.params[index] = params(mem, table, 0, width, unlimited(mem, extended, index)?)?;
            }
            Self::Stopped(stop) => {
                bank.loops[index].stopped = *stop;
                if let Some(mark) = bank.stop_marks.get(index) {
                    mem.write(mark, Scalar::Int(if *stop { 0xff00 } else { 0 }))?;
                }
            }
        }
        Ok(())
    }
}

/// `PIDSTOP`, `PIDRUN` or `PIDPRMW` called in ST, which calculates the number of the loop itself.
pub(crate) struct OneLoop {
    extended: bool,
    stop: bool,
    table: Option<Arg>,
}

impl OneLoop {
    /// `table` is the parameters of `PIDPRMW`.
    pub(crate) fn statement(name: &str, table: Option<Arg>) -> Result<Self> {
        let name = name.to_ascii_uppercase();
        let operation = name.strip_prefix("S_").unwrap_or(&name);
        let stop = match (operation, &table) {
            ("PIDSTOP", None) => true,
            ("PIDRUN", None) | ("PIDPRMW", Some(_)) => false,
            _ => return Err("PID operation".into()),
        };
        Ok(Self { extended: operation != name, stop, table })
    }
    pub(crate) fn run(&self, mem: &mut Memory, number: i64) -> Result<()> {
        let change = self.table.as_ref().map_or(Change::Stopped(self.stop), Change::Parameters);
        let index = usize::from(self.extended);
        let mut bank = std::mem::take(&mut mem.cpu_pid[index]);
        let result = change.apply(mem, &mut bank, self.extended, number);
        mem.cpu_pid[index] = bank;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;

    fn engine() -> (gx3sim_ir::TrialIr, Engine) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
        let doc = gx3sim_ir::read_ir(path).unwrap();
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        (doc, cpu)
    }
    fn arg(text: &str) -> Arg {
        Arg::parse(text, "A16", false).unwrap()
    }
    fn set(cpu: &mut Engine, device: &str, value: i64) {
        cpu.state.memory.write(&arg(device), Scalar::Int(value)).unwrap()
    }
    fn get(cpu: &Engine, device: &str) -> i64 {
        cpu.state.memory.read(&arg(device)).unwrap().integer().unwrap()
    }
    fn run(cpu: &mut Engine, op: Command, first: &str) {
        let first = match op {
            Command::Init | Command::Continue => Arg::word_block(first, "A16", false, &LabelShapes::default()),
            _ => Arg::parse(first, "A16", false),
        };
        let pid = Pid { op, extended: false, first: first.unwrap(), table: None };
        pid.run(&mut cpu.state.memory).unwrap()
    }
    /// One loop with a period of 10 ms and a scan of 10 ms: SV 500, PV 400, MV 100.
    fn start(cpu: &mut Engine, area: &str, first: u32) {
        for (i, v) in [1, 1, 1, 1, 100, 100, 10, 0, 0, 2000, 2000, 2000].into_iter().enumerate() {
            set(cpu, &format!("D{i}"), v)
        }
        for (i, v) in [500, 400, 100].into_iter().enumerate() {
            set(cpu, &format!("D{}", first as usize + 10 + i), v)
        }
        set(cpu, "SD520", 10);
        run(cpu, Command::Init, "D0");
        run(cpu, Command::Continue, area)
    }

    #[test]
    fn statements_that_name_one_loop_do_what_the_instructions_do() {
        let (_, mut cpu) = engine();
        let one = |name: &str, table: Option<&str>| {
            let table = table.map(|at| Arg::word_block(at, "A16", false, &LabelShapes::default()).unwrap());
            OneLoop::statement(name, table).unwrap()
        };
        let refused = |change: &OneLoop, cpu: &mut Engine, number| {
            change.run(&mut cpu.state.memory, number).unwrap_err()
        };
        assert!(refused(&one("PIDSTOP", None), &mut cpu, 1).contains("3422H"));
        start(&mut cpu, "D100", 100);
        one("PIDSTOP", None).run(&mut cpu.state.memory, 1).unwrap();
        assert!(cpu.state.memory.cpu_pid[0].loops[0].stopped);
        one("pidrun", None).run(&mut cpu.state.memory, 1).unwrap();
        assert!(!cpu.state.memory.cpu_pid[0].loops[0].stopped);
        set(&mut cpu, "D4", 250);
        one("PIDPRMW", Some("D2")).run(&mut cpu.state.memory, 1).unwrap();
        assert_eq!(cpu.state.memory.cpu_pid[0].params[0][2], 250);
        for number in [-1, 0, 2] {
            assert!(refused(&one("PIDSTOP", None), &mut cpu, number).contains("3405H"));
        }
        // The loops of the S_ forms are others, which have not been initialized.
        assert!(refused(&one("S_PIDSTOP", None), &mut cpu, 1).contains("3422H"));
        assert!(OneLoop::statement("PIDPRMW", None).is_err() && OneLoop::statement("PIDCONT", None).is_err());
    }

    #[test]
    fn stop_and_run_mark_the_area_of_the_last_pidcont() {
        let (_, mut cpu) = engine();
        set(&mut cpu, "Z0", 20);
        start(&mut cpu, "M{b=d{s=D:a=100:vt=nn}:m=d{s=Zs:a=0:vt=nn}}", 120);
        set(&mut cpu, "Z0", 40);
        set(&mut cpu, "D164", 77);
        run(&mut cpu, Command::Stop, "D0");
        assert_eq!((get(&cpu, "D144"), get(&cpu, "D164")), (0xff00, 77));
        run(&mut cpu, Command::Run, "D0");
        assert_eq!((get(&cpu, "D144"), get(&cpu, "D164")), (0, 77));
    }

    #[test]
    fn a_checkpoint_resumes_pid_and_refuses_the_history_of_an_earlier_version() {
        let (doc, mut cpu) = engine();
        let unused = cpu.export_end().unwrap();
        start(&mut cpu, "D100", 100);
        let saved = cpu.export_end().unwrap();
        let mut restored = Engine::import_end(&doc, &saved).unwrap();
        let before = get(&cpu, "D112");
        for pv in [410, 450, 480] {
            for cpu in [&mut cpu, &mut restored] {
                set(cpu, "D111", pv);
                run(cpu, Command::Continue, "D100");
            }
        }
        assert_ne!(get(&cpu, "D112"), before);
        assert_eq!(cpu.end_digest(), restored.end_digest());
        assert!(cpu.export_end().unwrap() == restored.export_end().unwrap());

        // Version 0.3.0 wrote its banks here. Unused ones are the same bytes, used ones are refused.
        type Loop = (bool, Option<f64>, f64, f64, f64, f64, f64, bool);
        type Old = (Vec<Vec<i64>>, Vec<Loop>, usize, bool);
        let old = |bank: Old| bincode::serialize(&[bank, Old::default()]).unwrap();
        let read = |bytes: &[u8]| {
            let mut input = bincode::Deserializer::from_slice(bytes, bincode::DefaultOptions::new().with_fixint_encoding());
            unused_banks::deserialize(&mut input)
        };
        use bincode::Options;
        let mut new = Vec::new();
        let banks = <[Bank; 2]>::default();
        unused_banks::serialize(&banks, &mut bincode::Serializer::new(&mut new, bincode::DefaultOptions::new().with_fixint_encoding())).unwrap();
        assert_eq!(new, old(Old::default()));
        assert!(read(&new).is_ok());
        let used = (vec![vec![1; 10]], vec![(false, Some(20.), 1., 2., 3., 4., 5., true)], 1, true);
        let error = read(&old(used)).err().unwrap().to_string();
        assert!(error.contains("start a new trial"), "{error}");
        assert!(Engine::import_end(&doc, &unused).is_ok());
    }
}
