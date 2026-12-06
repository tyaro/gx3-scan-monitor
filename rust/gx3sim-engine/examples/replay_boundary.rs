//! Replay a deterministic I/O schedule against the public scan boundary.
use gx3sim_engine::scan_boundary::{
    AccessUnit, DeviceRange, DeviceWrite, ScanIo, ScanPhase, ScanRunner,
};
use gx3sim_engine::Engine;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, env, fs, path::Path, process::ExitCode};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Unit {
    Word,
    Bit,
}

impl From<Unit> for AccessUnit {
    fn from(unit: Unit) -> Self {
        match unit {
            Unit::Word => Self::Word,
            Unit::Bit => Self::Bit,
        }
    }
}

#[derive(Deserialize)]
struct Read {
    area: String,
    start: u32,
    points: usize,
    unit: Unit,
}

#[derive(Deserialize)]
struct Write {
    area: String,
    start: u32,
    values: Vec<u16>,
    unit: Unit,
}

#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Phase {
    BeforeScan,
    BeforeEnd,
}

#[derive(Deserialize)]
struct Event {
    scan: usize,
    phase: Phase,
    writes: Vec<Write>,
}

#[derive(Deserialize)]
struct Schedule {
    reads: Vec<Read>,
    events: Vec<Event>,
}

#[derive(Serialize)]
struct Observation {
    phase: &'static str,
    scan: usize,
    sequence: u64,
    values: Vec<Vec<u16>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
}

fn replay(ir_path: &Path, events_path: &Path) -> Result<Vec<Observation>, String> {
    let ir = gx3sim_ir::read_ir(ir_path)?;
    let scans = usize::try_from(ir.trial.scans).map_err(|_| "scan count is too large")?;
    let file =
        fs::read(events_path).map_err(|error| format!("{}: {error}", events_path.display()))?;
    let schedule: Schedule = serde_json::from_slice(&file)
        .map_err(|error| format!("{}: {error}", events_path.display()))?;
    let reads: Vec<_> = schedule
        .reads
        .into_iter()
        .map(|read| DeviceRange {
            area: read.area,
            start: read.start,
            points: read.points,
            unit: read.unit.into(),
        })
        .collect();
    // Preserve submission order within each phase, including overlapping writes.
    let mut requests = BTreeMap::<_, Vec<Vec<DeviceWrite>>>::new();
    for event in schedule.events {
        if event.scan >= scans {
            return Err(format!(
                "event scan {} outside trial of {scans} scans",
                event.scan
            ));
        }
        let writes = event
            .writes
            .into_iter()
            .map(|write| DeviceWrite {
                area: write.area,
                start: write.start,
                values: write.values,
                unit: write.unit.into(),
            })
            .collect();
        requests
            .entry((event.scan, event.phase))
            .or_default()
            .push(writes);
    }

    let mut runner = ScanRunner::new(Engine::new(&ir)?);
    let io = runner.io();
    let mut sequence = 0;
    let mut observations = vec![Observation {
        phase: "startup",
        scan: 0,
        sequence,
        values: io.read(&reads)?,
        digest: None,
    }];
    for scan in 0..scans {
        let mut accept = |phase, io: &ScanIo| -> Result<(), String> {
            for writes in requests.remove(&(scan, phase)).unwrap_or_default() {
                sequence = io.accept(&writes)?;
                observations.push(Observation {
                    phase: "accepted",
                    scan,
                    sequence,
                    values: io.read(&reads)?,
                    digest: None,
                });
            }
            Ok(())
        };
        accept(Phase::BeforeScan, &io)?;
        runner.scan_with(|phase, io| {
            if let ScanPhase::BeforeEnd = phase {
                accept(Phase::BeforeEnd, io)?;
            }
            Ok(())
        })?;
        observations.push(Observation {
            phase: "end",
            scan,
            sequence,
            values: io.read(&reads)?,
            digest: Some(runner.end_digest()?),
        });
    }
    Ok(observations)
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [ir, events] = args.as_slice() else {
        return Err("usage: replay_boundary IR_PATH EVENTS_PATH".into());
    };
    let observations = replay(Path::new(ir), Path::new(events))?;
    println!(
        "{}",
        serde_json::to_string(&observations).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
