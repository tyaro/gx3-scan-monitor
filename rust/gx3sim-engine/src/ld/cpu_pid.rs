//! CPU-wide velocity PID banks and their sampled loop histories.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Bank {
    params: Vec<Vec<i64>>,
    loops: Vec<Loop>,
    budget: usize,
    started: bool,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Loop {
    stopped: bool,
    last: Option<f64>,
    pv: f64,
    older: f64,
    error: f64,
    derivative: f64,
    mv: f64,
    manual: bool,
}

enum Command {
    Init,
    Continue,
    Run,
    Stop,
    Parameters,
}
pub(super) struct Pid {
    op: Command,
    extended: bool,
    first: Arg,
    table: Option<Arg>,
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
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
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
        if bank.params.is_empty()
            || matches!(self.op, Command::Run | Command::Stop) && !bank.started
        {
            return Err("pid_not_initialized: 3422H".into());
        }
        if matches!(self.op, Command::Continue) {
            let stride = if self.extended { 23 } else { 18 };
            mem.validate_word_block(&self.first, (10 + stride * bank.loops.len()) as u32)?;
            let budget = if !bank.started && word(mem, &self.first, 0)? == 0 {
                bank.loops.len()
            } else {
                bank.budget
            };
            let mut due: Vec<_> = bank
                .loops
                .iter()
                .enumerate()
                .filter(|(i, l)| {
                    !l.stopped
                        && l.last.is_none_or(|last| {
                            mem.now_ms - last >= (bank.params[*i][1] * 10) as f64
                        })
                })
                .map(|(i, l)| (l.last.unwrap_or(f64::NEG_INFINITY), i))
                .collect();
            due.sort_by(|(x, i), (y, j)| x.total_cmp(y).then(i.cmp(j)));
            for (_, i) in due.into_iter().take(budget) {
                self.sample(
                    mem,
                    10 + stride * i,
                    &bank.params[i],
                    &mut bank.loops[i],
                    unlimited(mem, self.extended, i)?,
                )?;
            }
            bank.started = true;
            return Ok(());
        }
        let number = mem.read(&self.first)?.integer()? as usize;
        if !(1..=bank.loops.len()).contains(&number) {
            return Err(format!("pid_data_out_of_range: 3405H: loop={number}"));
        }
        let index = number - 1;
        if let Some(table) = &self.table {
            bank.params[index] =
                params(mem, table, 0, width, unlimited(mem, self.extended, index)?)?;
        } else {
            let l = &mut bank.loops[index];
            let stop = matches!(self.op, Command::Stop);
            if !stop && l.stopped && l.last.is_some() {
                l.last = Some(mem.now_ms)
            }
            l.stopped = stop;
        }
        Ok(())
    }
    fn sample(
        &self,
        mem: &mut Memory,
        base: usize,
        p: &[i64],
        l: &mut Loop,
        unlimited: bool,
    ) -> Result<()> {
        let read = |i| Ok::<_, String>(word(mem, &self.first, base + i)? as i16 as f64);
        let (mut sv, mut pv, mv, mut manual_mv, mode, mut alarm) = (
            read(0)?,
            read(1)?,
            read(2)?,
            read(4)?,
            read(5)? as i64,
            read(6)? as i64,
        );
        if mode != 0 && mode != 1 {
            return Err(format!("pid_data_out_of_range: 3405H: MAN/AUTO={mode}"));
        }
        if !unlimited {
            sv = sv.clamp(0., 2000.);
            pv = pv.clamp(-50., 2050.);
            manual_mv = manual_mv.clamp(-50., 2050.)
        }
        let (prev, older, previous_mv) = if l.last.is_some() {
            (l.pv, l.older, l.mv)
        } else {
            (pv, pv, mv)
        };
        let filtered = pv + p[5] as f64 / 100. * (prev - pv);
        let sign = if p[0] != 0 { -1. } else { 1. };
        let mut error = sign * (filtered - sv);
        let period = l.last.map_or(p[1] as f64, |last| {
            ((mem.now_ms - last) / 10.).floor().max(1.)
        });
        let acceleration = sign * (filtered - 2. * prev + older);
        let derivative = if self.extended {
            let gain = p[11] as f64 / 100.;
            let denominator = period * gain + p[4] as f64;
            if denominator == 0. {
                0.
            } else {
                p[4] as f64 * (gain * acceleration + l.derivative) / denominator
            }
        } else {
            p[4] as f64 / period * acceleration
        };
        let mut writes = vec![(3, filtered as i64)];
        let output = if mode == 1 {
            if l.last.is_some() && !l.manual {
                writes.push((4, mv as i64))
            }
            let relay = if self.extended { "SM794" } else { "SM792" };
            if !mem.read(&Arg::parse(relay, "Abl", false)?)?.bit()? {
                writes.push((0, pv as i64));
                error = 0.
            }
            previous_mv
        } else {
            let output = if l.manual {
                manual_mv
            } else {
                let delta = p[2] as f64 / 100.
                    * (error - l.error + period / (10 * p[3]) as f64 * error + derivative);
                (previous_mv + delta).clamp(p[6] as f64, p[7] as f64)
            };
            writes.push((2, output as i64));
            if (output - previous_mv).abs() > p[8] as f64 {
                alarm |= 2
            }
            output
        };
        if (filtered - prev).abs() > p[9] as f64 {
            alarm |= 1
        }
        writes.push((6, alarm));
        for (i, v) in writes {
            let target = mem.block_word_arg(&self.first, (base + i) as u32)?;
            mem.write(&target, Scalar::Int(v & 65535))?;
        }
        l.last = Some(mem.now_ms);
        l.older = prev;
        l.pv = filtered;
        l.error = error;
        l.derivative = derivative;
        l.mv = output;
        l.manual = mode != 0;
        Ok(())
    }
}
