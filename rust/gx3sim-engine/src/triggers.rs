//! Fixed scan and event execution type programs. The CPU manual is the source of the rules.
//!
//! A scan takes no simulated time, so a fixed scan program never cuts into another one: what
//! fell due since the previous scan runs just before the inputs of the next.
use crate::{Arg, CpuState, ProgramImage, Result, Scalar};
use gx3sim_ir::{Trigger, TrialIr};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Runs of fixed scan programs between two scans.
const LIMIT: u64 = 100_000;
/// Rounding of the scan time added up, in ms.
const SLACK: f64 = 1e-6;

pub(crate) enum Kind {
    FixedScan { ms: f64 },
    BitOn(Arg),
    WordBitOn(Arg, u8),
    Elapsed { ms: f64 },
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct State {
    /// The interval came while interrupts were disabled. However often, it runs once.
    pending: bool,
    /// The time from which the elapsed time counts.
    since_ms: f64,
    /// Whether the event program runs in this scan, decided in its turn.
    #[serde(skip)]
    runs: Option<bool>,
    /// Wall time of the runs outside the schedule of the current scan, for `scan_profiled`.
    #[serde(skip)]
    pub(crate) spent: Duration,
}

/// The triggers in the order of the program settings, with the name of each program.
pub(crate) fn compile(doc: &TrialIr) -> Result<Vec<(String, Kind)>> {
    let mut result = Vec::<(String, Kind)>::new();
    for name in doc.plan.sheets.iter().filter_map(|sheet| sheet.program_name.as_ref()) {
        let Some(trigger) = doc.plan.triggers.get(name) else {
            continue;
        };
        if result.iter().any(|(own, _)| own == name) {
            continue;
        }
        let kind = match trigger {
            Trigger::FixedScan { ms } => Kind::FixedScan { ms: *ms },
            Trigger::Elapsed { ms } => Kind::Elapsed { ms: *ms },
            Trigger::BitOn { device, bit: None } => Kind::BitOn(Arg::parse(device, "Abl", false)?),
            Trigger::BitOn { device, bit: Some(bit) } => Kind::WordBitOn(Arg::parse(device, "A16", false)?, *bit),
        };
        result.push((name.clone(), kind));
    }
    Ok(result)
}

impl ProgramImage {
    /// Until EI runs, no fixed scan program does.
    pub(crate) fn starts_disabled(triggers: &[(String, Kind)]) -> bool {
        triggers.iter().any(|(_, kind)| matches!(kind, Kind::FixedScan { .. }))
    }

    /// Run the fixed scan programs whose intervals ended after the previous scan, up to this one.
    pub(crate) fn run_due(&self, state: &mut CpuState) -> Result<()> {
        for own in &mut state.triggers {
            own.runs = None;
            own.spent = Duration::ZERO;
        }
        let Some(previous) = state.number.checked_sub(1) else {
            return Ok(());
        };
        let intervals = |scan: usize, ms: f64| ((scan as f64 * self.scan_ms + SLACK) / ms).floor() as u64;
        let mut due = Vec::new();
        for (index, (name, kind)) in self.triggers.iter().enumerate() {
            let Kind::FixedScan { ms } = kind else {
                continue;
            };
            let (from, to) = (intervals(previous, *ms), intervals(state.number, *ms));
            if to - from + due.len() as u64 > LIMIT {
                return Err(format!("fixed_scan_limit: {name} の周期 {ms}ms がスキャン周期 {}ms に対して短すぎます", self.scan_ms));
            }
            // Intervals are whole numbers of half milliseconds, so equal times compare equal.
            due.extend((from + 1..=to).map(|count| (count * (ms * 2.0) as u64, index)));
        }
        due.sort_unstable();
        for (_, index) in due {
            if state.memory.interrupts_enabled {
                self.run_program(state, index)?;
            } else {
                state.triggers[index].pending = true;
            }
        }
        Ok(())
    }

    /// Run what waited for EI, after the scan that enabled the interrupts.
    pub(crate) fn run_pending(&self, state: &mut CpuState) -> Result<()> {
        for index in 0..self.triggers.len() {
            if state.memory.interrupts_enabled && std::mem::take(&mut state.triggers[index].pending) {
                self.run_program(state, index)?;
            }
        }
        Ok(())
    }

    /// Whether a program with a trigger runs now that its turn in the scan has come.
    pub(crate) fn turn(&self, state: &mut CpuState, index: usize) -> Result<bool> {
        if let Some(runs) = state.triggers[index].runs {
            return Ok(runs);
        }
        let memory = &state.memory;
        let runs = match &self.triggers[index].1 {
            Kind::FixedScan { .. } => false,
            Kind::BitOn(bit) => memory.read(bit)?.bit()?,
            Kind::WordBitOn(word, bit) => memory.read(word).and_then(Scalar::integer)? >> bit & 1 == 1,
            Kind::Elapsed { ms } => memory.now_ms - state.triggers[index].since_ms + SLACK >= *ms,
        };
        let now = memory.now_ms;
        let own = &mut state.triggers[index];
        own.runs = Some(runs);
        if runs {
            own.since_ms = now;
        }
        Ok(runs)
    }

    fn run_program(&self, state: &mut CpuState, index: usize) -> Result<()> {
        let started = Instant::now();
        let mut skipped = None;
        for step in self.schedule.iter().filter(|step| step.trigger == Some(index)) {
            self.run_step(state, step, &mut skipped)?;
        }
        state.triggers[index].spent += started.elapsed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;

    fn relay(trigger: Trigger, scan_ms: f64) -> TrialIr {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
        let mut doc = gx3sim_ir::read_ir(path).unwrap();
        let name = doc.plan.sheets[0].program_name.get_or_insert("FIRST".into()).clone();
        doc.plan.triggers.insert(name, trigger);
        doc.trial.scan_ms = scan_ms;
        doc
    }

    #[test]
    fn waiting_and_elapsed_time_survive_a_checkpoint() {
        let doc = relay(Trigger::FixedScan { ms: 10.0 }, 10.0);
        let mut cpu = Engine::new(&doc).unwrap();
        assert!(!cpu.state.memory.interrupts_enabled);
        for _ in 0..2 {
            cpu.scan().unwrap();
        }
        assert!(cpu.state.triggers[0].pending);
        let mut restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
        assert!(restored.state.triggers[0].pending && !restored.state.memory.interrupts_enabled);
        restored.state.memory.interrupts_enabled = true;
        restored.program.run_pending(&mut restored.state).unwrap();
        assert!(!restored.state.triggers[0].pending);

        let doc = relay(Trigger::Elapsed { ms: 25.0 }, 10.0);
        let mut cpu = Engine::new(&doc).unwrap();
        // The time counts from the run, not from when it was due.
        for (scan, since) in [0.0, 0.0, 0.0, 30.0, 30.0, 30.0, 60.0].into_iter().enumerate() {
            cpu.scan().unwrap();
            assert_eq!(cpu.state.triggers[0].since_ms, since, "{scan}");
            cpu = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
        }
    }

    #[test]
    fn the_profile_charges_a_fixed_scan_program_for_its_own_runs() {
        let doc = relay(Trigger::FixedScan { ms: 0.5 }, 1000.0);
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.state.memory.interrupts_enabled = true;
        cpu.scan().unwrap();
        let profile = cpu.scan_profiled().unwrap();
        // 2000 runs before the scan.
        let spent = cpu.state.triggers[0].spent;
        assert!(!spent.is_zero());
        assert!(profile.programs.values().sum::<Duration>() >= spent);
    }

    #[test]
    fn too_many_intervals_in_a_scan_stop_the_trial() {
        let doc = relay(Trigger::FixedScan { ms: 0.5 }, 60_000.0);
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        assert!(cpu.scan().unwrap_err().to_string().contains("fixed_scan_limit"));
    }

    #[test]
    fn a_trigger_needs_a_program_that_the_scan_has() {
        let mut doc = relay(Trigger::FixedScan { ms: 10.0 }, 10.0);
        assert!(doc.validate().is_ok());
        doc.plan.triggers.insert("OTHER".into(), Trigger::Elapsed { ms: 1.0 });
        assert!(doc.validate().is_err());
    }
}
