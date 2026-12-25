//! Cut the power of one station, or stop it for a while, while the others go on.
use super::Station;
use gx3sim_engine::{multi::MultiPlc, scan_boundary::ScanIo};
use gx3sim_ir::TrialIr;
use std::io::BufRead;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use tokio::sync::watch;

pub(super) struct Restart {
    pub(super) station: usize,
    pub(super) off: Duration,
    pub(super) on: Duration,
}

struct Outlet {
    /// Kept only when this station can be restarted.
    document: Option<TrialIr>,
    /// What the SLMP endpoint serves: nothing while the station is without power.
    io: Option<watch::Sender<Option<ScanIo>>>,
    starting: bool,
}

pub(super) struct Power {
    /// In the order of their time.
    scheduled: Vec<Restart>,
    commands: bool,
    lines: Option<Receiver<String>>,
    outlets: Vec<Outlet>,
}

impl Power {
    pub(super) fn new(mut scheduled: Vec<Restart>, commands: bool, stations: usize) -> Self {
        scheduled.sort_by_key(|restart| restart.off);
        let outlet = || Outlet { document: None, io: None, starting: false };
        Self { scheduled, commands, lines: None, outlets: (0..stations).map(|_| outlet()).collect() }
    }

    pub(super) fn keep(&mut self, station: usize, name: &str, document: TrialIr) -> Result<(), String> {
        let scheduled = self.scheduled.iter().any(|restart| restart.station == station);
        if scheduled && document.latch_ranges.is_none() {
            return Err(format!("{name}: {NEEDS_LATCH}"));
        }
        if scheduled || self.commands {
            self.outlets[station].document = Some(document);
        }
        Ok(())
    }

    pub(super) fn io(&mut self, station: usize, io: ScanIo) -> watch::Receiver<Option<ScanIo>> {
        let (sender, receiver) = watch::channel(Some(io));
        self.outlets[station].io = Some(sender);
        receiver
    }

    /// Take commands from the standard input, one a line. Its end only ends the commands.
    pub(super) fn listen(&mut self) -> Result<(), String> {
        if self.commands {
            let (sender, lines) = mpsc::channel();
            std::thread::Builder::new()
                .name("commands".into())
                .spawn(move || {
                    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                        if sender.send(line).is_err() {
                            break;
                        }
                    }
                })
                .map_err(|e| format!("--commands: {e}"))?;
            self.lines = Some(lines);
        }
        Ok(())
    }

    /// Cut what is due before the step at `now`. True when a station was cut.
    pub(super) fn apply(&mut self, now: Duration, plc: &mut MultiPlc, stations: &[Station]) -> Result<bool, String> {
        let mut changed = false;
        while self.scheduled.first().is_some_and(|restart| restart.off <= now) {
            let Restart { station, on, .. } = self.scheduled.remove(0);
            let name = &stations[station].name;
            match self.cut(station, name, on, plc).map_err(|e| format!("{name}: {e}")) {
                Ok(()) => changed = true,
                // A command may have stopped the station or cut its power: the other stations go on.
                Err(error) if self.commands => eprintln!("--station-restart {error}"),
                Err(error) => return Err(error),
            }
        }
        while let Some(line) = self.lines.as_ref().and_then(|lines| lines.try_recv().ok()) {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let time = plc.last_time().unwrap_or_default();
            let result = parse(line, stations).and_then(|(station, command)| {
                let name = &stations[station].name;
                match command {
                    Command::Restart(pause) => {
                        let on = time.checked_add(pause).ok_or("停電の長さが範囲を超えています")?;
                        self.cut(station, name, on, plc)?;
                    }
                    Command::Stop => {
                        plc.suspend(station)?;
                        println!("STATION {name} STOP {}", time.as_nanos());
                    }
                    Command::Resume => {
                        plc.resume(station)?;
                        println!("STATION {name} RESUME {}", time.as_nanos());
                    }
                }
                Ok(())
            });
            match result {
                Ok(()) => changed = true,
                // A mistyped command must not end the trial of the other stations.
                Err(error) => eprintln!("{line}: {error}"),
            }
        }
        Ok(changed)
    }

    fn cut(&mut self, station: usize, name: &str, on: Duration, plc: &mut MultiPlc) -> Result<(), String> {
        let outlet = &mut self.outlets[station];
        let document = outlet
            .document
            .as_ref()
            .filter(|document| document.latch_ranges.is_some())
            .ok_or(NEEDS_LATCH)?;
        let first = without_power(outlet.io.as_ref(), || plc.cycle_power(station, document, on))?;
        outlet.starting = true;
        let cut = plc.last_time().unwrap_or_default();
        println!("POWER {name} OFF {} {}", cut.as_nanos(), first.as_nanos());
        Ok(())
    }

    /// The first END after the power returned: external devices reach the station again.
    pub(super) fn ended(&mut self, station: usize, name: &str, now: Duration, plc: &MultiPlc) {
        let outlet = &mut self.outlets[station];
        if std::mem::take(&mut outlet.starting) {
            if let Some(io) = &outlet.io {
                io.send_replace(Some(plc.io(station)));
            }
            println!("POWER {name} ON {}", now.as_nanos());
        }
    }
}

/// Stop answering before the new CPU is built, which takes a while for a large program.
/// When the restart is refused the station has not stopped, and answers as before.
fn without_power<I, T>(
    io: Option<&watch::Sender<Option<I>>>,
    restart: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let before = io.and_then(|io| io.send_replace(None));
    let result = restart();
    if let (Some(io), Err(_)) = (io, &result) {
        io.send_replace(before);
    }
    result
}

const NEEDS_LATCH: &str = "電源を入れ直す局には、試走設定の initial に latch か latch+labels を指定してください";

#[derive(Debug, PartialEq)]
enum Command {
    Restart(Duration),
    Stop,
    Resume,
}

/// `restart 局 [停電ms]`, `stop 局` or `resume 局`
fn parse(line: &str, stations: &[Station]) -> Result<(usize, Command), String> {
    let words: Vec<_> = line.split_whitespace().collect();
    let restart = |pause: &str| {
        let pause = pause.parse().map_err(|_| "停電の長さは 0 以上の整数のミリ秒で指定してください")?;
        Ok::<_, String>(Command::Restart(Duration::from_millis(pause)))
    };
    let (name, command) = match words[..] {
        ["restart", name] => (name, restart("0")?),
        ["restart", name, pause] => (name, restart(pause)?),
        ["stop", name] => (name, Command::Stop),
        ["resume", name] => (name, Command::Resume),
        _ => return Err("restart 局 [停電ms]、stop 局、resume 局 のどれかの形式で指定してください".into()),
    };
    let station = stations
        .iter()
        .position(|station| station.name == name)
        .ok_or_else(|| format!("PLC {name} が未登録です"))?;
    Ok((station, command))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_station_stops_answering_before_its_new_cpu_is_built() {
        let (io, served) = watch::channel(Some("old"));
        let (_other, other_served) = watch::channel(Some("other"));
        let restart = |result: Result<(), String>| {
            without_power(Some(&io), || {
                assert_eq!((*served.borrow(), *other_served.borrow()), (None, Some("other")));
                result
            })
        };
        // A refused restart leaves it as it was, with power or without.
        assert!(restart(Err("refused".into())).is_err());
        assert_eq!(*served.borrow(), Some("old"));
        assert!(restart(Ok(())).is_ok());
        assert_eq!(*served.borrow(), None);
        assert!(restart(Err("refused".into())).is_err());
        assert_eq!(*served.borrow(), None);
    }

    #[test]
    fn commands_name_a_station_and_an_optional_pause() {
        let stations = ["A1", "局2"].map(|name| Station { name: name.into(), ..Station::default() });
        assert_eq!(parse("restart A1", &stations), Ok((0, Command::Restart(Duration::ZERO))));
        assert_eq!(parse("restart  局2 1500", &stations), Ok((1, Command::Restart(Duration::from_millis(1500)))));
        assert_eq!(parse("stop A1", &stations), Ok((0, Command::Stop)));
        assert_eq!(parse("resume 局2", &stations), Ok((1, Command::Resume)));
        for (line, part) in [
            ("restart", "形式"),
            ("stop A1 1", "形式"),
            ("resume", "形式"),
            ("restart A1 1 2", "形式"),
            ("restart B1", "未登録"),
            ("restart A1 -1", "整数"),
        ] {
            assert!(parse(line, &stations).unwrap_err().contains(part), "{line}");
        }
    }
}
