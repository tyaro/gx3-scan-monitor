//! Monitor projections of the native multi-PLC scheduler. One owner advances it.
use super::session::Point;
use gx3sim_engine::multi::{Endpoint, LinkArea, MultiPlc, Network, Step};
use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange};
use gx3sim_ir::TrialIr;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TRACE_TICKS: usize = 128;
// Full payloads are retained as packed u16 words. Account for the larger
// station/watch/receiver JSON objects separately, including ticks without sends.
const TRACE_WORDS: usize = 256 * 1024;
const TRACE_OBSERVATIONS: usize = 16 * 1024;

enum WatchPoint {
    Cpu(Point),
    Unit {
        name: String,
        unit: u32,
        address: u64,
    },
}

impl WatchPoint {
    fn parse(name: &str) -> Result<Self, String> {
        let name = name.to_ascii_uppercase();
        if let Some((unit, address)) = name.strip_prefix('U').and_then(|s| s.split_once("\\G")) {
            if !unit.is_empty()
                && unit.bytes().all(|c| c.is_ascii_hexdigit())
                && !address.is_empty()
                && address.bytes().all(|c| c.is_ascii_digit())
            {
                let unit = u32::from_str_radix(unit, 16).map_err(|e| e.to_string())?;
                let address = address
                    .parse()
                    .map_err(|e: std::num::ParseIntError| e.to_string())?;
                return Ok(Self::Unit {
                    name,
                    unit,
                    address,
                });
            }
        }
        Point::parse(&name).map(Self::Cpu)
    }

    fn value(&self, plc: &MultiPlc, station: usize) -> Value {
        match self {
            Self::Cpu(point) => point.value(
                plc.observe_end(station, std::slice::from_ref(&point.range))
                    .and_then(|mut reads| reads.pop().ok_or("監視結果がありません")?),
            ),
            Self::Unit {
                name,
                unit,
                address,
            } => match plc.unit_word_at_end(station, *unit, *address) {
                Ok(value) => json!({"name":name,"type":"u16","value":value}),
                Err(reason) => json!({"name":name,"type":"u16","reason":reason}),
            },
        }
    }
}

#[derive(Serialize)]
struct Station {
    name: String,
    end: Option<usize>,
    time_ns: Option<u64>,
    digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    latest_operation_warning: Option<super::session::WarningAtEnd>,
    points: Vec<Value>,
    #[serde(skip)]
    watches: Vec<WatchPoint>,
}

impl Station {
    fn observe(&mut self, plc: &MultiPlc, index: usize, end: usize, time_ns: u64) {
        self.end = Some(end);
        self.time_ns = Some(time_ns);
        self.points = self
            .watches
            .iter()
            .map(|point| point.value(plc, index))
            .collect();
    }
}

#[derive(Serialize)]
struct LinkEnd {
    station: String,
    device: String,
    end: Option<usize>,
    value: Option<u16>,
    #[serde(skip)]
    index: usize,
}

impl LinkEnd {
    fn new(endpoint: &Endpoint, names: &[String]) -> Self {
        let hex = matches!(
            endpoint.area.as_str(),
            "X" | "Y" | "B" | "W" | "SB" | "SW" | "DX" | "DY"
        );
        let device = if hex {
            format!("{}{:X}", endpoint.area, endpoint.start)
        } else {
            format!("{}{}", endpoint.area, endpoint.start)
        };
        Self {
            station: names[endpoint.station].clone(),
            device,
            end: None,
            value: None,
            index: endpoint.station,
        }
    }
}

#[derive(Serialize)]
struct Receiver {
    #[serde(flatten)]
    endpoint: LinkEnd,
    source_end: Option<usize>,
    send_time_ns: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip)]
    range: DeviceRange,
}

impl Receiver {
    fn observe(&mut self, plc: &MultiPlc, end: usize) {
        self.endpoint.end = Some(end);
        match plc
            .observe_end(self.endpoint.index, std::slice::from_ref(&self.range))
            .and_then(|mut reads| reads.pop().ok_or("受信監視結果がありません")?)
        {
            Ok(words) => {
                self.endpoint.value = words.first().copied();
                self.reason = None;
            }
            Err(reason) => {
                self.endpoint.value = None;
                self.reason = Some(reason);
            }
        }
    }
}

#[derive(Serialize)]
struct Link {
    network: u16,
    link: String,
    points: u16,
    source: LinkEnd,
    receivers: Vec<Receiver>,
    time_ns: Option<u64>,
    value: Option<u16>,
}

#[derive(Serialize)]
struct Send {
    network: u16,
    link: String,
    source: String,
    source_end: Option<usize>,
    values: Vec<u16>,
}

#[derive(Serialize)]
struct Tick {
    cursor: u64,
    time_ns: u64,
    ends: Vec<Value>,
    transfers: Vec<Send>,
    receives: Vec<Value>,
    #[serde(skip)]
    words: usize,
    observations: usize,
}

#[derive(Default, Serialize)]
pub(super) struct TraceSnapshot {
    ticks: Vec<Arc<Tick>>,
    first_cursor: Option<u64>,
    cursor: u64,
    end_count: u64,
    send_count: u64,
}

// These historical send samples can differ from both the source and receiver's
// current END. Re-read the current END observations from the restored engines.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    source_end: usize,
    send_time_ns: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkBookmark {
    sent: Sample,
    value: u16,
    consumed: Vec<Option<Sample>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MultiBookmark {
    cursor: u64,
    time_ns: u64,
    links: Vec<LinkBookmark>,
}

pub(super) struct MultiSession {
    plc: MultiPlc,
    stations: Vec<Station>,
    links: Vec<Link>,
    routes: BTreeMap<(u16, LinkArea, u32), usize>,
    cursor: u64,
    time_ns: Option<u64>,
    end_count: u64,
    send_count: u64,
    ticks: VecDeque<Arc<Tick>>,
    words: usize,
    observations: usize,
}

#[derive(Default)]
pub(super) struct StepTiming {
    pub engine: Duration,
    pub digest: Duration,
    pub observation: Duration,
}

impl MultiSession {
    pub(super) fn observe_devices(
        &self,
        name: &str,
        range: &super::device_monitor::Range,
        limits: &BTreeMap<String, u32>,
    ) -> Result<Value, String> {
        let (index, station) = self
            .stations
            .iter()
            .enumerate()
            .find(|(_, station)| station.name == name)
            .ok_or("局が見つかりません")?;
        let end = station
            .end
            .ok_or("局の最初のスキャンの完了を待っています")?;
        if self.plc.scan_number(index) != end + 1 {
            return Err("局のスキャン結果を公開できません".into());
        }
        let points = range.observe(limits, |ranges| self.plc.observe_end(index, ranges))?;
        Ok(
            json!({"station":name,"end":end,"virtual_time_ns":station.time_ns,
            "allocation":range.limit(limits),"points":points}),
        )
    }
    pub(super) fn new(
        plc: MultiPlc,
        names: Vec<String>,
        networks: &[Network],
        watches: Vec<Vec<String>>,
    ) -> Result<Self, String> {
        if names.len() != watches.len() {
            return Err("局ごとの監視点を指定してください".into());
        }
        let mut links = Vec::new();
        let mut routes = BTreeMap::new();
        for network in networks {
            for route in &network.routes {
                routes.insert((network.number, route.area, route.start), links.len());
                links.push(Link {
                    network: network.number,
                    link: format!("{}{:X}", route.area.name(), route.start),
                    points: route.points,
                    source: LinkEnd::new(&route.source, &names),
                    receivers: route
                        .receivers
                        .iter()
                        .map(|ep| Receiver {
                            endpoint: LinkEnd::new(ep, &names),
                            source_end: None,
                            send_time_ns: None,
                            reason: None,
                            range: DeviceRange {
                                area: ep.area.clone(),
                                start: ep.start,
                                points: 1,
                                unit: if route.area == LinkArea::Lb {
                                    AccessUnit::Bit
                                } else {
                                    AccessUnit::Word
                                },
                            },
                        })
                        .collect(),
                    time_ns: None,
                    value: None,
                });
            }
        }
        let stations = names
            .into_iter()
            .zip(watches)
            .map(|(name, watches)| {
                Ok(Station {
                    name,
                    end: None,
                    time_ns: None,
                    digest: None,
                    latest_operation_warning: None,
                    points: Vec::new(),
                    watches: watches
                        .iter()
                        .map(|s| WatchPoint::parse(s))
                        .collect::<Result<_, String>>()?,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            plc,
            stations,
            links,
            routes,
            cursor: 0,
            time_ns: None,
            end_count: 0,
            send_count: 0,
            ticks: VecDeque::new(),
            words: 0,
            observations: 0,
        })
    }

    pub(super) fn next_time(&self) -> Option<Duration> {
        self.plc.next_time()
    }

    pub(super) fn checkpoint(&self) -> Result<(MultiBookmark, Vec<u8>), String> {
        let incomplete = "完了した多局の進行位置で保存してください";
        let time_ns = self.time_ns.ok_or(incomplete)?;
        if self.plc.last_time() != Some(Duration::from_nanos(time_ns)) {
            return Err(incomplete.into());
        }
        let links = self
            .links
            .iter()
            .map(|link| {
                Ok(LinkBookmark {
                    sent: Sample {
                        source_end: link.source.end.ok_or(incomplete)?,
                        send_time_ns: link.time_ns.ok_or(incomplete)?,
                    },
                    value: link.value.ok_or(incomplete)?,
                    consumed: link
                        .receivers
                        .iter()
                        .map(|rx| {
                            rx.source_end
                                .zip(rx.send_time_ns)
                                .map(|(source_end, send_time_ns)| Sample {
                                    source_end,
                                    send_time_ns,
                                })
                        })
                        .collect(),
                })
            })
            .collect::<Result<_, String>>()?;
        Ok((
            MultiBookmark {
                cursor: self.cursor,
                time_ns,
                links,
            },
            self.plc.checkpoint()?,
        ))
    }

    pub(super) fn from_checkpoint(
        docs: &[&TrialIr],
        names: Vec<String>,
        networks: &[Network],
        watches: Vec<Vec<String>>,
        bookmark: MultiBookmark,
        engine: &[u8],
    ) -> Result<Self, String> {
        let invalid = "状態ファイルの多局進行位置または送受信記録が一致しません";
        if names.len() != docs.len() {
            return Err(invalid.into());
        }
        let plc = MultiPlc::from_checkpoint(docs, networks, engine)?;
        let mut session = Self::new(plc, names, networks, watches)?;
        if session.plc.last_time() != Some(Duration::from_nanos(bookmark.time_ns))
            || bookmark.links.len() != session.links.len()
        {
            return Err(invalid.into());
        }
        let mut min_ticks = 1;
        for (index, station) in session.stations.iter_mut().enumerate() {
            let scans = session.plc.scan_number(index);
            let end = scans.checked_sub(1).ok_or(invalid)?;
            let time = session.plc.station_end_time(index).ok_or(invalid)?;
            let time_ns = u64::try_from(time.as_nanos()).map_err(|_| invalid)?;
            station.digest = Some(session.plc.end_digest(index)?);
            station.observe(&session.plc, index, end, time_ns);
            let scans = u64::try_from(scans).map_err(|_| invalid)?;
            session.end_count = session.end_count.checked_add(scans).ok_or(invalid)?;
            min_ticks = min_ticks.max(scans);
        }
        for network in networks {
            let cycles = u128::from(bookmark.time_ns) / network.period.as_nanos() + 1;
            let sends =
                u64::try_from(cycles * network.routes.len() as u128).map_err(|_| invalid)?;
            session.send_count = session.send_count.checked_add(sends).ok_or(invalid)?;
            min_ticks = min_ticks.max(u64::try_from(cycles).map_err(|_| invalid)?);
        }
        if bookmark.cursor < min_ticks
            || bookmark.cursor == u64::MAX
            || bookmark.cursor > session.end_count.saturating_add(session.send_count)
        {
            return Err(invalid.into());
        }
        for (link, saved) in session.links.iter_mut().zip(bookmark.links) {
            let source_end = session.stations[link.source.index].end.ok_or(invalid)?;
            if saved.consumed.len() != link.receivers.len()
                || saved.sent.source_end > source_end
                || saved.sent.send_time_ns > bookmark.time_ns
            {
                return Err(invalid.into());
            }
            link.source.end = Some(saved.sent.source_end);
            link.time_ns = Some(saved.sent.send_time_ns);
            link.source.value = Some(saved.value);
            link.value = Some(saved.value);
            for (rx, sample) in link.receivers.iter_mut().zip(saved.consumed) {
                let station = &session.stations[rx.endpoint.index];
                let end = station.end.ok_or(invalid)?;
                if let Some(sample) = sample {
                    if sample.source_end > saved.sent.source_end
                        || sample.send_time_ns > saved.sent.send_time_ns
                        || sample.send_time_ns >= station.time_ns.ok_or(invalid)?
                    {
                        return Err(invalid.into());
                    }
                    rx.source_end = Some(sample.source_end);
                    rx.send_time_ns = Some(sample.send_time_ns);
                } else if end != 0 {
                    return Err(invalid.into());
                }
                rx.observe(&session.plc, end);
            }
        }
        session.time_ns = Some(bookmark.time_ns);
        session.cursor = bookmark.cursor;
        Ok(session)
    }

    pub(super) fn step(&mut self, mut timing: Option<&mut StepTiming>) -> Result<(), String> {
        let time_ns = u64::try_from(self.next_time().ok_or("実行する局がありません")?.as_nanos())
            .map_err(|_| "仮想時刻が範囲を超えました")?;
        let mut step = Step::default();
        let started = timing.is_some().then(Instant::now);
        let status = self.plc.step_into(&mut step);
        if let (Some(timing), Some(started)) = (timing.as_deref_mut(), started) {
            timing.engine = started.elapsed();
        }
        self.cursor += 1;
        self.time_ns = Some(time_ns);
        let mut tick = Tick {
            cursor: self.cursor,
            time_ns,
            ends: Vec::new(),
            transfers: Vec::new(),
            receives: Vec::new(),
            words: 0,
            observations: 0,
        };
        let started = timing.is_some().then(Instant::now);
        let digests = self.plc.end_digests(&step.ends);
        if let (Some(timing), Some(started)) = (timing.as_deref_mut(), started) {
            timing.digest = started.elapsed();
        }
        for ((index, end), digest) in step.ends.into_iter().zip(digests) {
            let station = &mut self.stations[index];
            station.digest = Some(digest?);
            if end.operation_warnings.count != 0 {
                station.latest_operation_warning = Some(super::session::WarningAtEnd {
                    end: end.scan,
                    warnings: end.operation_warnings,
                });
            }
            let started = timing.is_some().then(Instant::now);
            station.observe(&self.plc, index, end.scan, time_ns);
            if let (Some(timing), Some(started)) = (timing.as_deref_mut(), started) {
                timing.observation += started.elapsed();
            }
            tick.observations += 1 + station.points.len();
            tick.ends.push(json!({
                "station": station.name,
                "end": end.scan,
                "digest": station.digest,
                "points": station.points,
            }));
            self.end_count += 1;
            // END uses the last sample queued before this instant's link phase.
            for link in &mut self.links {
                for rx in link
                    .receivers
                    .iter_mut()
                    .filter(|rx| rx.endpoint.index == index)
                {
                    rx.source_end = link.source.end;
                    rx.send_time_ns = link.time_ns;
                    let started = timing.is_some().then(Instant::now);
                    rx.observe(&self.plc, end.scan);
                    if let (Some(timing), Some(started)) = (timing.as_deref_mut(), started) {
                        timing.observation += started.elapsed();
                    }
                    tick.observations += 1;
                    tick.receives.push(json!({
                        "network": link.network,
                        "link": link.link,
                        "station": rx.endpoint.station,
                        "device": rx.endpoint.device,
                        "end": end.scan,
                        "value": rx.endpoint.value,
                        "source_end": rx.source_end,
                        "send_time_ns": rx.send_time_ns,
                        "reason": rx.reason,
                    }));
                }
            }
        }
        for transfer in step.transfers {
            let link =
                &mut self.links[self.routes[&(transfer.network, transfer.area, transfer.start)]];
            link.source.end = self.stations[transfer.source].end;
            link.time_ns = Some(time_ns);
            link.value = transfer.values.first().copied();
            link.source.value = link.value;
            tick.words += transfer.values.len();
            tick.transfers.push(Send {
                network: transfer.network,
                link: link.link.clone(),
                source: link.source.station.clone(),
                source_end: link.source.end,
                values: transfer.values,
            });
            self.send_count += 1;
        }
        self.observations += tick.observations;
        self.words += tick.words;
        self.ticks.push_back(Arc::new(tick));
        while self.ticks.len() > 1
            && (self.ticks.len() > TRACE_TICKS
                || self.words > TRACE_WORDS
                || self.observations > TRACE_OBSERVATIONS)
        {
            let removed = self.ticks.pop_front().unwrap();
            self.words -= removed.words;
            self.observations -= removed.observations;
        }
        status.map_err(|e| format!("{}: {}", self.stations[e.station].name, e.message))
    }

    pub(super) fn snapshot(&self) -> Value {
        json!({
            "cursor": self.cursor,
            "time_ns": self.time_ns,
            "end_count": self.end_count,
            "send_count": self.send_count,
            "stations": self.stations,
            "links": self.links,
        })
    }

    pub(super) fn trace(&self) -> TraceSnapshot {
        TraceSnapshot {
            ticks: self.ticks.iter().cloned().collect(),
            first_cursor: self.ticks.front().map(|tick| tick.cursor),
            cursor: self.cursor,
            end_count: self.end_count,
            send_count: self.send_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gx3sim_engine::multi::Route;
    use gx3sim_engine::Engine;

    fn relay() -> TrialIr {
        serde_json::from_str(include_str!(
            "../../../gx3sim-engine/tests/fixtures/relay.json"
        ))
        .unwrap()
    }

    fn network(period_ms: u64) -> Vec<Network> {
        let ep = |station, start| Endpoint {
            station,
            area: "D".into(),
            start,
        };
        vec![Network {
            members: Vec::new(),
            number: 1,
            period: Duration::from_millis(period_ms),
            routes: vec![Route {
                area: LinkArea::Lw,
                start: 0x1200,
                points: 1,
                source: ep(0, 0),
                receivers: vec![ep(1, 42)],
            }],
        }]
    }

    fn names() -> Vec<String> {
        vec!["A".into(), "B".into()]
    }

    fn watches() -> Vec<Vec<String>> {
        vec![vec!["D0:S".into()], vec!["D42:S".into()]]
    }

    fn start(docs: &[&TrialIr], networks: &[Network]) -> MultiSession {
        let engines = docs.iter().map(|doc| Engine::new(doc).unwrap()).collect();
        let plc = MultiPlc::new(engines)
            .unwrap()
            .with_networks(networks.to_vec())
            .unwrap();
        MultiSession::new(plc, names(), networks, watches()).unwrap()
    }

    #[test]
    fn link_only_ticks_keep_station_frames_and_receives_identify_the_consumed_send() {
        let doc = relay();
        let mut session = start(&[&doc, &doc], &network(100));
        session.step(None).unwrap();
        let zero = session.snapshot();
        assert_eq!(zero["stations"][0]["points"][0]["value"], -5);
        assert_eq!(zero["links"][0]["source"]["end"], 0);
        let initial_rx = &zero["links"][0]["receivers"][0];
        assert_eq!(initial_rx["end"], 0);
        assert!(initial_rx["source_end"].is_null());
        assert!(initial_rx["send_time_ns"].is_null());
        session.step(None).unwrap();
        assert_eq!(session.snapshot()["stations"], zero["stations"]);
        session.step(None).unwrap();
        let now = session.snapshot();
        let rx = &now["links"][0]["receivers"][0];
        assert_eq!(rx["end"], 1);
        assert_eq!(rx["source_end"], 0);
        assert_eq!(rx["send_time_ns"], 100_000_000);
        assert_eq!(rx["value"], 65531);
        assert_eq!(now["stations"][1]["points"][0]["value"], -5);
        let trace = serde_json::to_value(session.trace()).unwrap();
        assert_eq!(trace["ticks"][2]["receives"][0]["end"], 1);
        assert_eq!(trace["send_count"], 3);
        assert_eq!(trace["end_count"], 4);
    }

    #[test]
    fn checkpoint_at_scan_and_link_boundaries_restores_the_frame_and_next_ticks() {
        let source = relay();
        let mut receiver = relay();
        receiver.trial.scan_ms = 450.0;
        let docs = [&source, &receiver];
        let networks = network(125);
        let mut session = start(&docs, &networks);
        assert!(session.checkpoint().is_err());
        // Save both before the first consumed send and after the D0 input changes.
        for at_ms in [0, 1_000, 1_125, 1_350] {
            while session.next_time().unwrap() <= Duration::from_millis(at_ms) {
                session.step(None).unwrap();
            }
            let (bookmark, bytes) = session.checkpoint().unwrap();
            let mut resumed = MultiSession::from_checkpoint(
                &docs,
                names(),
                &networks,
                watches(),
                bookmark,
                &bytes,
            )
            .unwrap();
            assert_eq!(resumed.snapshot(), session.snapshot());
            assert_eq!(
                serde_json::to_value(resumed.trace()).unwrap()["ticks"],
                json!([])
            );
            assert_eq!(resumed.next_time(), session.next_time());
            session.step(None).unwrap();
            resumed.step(None).unwrap();
            assert_eq!(resumed.snapshot(), session.snapshot());
            assert_eq!(
                serde_json::to_value(resumed.trace()).unwrap()["ticks"][0],
                serde_json::to_value(session.trace()).unwrap()["ticks"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()
                    .clone()
            );
        }
    }
}
