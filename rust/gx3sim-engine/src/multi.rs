//! Independent PLCs on a shared virtual timeline.
mod checkpoint;
mod link;

use crate::memory::external::RefreshRange;
use crate::memory::Memory;
use crate::scan_boundary::{DeviceRange, ScanEnd, ScanIo, ScanRunner};
use crate::Engine;
pub use link::{Endpoint, LinkArea, Member, Network, Route, Transfer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::thread;
use std::time::Duration;

#[derive(Debug)]
pub struct StationError {
    pub station: usize,
    pub message: String,
}

struct Station {
    period: Duration,
    runner: ScanRunner,
    refresh: Vec<RefreshRange>,
    outages: Vec<(Duration, Duration)>,
    last_end: Option<Duration>,
    /// The power was cut during the trial: until its first END this station neither sends nor receives.
    power_cut: bool,
}

/// Suppress this station's scans and transmissions in [start, end).
#[derive(Clone, Deserialize, Serialize)]
pub struct StationOutage {
    pub station: usize,
    pub start: Duration,
    pub end: Duration,
}

impl Station {
    fn offline(&self, now: Duration) -> bool {
        self.outages
            .iter()
            .any(|&(start, end)| start <= now && now < end)
    }

    fn starting(&self) -> bool {
        self.power_cut && self.last_end.is_none()
    }

    fn can_transmit(&self, now: Duration) -> bool {
        !self.starting()
            && self.outages
            .iter()
            .rev()
            .find(|&&(start, _)| start <= now)
            .is_none_or(|&(_, end)| now >= end && self.last_end.is_some_and(|last| last >= end))
    }
}

pub struct MultiPlc {
    stations: Vec<Station>,
    due: BTreeSet<(Duration, usize)>,
    networks: Vec<link::CyclicNetwork>,
    last_time: Option<Duration>,
}

#[derive(Default)]
pub struct Step {
    pub ends: Vec<(usize, ScanEnd)>,
    pub transfers: Vec<Transfer>,
}

impl MultiPlc {
    pub fn new(engines: Vec<Engine>) -> Result<Self, StationError> {
        let mut stations = Vec::with_capacity(engines.len());
        let mut due = BTreeSet::new();
        for (station, engine) in engines.into_iter().enumerate() {
            let period = Duration::try_from_secs_f64(engine.program.scan_ms / 1000.0)
                .ok()
                .filter(|period| !period.is_zero())
                .ok_or_else(|| StationError {
                    station,
                    message: "スキャン周期は正の値で、1 ns 以上の精度で指定してください".into(),
                })?;
            stations.push(Station {
                period,
                runner: ScanRunner::new(engine),
                refresh: Vec::new(),
                outages: Vec::new(),
                last_end: None,
                power_cut: false,
            });
            due.insert((Duration::ZERO, station));
        }
        Ok(Self {
            stations,
            due,
            networks: Vec::new(),
            last_time: None,
        })
    }

    /// Keep the original scan phase and freeze CPU state during each outage.
    pub fn with_outages(mut self, mut outages: Vec<StationOutage>) -> Result<Self, String> {
        if self.last_time.is_some()
            || !self
                .stations
                .iter()
                .all(|station| station.outages.is_empty() && station.last_end.is_none())
        {
            return Err("局停止の設定は試走前に一度だけ指定してください".into());
        }
        outages.sort_by_key(|outage| (outage.station, outage.start));
        for outage in outages {
            let station = self
                .stations
                .get_mut(outage.station)
                .ok_or_else(|| format!("局停止のPLC番号 {} が未登録です", outage.station))?;
            if outage.start >= outage.end
                || station
                    .outages
                    .last()
                    .is_some_and(|&(_, end)| end > outage.start)
            {
                return Err(format!(
                    "PLC {} の局停止時間が不正または重複しています",
                    outage.station
                ));
            }
            station.outages.push((outage.start, outage.end));
        }
        Ok(self)
    }

    /// Stop the scans and transmissions of one station after the current boundary, until `resume`.
    pub fn suspend(&mut self, station: usize) -> Result<(), String> {
        let now = self.after_boundary();
        let plc = self.station_mut(station)?;
        if plc.starting() {
            return Err("電源を入れ直している途中です".into());
        }
        match plc.outages.last() {
            Some(&(_, Duration::MAX)) => return Err("すでに止まっています".into()),
            Some(&(_, end)) if end > now => {
                return Err("局停止の設定が残っている間は、止められません".into())
            }
            _ => plc.outages.push((now, Duration::MAX)),
        }
        Ok(())
    }

    /// Let a suspended station go on. It scans at the next time of its original phase.
    pub fn resume(&mut self, station: usize) -> Result<(), String> {
        let now = self.after_boundary();
        let plc = self.station_mut(station)?;
        match plc.outages.last_mut() {
            Some((start, end)) if *end == Duration::MAX => {
                *end = now;
                if *start == now {
                    plc.outages.pop();
                }
                Ok(())
            }
            _ => Err("止めた局ではありません".into()),
        }
    }

    /// The scans of the current boundary are done, so an outage begins or ends just after it.
    fn after_boundary(&self) -> Duration {
        self.last_time.map_or(Duration::ZERO, |now| now + Duration::from_nanos(1))
    }

    fn station_mut(&mut self, station: usize) -> Result<&mut Station, String> {
        self.stations
            .get_mut(station)
            .ok_or_else(|| format!("PLC番号 {station} が未登録です"))
    }

    /// Cut the power of one station at the current boundary and return it at `on`; the others go on.
    /// Latched devices, retained labels and the clock survive as in `ScanRunner::restart`. Its scans
    /// keep their phase: the first one, whose time is returned, is the first due at or after `on`.
    /// `io` handles taken before this call stop; take a new one.
    pub fn cycle_power(
        &mut self,
        station: usize,
        doc: &gx3sim_ir::TrialIr,
        on: Duration,
    ) -> Result<Duration, String> {
        let now = self.last_time.ok_or("電源を入れ直せる確定時刻がありません")?;
        let plc = self
            .stations
            .get_mut(station)
            .ok_or_else(|| format!("PLC番号 {station} が未登録です"))?;
        let last = match plc.last_end {
            Some(last) => last,
            None if plc.power_cut => return Err("電源を入れ直している途中です".into()),
            None => return Err("最初のスキャンが終わってから電源を入れ直してください".into()),
        };
        let due = self
            .due
            .iter()
            .find(|(_, index)| *index == station)
            .map(|&(due, _)| due)
            .ok_or("次のスキャンの時刻がありません")?;
        // Every phase starts at zero, so a due time is a multiple of the period.
        let first = due.max(
            on.as_nanos()
                .div_ceil(plc.period.as_nanos())
                .checked_mul(plc.period.as_nanos())
                .and_then(|nanos| u64::try_from(nanos).ok())
                .map(Duration::from_nanos)
                .ok_or("電源を入れる時刻が範囲を超えています")?,
        );
        // An outage freezes the clock and would move the first scan again.
        if plc.outages.iter().any(|&(start, end)| start <= first && now < end) {
            return Err("局停止の設定と重なる時間には、電源を入れ直せません".into());
        }
        let mut runner = plc.runner.restart(doc)?;
        // The first scan reads the clock as it stands, without adding a period of its own.
        runner.pass_time(first - last)?;
        plc.runner = runner;
        plc.last_end = None;
        plc.power_cut = true;
        for range in &mut plc.refresh {
            range.sample = Default::default();
        }
        self.due.remove(&(due, station));
        self.due.insert((first, station));
        Ok(first)
    }

    /// Install the link configuration before starting the virtual timeline.
    pub fn with_networks(mut self, networks: Vec<Network>) -> Result<Self, String> {
        if self.due.first().is_some_and(|(time, _)| !time.is_zero()) {
            return Err("リンク設定は試走の開始前に指定してください".into());
        }
        for station in &mut self.stations {
            station.refresh.clear();
        }
        self.networks = link::compile(networks, &mut self.stations)?;
        Ok(self)
    }

    pub fn next_time(&self) -> Option<Duration> {
        self.due
            .first()
            .map(|&(time, _)| time)
            .into_iter()
            .chain(self.networks.iter().map(|network| network.next))
            .min()
    }

    /// Current whole-step boundary, including link-only steps. Unavailable
    /// before the first step or after a partially failed step.
    pub fn last_time(&self) -> Option<Duration> {
        self.last_time
    }

    /// Count of successful scans for this station (the first END is scan zero).
    pub fn scan_number(&self, station: usize) -> usize {
        self.stations[station].runner.scan_number()
    }

    pub fn station_end_time(&self, station: usize) -> Option<Duration> {
        self.stations[station].last_end
    }

    pub fn io(&self, station: usize) -> ScanIo {
        self.stations[station].runner.io()
    }

    pub fn observe_end(
        &self,
        station: usize,
        ranges: &[DeviceRange],
    ) -> Result<Vec<Result<Vec<u16>, String>>, String> {
        self.stations[station].runner.observe_end(ranges)
    }

    pub fn unit_word_at_end(&self, station: usize, unit: u32, address: u64) -> Result<u16, String> {
        self.stations[station]
            .runner
            .unit_word_at_end(unit, address)
    }

    pub fn end_digest(&self, station: usize) -> Result<String, String> {
        self.stations[station].runner.end_digest()
    }

    /// Hash only the committed ENDs, returning their results in step order.
    pub fn end_digests(&self, ends: &[(usize, ScanEnd)]) -> Vec<Result<String, String>> {
        let memories: Vec<_> = ends
            .iter()
            .map(|(station, _)| self.stations[*station].runner.memory_at_end())
            .collect();
        // Reserve CPUs for the caller's label record producers.
        let workers =
            thread::available_parallelism().map_or(1, |count| count.get().saturating_sub(2).max(1));
        memories.chunks(workers).flat_map(digest_group).collect()
    }

    /// Run every station due at the next instant, in the configured order.
    pub fn advance(&mut self) -> Result<Vec<(usize, ScanEnd)>, StationError> {
        Ok(self.step()?.ends)
    }

    /// Run due stations and then sample their committed images for due links.
    pub fn step(&mut self) -> Result<Step, StationError> {
        let mut step = Step::default();
        self.step_into(&mut step)?;
        Ok(step)
    }

    /// Preserve earlier successful ENDs when a later station at this instant stops.
    pub fn step_into(&mut self, step: &mut Step) -> Result<(), StationError> {
        self.step_with(step, false)
    }

    /// Compute due scans concurrently for a local trial. Inputs may be queued
    /// between steps. Live I/O handles and coupled CPUs require serial steps.
    pub fn step_parallel_into(&mut self, step: &mut Step) -> Result<(), StationError> {
        self.step_with(step, true)
    }

    fn step_with(&mut self, step: &mut Step, parallel: bool) -> Result<(), StationError> {
        step.ends.clear();
        step.transfers.clear();
        let Some(now) = self.next_time() else {
            return Ok(());
        };
        let workers = if parallel {
            if let Some(station) = self
                .stations
                .iter()
                .position(|plc| !plc.runner.supports_parallel_scan())
            {
                return Err(StationError {
                    station,
                    message: "並列試走には外部I/Oの接続や二重化連携のないPLCが必要です".into(),
                });
            }
            thread::available_parallelism().map_or(1, |count| count.get())
        } else {
            1
        };
        // A failed station or link phase can leave individual committed ENDs,
        // but only a whole step is a valid multi-station checkpoint boundary.
        self.last_time = None;
        for (station, plc) in self.stations.iter().enumerate() {
            if plc.offline(now) && self.due.contains(&(now, station)) {
                let next = next_scan_time(now, station, plc.period)?;
                self.due.remove(&(now, station));
                self.due.insert((next, station));
            }
        }
        if workers > 1
            && self
                .due
                .range((now, 0)..=(now, usize::MAX))
                .nth(1)
                .is_some()
        {
            self.scan_due_parallel(now, step, workers)?;
        } else {
            self.scan_due_serial(now, step)?;
        }
        step.transfers = link::cycle(now, &mut self.networks, &mut self.stations)?;
        self.last_time = Some(now);
        Ok(())
    }

    fn scan_due_serial(&mut self, now: Duration, step: &mut Step) -> Result<(), StationError> {
        while let Some(&(time, station)) = self.due.first() {
            if time != now {
                break;
            }
            let plc = &mut self.stations[station];
            let next = next_scan_time(now, station, plc.period)?;
            let pending = plc
                .runner
                .calculate_refreshed(&plc.refresh)
                .map_err(|message| StationError { station, message })?;
            // Publish this station before starting the next one in the same instant.
            let end = pending
                .publish(|_, _| Ok(()))
                .map_err(|message| StationError { station, message })?;
            plc.last_end = Some(now);
            record_end(&mut self.due, step, now, station, next, end);
        }
        Ok(())
    }

    fn scan_due_parallel(
        &mut self,
        now: Duration,
        step: &mut Step,
        workers: usize,
    ) -> Result<(), StationError> {
        let mut ready: Vec<_> = self
            .stations
            .iter_mut()
            .enumerate()
            .filter(|(station, _)| self.due.contains(&(now, *station)))
            .collect();
        for group in ready.chunks_mut(workers) {
            let calculated = thread::scope(|scope| {
                let jobs: Vec<_> = group
                    .iter_mut()
                    .map(|(station, plc)| {
                        let station = *station;
                        scope.spawn(move || {
                            let next = next_scan_time(now, station, plc.period)?;
                            Ok((next, plc.runner.calculate_candidate(&plc.refresh)))
                        })
                    })
                    .collect();
                jobs.into_iter()
                    .map(|job| {
                        job.join()
                            .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
                    })
                    .collect::<Vec<_>>()
            });
            for ((station, plc), result) in group.iter_mut().zip(calculated) {
                let station = *station;
                let (next, state) = result?;
                let end = plc
                    .runner
                    .publish_candidate(state)
                    .map_err(|message| StationError { station, message })?;
                plc.last_end = Some(now);
                record_end(&mut self.due, step, now, station, next, end);
            }
        }
        Ok(())
    }
}

fn digest_group(memories: &[Result<&Memory, String>]) -> Vec<Result<String, String>> {
    let digest = |memory: &Result<&Memory, String>| {
        memory
            .as_ref()
            .map(|memory| memory.digest())
            .map_err(Clone::clone)
    };
    if memories.len() == 1 {
        return vec![digest(&memories[0])];
    }
    let largest = memories
        .iter()
        .enumerate()
        .max_by_key(|(_, memory)| {
            memory
                .as_ref()
                .map_or(0, |memory| memory.digest_size_hint())
        })
        .map(|(index, _)| index)
        .expect("a digest group is nonempty");
    thread::scope(|scope| {
        let jobs: Vec<_> = memories
            .iter()
            .enumerate()
            .map(|(index, memory)| {
                if index == largest {
                    None
                } else {
                    thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            memory
                                .as_ref()
                                .map(|memory| memory.digest_serial())
                                .map_err(Clone::clone)
                        })
                        .ok()
                }
            })
            .collect();
        // Keep the largest digest on the caller while the shorter jobs run.
        let mut main = Some(digest(&memories[largest]));
        jobs.into_iter()
            .enumerate()
            .map(|(index, job)| match job {
                Some(job) => job
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
                None if index == largest => main.take().expect("one caller job"),
                None => digest(&memories[index]),
            })
            .collect()
    })
}

fn next_scan_time(
    now: Duration,
    station: usize,
    period: Duration,
) -> Result<Duration, StationError> {
    now.checked_add(period).ok_or_else(|| StationError {
        station,
        message: "仮想時刻が範囲を超えました".into(),
    })
}

fn record_end(
    due: &mut BTreeSet<(Duration, usize)>,
    step: &mut Step,
    now: Duration,
    station: usize,
    next: Duration,
    end: ScanEnd,
) {
    due.remove(&(now, station));
    due.insert((next, station));
    step.ends.push((station, end));
}
