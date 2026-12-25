//! Provisional cyclic refresh on the virtual timeline.
use super::{Station, StationError};
use crate::memory::external::{area_is_bit, RefreshRange};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub enum LinkArea {
    Lb,
    Lw,
}

impl LinkArea {
    pub fn name(self) -> &'static str {
        match self {
            Self::Lb => "LB",
            Self::Lw => "LW",
        }
    }

    fn bit(self) -> bool {
        self == Self::Lb
    }
}

#[derive(Clone, Serialize)]
pub struct Endpoint {
    pub station: usize,
    pub area: String,
    pub start: u32,
}

#[derive(Clone, Serialize)]
pub struct Route {
    pub area: LinkArea,
    pub start: u32,
    pub points: u16,
    pub source: Endpoint,
    pub receivers: Vec<Endpoint>,
}

#[derive(Clone, Serialize)]
pub struct Network {
    pub number: u16,
    pub period: Duration,
    pub routes: Vec<Route>,
}

pub struct Transfer {
    pub network: u16,
    pub area: LinkArea,
    pub start: u32,
    pub source: usize,
    pub values: Vec<u16>,
}

pub(super) struct CyclicNetwork {
    number: u16,
    pub(super) period: Duration,
    pub(super) next: Duration,
    routes: Vec<CyclicRoute>,
}

#[derive(Serialize)]
struct CyclicRoute {
    area: LinkArea,
    link_start: u32,
    source: Endpoint,
    source_range: RangeInclusive<u32>,
    receivers: Vec<(Endpoint, usize)>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct NetworkState {
    topology: [u8; 32],
    pub(super) next: Duration,
    samples: Vec<Vec<u16>>,
}

impl CyclicNetwork {
    fn topology(&self) -> Result<[u8; 32], String> {
        let topology = bincode::serialize(&(self.number, self.period, &self.routes))
            .map_err(|e| e.to_string())?;
        Ok(Sha256::digest(topology).into())
    }

    pub(super) fn checkpoint(&self, stations: &[Station]) -> Result<NetworkState, String> {
        let samples = self
            .routes
            .iter()
            .map(|route| {
                // cycle stages the same immutable sample in every receiver of a route.
                let (endpoint, slot) = &route.receivers[0];
                stations[endpoint.station].refresh[*slot].sample.to_vec()
            })
            .collect();
        Ok(NetworkState {
            topology: self.topology()?,
            next: self.next,
            samples,
        })
    }

    pub(super) fn restore(
        &mut self,
        state: NetworkState,
        stations: &mut [Station],
    ) -> Result<(), String> {
        if state.topology != self.topology()? || state.samples.len() != self.routes.len() {
            return Err(format!(
                "ネットワーク No.{} のリンク設定が保存時と異なります",
                self.number
            ));
        }
        for (route, sample) in self.routes.iter().zip(state.samples) {
            if sample.len() != route.source_range.clone().count()
                || route.area.bit() && sample.iter().any(|&value| value > 1)
            {
                return Err(format!(
                    "ネットワーク No.{} の受信待ちデータが不正です",
                    self.number
                ));
            }
            route.stage(sample.into(), stations);
        }
        self.next = state.next;
        Ok(())
    }
}

impl CyclicRoute {
    fn stage(&self, sample: Arc<[u16]>, stations: &mut [Station]) {
        for (endpoint, slot) in &self.receivers {
            if stations[endpoint.station].starting() {
                continue;
            }
            stations[endpoint.station].refresh[*slot].sample = Arc::clone(&sample);
        }
    }
}

fn range(start: u32, points: u16) -> Result<RangeInclusive<u32>, String> {
    let end = u32::from(points)
        .checked_sub(1)
        .and_then(|last| start.checked_add(last))
        .ok_or("リンク範囲の点数がゼロ、または番地が範囲外です")?;
    Ok(start..=end)
}

fn reserve<K: Ord>(
    occupied: &mut BTreeMap<K, BTreeMap<u32, u32>>,
    key: K,
    cells: &RangeInclusive<u32>,
) -> Result<(), String> {
    let starts = occupied.entry(key).or_default();
    if starts
        .range(..=cells.end())
        .next_back()
        .is_some_and(|(_, end)| end >= cells.start())
    {
        return Err("リンクの送信割付または受信先が重複しています".into());
    }
    starts.insert(*cells.start(), *cells.end());
    Ok(())
}

fn endpoint_range(
    endpoint: &Endpoint,
    stations: usize,
    area: LinkArea,
    points: u16,
) -> Result<RangeInclusive<u32>, String> {
    if endpoint.station >= stations {
        return Err(format!("PLC番号 {} が未登録です", endpoint.station));
    }
    if area_is_bit(&endpoint.area)? != area.bit() {
        return Err(format!(
            "{} と {} のデバイス幅が一致しません",
            area.name(),
            endpoint.area
        ));
    }
    range(endpoint.start, points)
}

pub(super) fn compile(
    mut networks: Vec<Network>,
    stations: &mut [Station],
) -> Result<Vec<CyclicNetwork>, String> {
    networks.sort_by_key(|network| network.number);
    if networks
        .windows(2)
        .any(|pair| pair[0].number == pair[1].number)
    {
        return Err("ネットワーク番号が重複しています".into());
    }
    let mut occupied = BTreeMap::new();
    networks
        .into_iter()
        .map(|network| {
            let prefix = format!("ネットワーク No.{}", network.number);
            if network.number == 0 || network.period.is_zero() || network.routes.is_empty() {
                return Err(format!("{prefix}: 番号、周期、経路を指定してください"));
            }
            let mut link_ranges = BTreeMap::new();
            let mut routes = Vec::new();
            for route in network.routes {
                let context = format!("{prefix} {}{:X}", route.area.name(), route.start);
                let route = (|| {
                    reserve(
                        &mut link_ranges,
                        route.area,
                        &range(route.start, route.points)?,
                    )?;
                    let source_range =
                        endpoint_range(&route.source, stations.len(), route.area, route.points)?;
                    if route.receivers.is_empty() {
                        return Err("受信局を指定してください".into());
                    }
                    let mut receivers = Vec::new();
                    for endpoint in route.receivers {
                        let cells =
                            endpoint_range(&endpoint, stations.len(), route.area, route.points)?;
                        reserve(
                            &mut occupied,
                            (endpoint.station, endpoint.area.clone()),
                            &cells,
                        )?;
                        let refresh =
                            RefreshRange::new(endpoint.area.clone(), cells, route.area.bit())?;
                        let slots = &mut stations[endpoint.station].refresh;
                        let slot = slots.len();
                        slots.push(refresh);
                        receivers.push((endpoint, slot));
                    }
                    Ok(CyclicRoute {
                        area: route.area,
                        link_start: route.start,
                        source: route.source,
                        source_range,
                        receivers,
                    })
                })()
                .map_err(|error: String| format!("{context}: {error}"))?;
                routes.push(route);
            }
            Ok(CyclicNetwork {
                number: network.number,
                period: network.period,
                next: Duration::ZERO,
                routes,
            })
        })
        .collect()
}

pub(super) fn cycle(
    now: Duration,
    networks: &mut [CyclicNetwork],
    stations: &mut [Station],
) -> Result<Vec<Transfer>, StationError> {
    let mut staged = Vec::new();
    for (index, network) in networks
        .iter()
        .enumerate()
        .filter(|(_, network)| network.next == now)
    {
        let next = now
            .checked_add(network.period)
            .ok_or_else(|| StationError {
                station: network.routes[0].source.station,
                message: format!("ネットワーク No.{} の仮想時刻が範囲外です", network.number),
            })?;
        let mut transfers = Vec::new();
        for (route_index, route) in network.routes.iter().enumerate() {
            let source = &route.source;
            if !stations[source.station].can_transmit(now) {
                continue;
            }
            let values = stations[source.station]
                .runner
                .link_values(&source.area, route.source_range.clone(), route.area.bit())
                .map_err(|message| StationError {
                    station: source.station,
                    message: format!(
                        "ネットワーク No.{} {}{:X}: {message}",
                        network.number,
                        route.area.name(),
                        route.link_start
                    ),
                })?;
            transfers.push((
                route_index,
                Transfer {
                    network: network.number,
                    area: route.area,
                    start: route.link_start,
                    source: source.station,
                    values,
                },
            ));
        }
        staged.push((index, next, transfers));
    }
    let mut result = Vec::new();
    for (index, next, transfers) in staged {
        let network = &mut networks[index];
        // All senders have been sampled; now stage the next CPU input refreshes.
        for (route_index, transfer) in transfers {
            network.routes[route_index].stage(Arc::from(transfer.values.as_slice()), stations);
            result.push(transfer);
        }
        network.next = next;
    }
    Ok(result)
}
