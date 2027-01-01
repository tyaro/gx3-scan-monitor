//! Load station projects and run their local SLMP endpoints on one timeline.
mod auto;
mod power;

use crate::{project_input, slmp};
use gx3sim_engine::{
    multi::{Endpoint, LinkArea, Member, MultiPlc, Network, Route, StationOutage},
    scan_boundary::{AccessUnit, DeviceRange},
    Engine,
};
use gx3sim_reader::Options;
use serde::Deserialize;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DEFAULT_CYCLE_MS: u64 = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    stations: Vec<Station>,
    #[serde(default)]
    networks: Vec<NetworkConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkConfig {
    number: u16,
    cycle_ms: u64,
    routes: Vec<RouteConfig>,
    #[serde(default)]
    members: Vec<MemberConfig>,
}

/// A station that reads the link status in SB and SW.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberConfig {
    station: String,
    number: u16,
    #[serde(default = "sb0")]
    sb: String,
    #[serde(default = "sw0")]
    sw: String,
}

fn sb0() -> String {
    "SB0".into()
}

fn sw0() -> String {
    "SW0".into()
}

impl MemberConfig {
    fn resolve(self, names: &HashMap<&str, usize>) -> Result<Member, String> {
        let first = |device| {
            let endpoint = EndpointConfig { station: self.station.clone(), device }.resolve(names)?;
            Ok::<_, String>((endpoint.station, (endpoint.area, endpoint.start)))
        };
        let (station, relays) = first(self.sb.clone())?;
        let (_, registers) = first(self.sw.clone())?;
        Ok(Member { station, number: self.number, relays, registers })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteConfig {
    link: String,
    points: u16,
    source: EndpointConfig,
    receivers: Vec<EndpointConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EndpointConfig {
    station: String,
    device: String,
}

impl EndpointConfig {
    fn resolve(self, names: &HashMap<&str, usize>) -> Result<Endpoint, String> {
        let station = *names
            .get(self.station.as_str())
            .ok_or_else(|| format!("PLC {} が未登録です", self.station))?;
        let device = gx3sim_reader::device::parse(&self.device)
            .ok_or_else(|| format!("{} のCPUデバイス {} が不正です", self.station, self.device))?;
        Ok(Endpoint {
            station,
            area: device.area.into(),
            start: device.address,
        })
    }
}

impl NetworkConfig {
    fn resolve(self, names: &HashMap<&str, usize>) -> Result<Network, String> {
        let routes = self
            .routes
            .into_iter()
            .map(|route| {
                let (area, digits) = if let Some(digits) = route.link.strip_prefix("LB") {
                    (LinkArea::Lb, digits)
                } else if let Some(digits) = route.link.strip_prefix("LW") {
                    (LinkArea::Lw, digits)
                } else {
                    return Err(format!("{} はLBまたはLWを指定してください", route.link));
                };
                let start = u32::from_str_radix(digits, 16)
                    .map_err(|_| format!("{} のリンク番地が不正です", route.link))?;
                Ok(Route {
                    area,
                    start,
                    points: route.points,
                    source: route.source.resolve(names)?,
                    receivers: route
                        .receivers
                        .into_iter()
                        .map(|r| r.resolve(names))
                        .collect::<Result<_, _>>()?,
                })
            })
            .collect::<Result<_, String>>()
            .map_err(|e| format!("ネットワーク No.{}: {e}", self.number))?;
        let members = self
            .members
            .into_iter()
            .map(|member| member.resolve(names))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("ネットワーク No.{}: {e}", self.number))?;
        Ok(Network {
            members,
            number: self.number,
            period: Duration::from_millis(self.cycle_ms),
            routes,
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Station {
    name: String,
    project: PathBuf,
    tree_from: Option<PathBuf>,
    scan_ms: Option<f64>,
    initial: Option<String>,
    operation_error: Option<String>,
    input_file: Option<PathBuf>,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    timed_inputs: Vec<String>,
    slmp: Option<String>,
}

fn is_gx3(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gx3"))
}

impl Station {
    fn direct(project: PathBuf) -> Result<Self, String> {
        let stem = project
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or("GX3のファイル名が不正です")?;
        let (name, tree_from) = if let Some(name) = stem.strip_suffix("_標準") {
            let companion = project.with_file_name(format!("{name}.gx3"));
            let mut header = [0; 6];
            let compressed = std::fs::File::open(&companion)
                .and_then(|mut file| file.read_exact(&mut header))
                .is_ok()
                && header == *b"7z\xbc\xaf\x27\x1c";
            (name, compressed.then_some(companion))
        } else {
            (stem, None)
        };
        Ok(Self {
            name: name.to_owned(),
            project,
            tree_from,
            ..Self::default()
        })
    }

    fn project(
        &self,
        base: &Path,
        path: &Path,
    ) -> Result<(serde_json::Value, gx3sim_ir::TrialIr), String> {
        let mut options = Options {
            tree_from: self.tree_from.as_ref().map(|tree| base.join(tree)),
            ..Options::default()
        };
        for (flag, value) in [
            ("--initial", self.initial.as_deref()),
            ("--operation-error", self.operation_error.as_deref()),
        ] {
            if let Some(value) = value {
                project_input::setting(&mut options, flag, value)?;
            }
        }
        if let Some(scan_ms) = self.scan_ms {
            options.scan_ms = scan_ms;
        }
        if let Some(input_file) = &self.input_file {
            project_input::read_inputs(&mut options, &base.join(input_file))?;
        }
        for input in &self.inputs {
            project_input::setting(&mut options, "--set", input)?;
        }
        for input in &self.timed_inputs {
            project_input::setting(&mut options, "--set-at", input)?;
        }
        project_input::convert(path, options)
    }

    fn document(&self, base: &Path) -> Result<gx3sim_ir::TrialIr, String> {
        let path = base.join(&self.project);
        let document = if is_gx3(&path) {
            self.project(base, &path)?.1
        } else {
            if self.tree_from.is_some()
                || self.initial.is_some()
                || self.operation_error.is_some()
                || self.input_file.is_some()
                || !self.inputs.is_empty()
                || !self.timed_inputs.is_empty()
            {
                return Err("原本用の試走設定は標準GX3に指定してください".into());
            }
            let mut ir =
                gx3sim_ir::read_ir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if let Some(scan_ms) = self.scan_ms {
                ir.trial.scan_ms = scan_ms;
            }
            ir
        };
        Ok(document)
    }
}

pub(crate) struct MonitorStation {
    pub(crate) name: String,
    pub(crate) profile: project_input::Profile,
    pub(crate) document: gx3sim_ir::TrialIr,
    pub(crate) project: PathBuf,
    pub(crate) tree: Option<PathBuf>,
}

pub(crate) struct MonitorSetup {
    pub(crate) stations: Vec<MonitorStation>,
    pub(crate) networks: Vec<Network>,
    pub(crate) diagnostics: Vec<String>,
}

struct Launch {
    base: PathBuf,
    stations: Vec<Station>,
    networks: Vec<Network>,
    diagnostics: Vec<String>,
    print_routes: bool,
    links_only: bool,
    fast: bool,
    parallel: bool,
    until: Option<Duration>,
    digests: bool,
    link_trace: bool,
    timing: bool,
    outages: Vec<StationOutage>,
    restarts: Vec<power::Restart>,
    commands: bool,
    watches: Vec<(usize, String, DeviceRange)>,
}

fn prepare(mut args: impl Iterator<Item = OsString>, monitor: bool) -> Result<Launch, String> {
    let path = PathBuf::from(
        args.next()
            .ok_or("--multi に標準GX3または設定ファイルを指定してください")?,
    );
    let direct = is_gx3(&path);
    if monitor && !direct {
        return Err("複数PLCモニターには標準GX3を指定してください".into());
    }
    let base = if direct {
        Path::new(".")
    } else {
        path.parent().unwrap_or(Path::new("."))
    };
    let mut config = if direct {
        Config {
            stations: vec![Station::direct(path.clone())?],
            networks: Vec::new(),
        }
    } else {
        let display = path.display();
        let data = std::fs::read(&path).map_err(|e| format!("{display}: {e}"))?;
        serde_json::from_slice::<Config>(&data).map_err(|e| format!("{display}: {e}"))?
    };
    let mut until = None;
    let mut fast = false;
    let mut parallel = false;
    let mut digests = false;
    let mut link_trace = false;
    let mut timing = false;
    let mut links_only = false;
    let mut auto_links = direct;
    let mut cycle_ms = None;
    let mut outages = Vec::new();
    let mut restarts = Vec::new();
    let mut commands = false;
    let mut watches = Vec::new();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--until-ms") if !monitor && until.is_none() => {
                let milliseconds = project_input::argument("--until-ms", &mut args)?;
                let milliseconds = milliseconds
                    .parse::<u64>()
                    .ok()
                    .filter(|value| *value > 0)
                    .ok_or("--until-ms は正の整数で指定してください")?;
                until = Some(Duration::from_millis(milliseconds));
            }
            Some("--fast") if !monitor => fast = true,
            Some("--parallel") if !monitor => parallel = true,
            Some("--end-digests") if !monitor => digests = true,
            Some("--link-trace") if !monitor => link_trace = true,
            Some("--scan-timing") if !monitor => timing = true,
            Some("--station-outage") if !monitor => {
                outages.push(project_input::argument("--station-outage", &mut args)?);
            }
            Some("--station-restart") if !monitor => {
                restarts.push(project_input::argument("--station-restart", &mut args)?);
            }
            Some("--commands") if !monitor => commands = true,
            Some("--watch-end") if !monitor => {
                watches.push(project_input::argument("--watch-end", &mut args)?);
            }
            Some("--links-only") if !monitor => links_only = true,
            Some("--auto-links") => auto_links = true,
            Some("--cycle-ms") if cycle_ms.is_none() => {
                cycle_ms = Some(
                    project_input::argument("--cycle-ms", &mut args)?
                        .parse::<u64>()
                        .ok()
                        .filter(|ms| *ms > 0)
                        .ok_or("--cycle-ms は正の整数で指定してください")?,
                );
            }
            Some(
                flag @ ("--name" | "--tree-from" | "--scan-ms" | "--initial" | "--operation-error"
                | "--set-file" | "--set" | "--set-at" | "--slmp"),
            ) if direct && (!monitor || flag != "--slmp") => {
                let station = config.stations.last_mut().unwrap();
                let value = project_input::argument(flag, &mut args)?;
                match flag {
                    "--name" => station.name = value,
                    "--tree-from" => station.tree_from = Some(value.into()),
                    "--scan-ms" => {
                        station.scan_ms = Some(value.parse().map_err(|_| "スキャン周期が不正")?)
                    }
                    "--initial" => station.initial = Some(value),
                    "--operation-error" => station.operation_error = Some(value),
                    "--set-file" => station.input_file = Some(value.into()),
                    "--set" => station.inputs.push(value),
                    "--set-at" => station.timed_inputs.push(value),
                    "--slmp" => station.slmp = Some(value),
                    _ => unreachable!(),
                }
            }
            _ if direct && is_gx3(Path::new(&flag)) && !flag.to_string_lossy().starts_with('-') => {
                config.stations.push(Station::direct(flag.into())?);
            }
            _ => {
                return Err(format!(
                    "--multi の引数が不正です {}",
                    flag.to_string_lossy()
                ))
            }
        }
    }
    if fast && until.is_none() {
        return Err("--fast には --until-ms を指定してください".into());
    }
    if fast && commands {
        return Err("--fast と --commands は同時に指定できません".into());
    }
    if parallel && config.stations.iter().any(|station| station.slmp.is_some()) {
        return Err("--parallel とSLMP待受は同時に指定できません".into());
    }
    if auto_links && !config.networks.is_empty() {
        return Err("--auto-links と手動の networks は同時に指定できません".into());
    }
    if cycle_ms.is_some() && !auto_links {
        return Err("--cycle-ms には自動の経路復元を指定してください".into());
    }
    if config.stations.is_empty() {
        return Err("stations にPLCを指定してください".into());
    }
    let mut names = HashMap::new();
    for (index, station) in config.stations.iter().enumerate() {
        if station.name.is_empty()
            || station
                .name
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || names.insert(station.name.as_str(), index).is_some()
        {
            return Err(format!(
                "PLC名が空・無効・重複しています {:?}",
                station.name
            ));
        }
    }
    let (networks, diagnostics) = if auto_links {
        let projects = config
            .stations
            .iter()
            .map(|station| (station.name.clone(), base.join(&station.project)))
            .collect::<Vec<_>>();
        let discovered = auto::discover(&projects, cycle_ms.unwrap_or(DEFAULT_CYCLE_MS))?;
        (discovered.networks, discovered.diagnostics)
    } else {
        let networks = config
            .networks
            .into_iter()
            .map(|network| network.resolve(&names))
            .collect::<Result<Vec<_>, _>>()?;
        (networks, Vec::new())
    };
    let station_index = |name: &str| {
        names
            .get(name)
            .copied()
            .ok_or_else(|| format!("PLC {name} が未登録です"))
    };
    let period = |value: &str, usage: &str| {
        let invalid = || format!("{usage} の形式で指定してください: {value}");
        let (name, times) = value.split_once(':').ok_or_else(invalid)?;
        let (start, end) = times.split_once(':').ok_or_else(invalid)?;
        let milliseconds = |text: &str| {
            text.parse::<u64>()
                .map(Duration::from_millis)
                .map_err(|_| invalid())
        };
        Ok::<_, String>((station_index(name)?, milliseconds(start)?, milliseconds(end)?))
    };
    let outages = outages
        .iter()
        .map(|value| {
            let (station, start, end) = period(value, "局停止は 局:開始ms:復帰ms")?;
            Ok::<_, String>(StationOutage { station, start, end })
        })
        .collect::<Result<_, _>>()?;
    let restarts = restarts
        .iter()
        .map(|value| {
            let (station, off, on) = period(value, "電源の入れ直しは 局:停電ms:復電ms")?;
            if off > on {
                return Err(format!("復電は停電より後の時刻で指定してください: {value}"));
            }
            Ok::<_, String>(power::Restart { station, off, on })
        })
        .collect::<Result<_, _>>()?;
    let watches = watches
        .iter()
        .map(|value| {
            let (name, raw) = value
                .split_once(':')
                .ok_or_else(|| format!("END監視は 局:番地 で指定してください: {value}"))?;
            let device = gx3sim_reader::device::parse(raw)
                .ok_or_else(|| format!("END監視の番地が不正です: {raw}"))?;
            Ok::<_, String>((
                station_index(name)?,
                device.name(),
                DeviceRange {
                    area: device.area.into(),
                    start: device.address,
                    points: 1,
                    unit: if device.bit {
                        AccessUnit::Bit
                    } else {
                        AccessUnit::Word
                    },
                },
            ))
        })
        .collect::<Result<_, _>>()?;
    Ok(Launch {
        base: base.to_path_buf(),
        stations: config.stations,
        networks,
        diagnostics,
        print_routes: auto_links || links_only,
        links_only,
        fast,
        parallel,
        until,
        digests,
        link_trace,
        timing,
        outages,
        restarts,
        commands,
        watches,
    })
}

pub(crate) fn load_monitor(args: impl Iterator<Item = OsString>) -> Result<MonitorSetup, String> {
    let launch = prepare(args, true)?;
    let stations = launch
        .stations
        .into_iter()
        .map(|station| {
            let (mut ir, document) = station
                .project(&launch.base, &launch.base.join(&station.project))
                .map_err(|e| format!("{}: {e}", station.name))?;
            let profile = project_input::checkpoint_profile(&mut ir, &[])?;
            Ok::<_, String>(MonitorStation {
                name: station.name,
                profile,
                document,
                project: launch.base.join(station.project),
                tree: station.tree_from.map(|tree| launch.base.join(tree)),
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(MonitorSetup {
        stations,
        networks: launch.networks,
        diagnostics: launch.diagnostics,
    })
}

pub(crate) fn run(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let Launch {
        base,
        stations,
        networks,
        diagnostics,
        print_routes: show_routes,
        links_only,
        fast,
        parallel,
        until,
        digests,
        link_trace,
        timing,
        outages,
        restarts,
        commands,
        watches,
    } = prepare(args, false)?;
    for diagnostic in diagnostics {
        eprintln!("CC-Link IE Control: {diagnostic}");
    }
    if show_routes {
        print_routes(&stations, &networks);
    }
    if links_only {
        return Ok(());
    }
    let mut power = power::Power::new(restarts, commands, stations.len());
    let engines = stations
        .iter()
        .enumerate()
        .map(|(index, station)| {
            let doc = station.document(&base).map_err(|e| format!("{}: {e}", station.name))?;
            let engine = Engine::new(&doc).map_err(|e| format!("{}: {e}", station.name))?;
            power.keep(index, &station.name, doc)?;
            Ok::<_, String>(engine)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let station_error = |error: gx3sim_engine::multi::StationError| {
        format!("{}: {}", stations[error.station].name, error.message)
    };
    let mut schedule = MultiPlc::new(engines)
        .map_err(station_error)?
        .with_networks(networks)?
        .with_outages(outages)?;
    // Prepare all endpoints before accepting traffic.
    let listeners = stations
        .iter()
        .map(|station| {
            station
                .slmp
                .as_deref()
                .map(slmp::bind)
                .transpose()
                .map_err(|e| format!("{}: {e}", station.name))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (index, listener) in listeners.into_iter().enumerate() {
        if let Some(listener) = listener {
            let name = &stations[index].name;
            let address = listener.local_addr().map_err(|e| format!("{name}: {e}"))?;
            slmp::serve(listener, power.io(index, schedule.io(index))).map_err(|e| format!("{name}: {e}"))?;
            eprintln!("PLC {name} SLMP TCP {address} 待受開始");
        }
    }
    power.listen()?;
    let origin = Instant::now();
    let mut counts = vec![0; stations.len()];
    let mut step = gx3sim_engine::multi::Step::default();
    let advance = if parallel {
        MultiPlc::step_parallel_into
    } else {
        MultiPlc::step_into
    };
    while let Some(now) = schedule
        .next_time()
        .filter(|&now| until.is_none_or(|end| now < end))
    {
        if !fast {
            std::thread::sleep(now.saturating_sub(origin.elapsed()));
        }
        if power.apply(now, &mut schedule, &stations)? {
            // The next scan of a station without power is later.
            continue;
        }
        let started = timing.then(Instant::now);
        advance(&mut schedule, &mut step).map_err(station_error)?;
        if let Some(started) = started {
            println!(
                "MULTI TIMING {} {}",
                now.as_nanos(),
                started.elapsed().as_nanos()
            );
        }
        for &(index, ref end) in &step.ends {
            let name = &stations[index].name;
            counts[index] += 1;
            power.ended(index, name, now, &schedule);
            crate::report_operation_warnings(Some(name), end.scan, &end.operation_warnings);
            if digests {
                let digest = schedule
                    .end_digest(index)
                    .map_err(|e| format!("{name}: {e}"))?;
                println!("PLC {name} END {} {} {digest}", now.as_nanos(), end.scan);
            }
            for (_, address, range) in watches.iter().filter(|(station, _, _)| *station == index) {
                let reading = schedule.observe_end(index, std::slice::from_ref(range))?;
                let value = reading
                    .into_iter()
                    .next()
                    .ok_or("END監視値がありません")??[0];
                println!(
                    "WATCH {name} {} {} {address} {value}",
                    now.as_nanos(),
                    end.scan
                );
            }
        }
        if link_trace {
            for transfer in &step.transfers {
                let source = &stations[transfer.source].name;
                println!(
                    "LINK {} {} {}{:X} {source} {:?}",
                    now.as_nanos(),
                    transfer.network,
                    transfer.area.name(),
                    transfer.start,
                    transfer.values
                );
            }
        }
    }
    for (station, count) in stations.iter().zip(counts) {
        println!("PLC {} 試走 {count} スキャン完了", station.name);
    }
    Ok(())
}

fn print_routes(stations: &[Station], networks: &[Network]) {
    for network in networks {
        println!(
            "CC-Link IE Control No.{} 周期 {} ms（試走設定） 経路 {}件",
            network.number,
            network.period.as_millis(),
            network.routes.len()
        );
        let endpoint = |port: &Endpoint| {
            let number = if matches!(port.area.as_str(), "B" | "W" | "X" | "Y" | "SB" | "SW") {
                format!("{:X}", port.start)
            } else {
                port.start.to_string()
            };
            format!("{}:{}{number}", stations[port.station].name, port.area)
        };
        for route in &network.routes {
            let receivers = route
                .receivers
                .iter()
                .map(endpoint)
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "ROUTE No.{} {} -> {}{:X} -> {receivers} ({}点)",
                network.number,
                endpoint(&route.source),
                route.area.name(),
                route.start,
                route.points
            );
        }
    }
}
