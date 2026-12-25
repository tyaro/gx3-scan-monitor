//! State at the boundary after all due CPU ENDs and all due link transfers.
use super::{link::NetworkState, MultiPlc, Network, Station, StationOutage};
use crate::{Engine, Result};
use bincode::Options;
use gx3sim_ir::TrialIr;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, time::Duration};

const MAGIC: &[u8] = b"GX3MULTI\x01";
const OUTAGE_MAGIC: &[u8] = b"GX3MULTI\x02";
const MAX_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
struct StationState<'a> {
    next: Duration,
    #[serde(borrow)]
    cpu: Cow<'a, [u8]>,
}

#[derive(Deserialize, Serialize)]
struct State<'a> {
    time: Duration,
    #[serde(borrow)]
    stations: Vec<StationState<'a>>,
    networks: Vec<NetworkState>,
}

#[derive(Deserialize, Serialize)]
struct OutageState<'a> {
    #[serde(borrow)]
    state: State<'a>,
    outages: Vec<StationOutage>,
    ends: Vec<Option<Duration>>,
}

fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_limit(MAX_BYTES)
        .reject_trailing_bytes()
}

// Every clock starts at zero. At a whole-step boundary its last event is at
// or before the saved instant, and its next event is strictly after it.
fn last_event(next: Duration, period: Duration, time: Duration) -> Result<Duration> {
    next.checked_sub(period)
        .filter(|&last| last <= time && time < next && next.as_nanos() % period.as_nanos() == 0)
        .ok_or_else(|| "保存時刻と次回の仮想時刻が一致しません".into())
}

// Count the scheduled scans before a boundary, excluding the known outages.
fn active_scans(station: &Station, next: u128) -> u128 {
    let period = station.period.as_nanos();
    let total = next.div_ceil(period);
    total
        - station
            .outages
            .iter()
            .map(|&(start, end)| {
                let start = start.as_nanos().div_ceil(period).min(total);
                let end = end.as_nanos().div_ceil(period).min(total);
                end - start
            })
            .sum::<u128>()
}

impl MultiPlc {
    pub fn checkpoint(&self) -> Result<Vec<u8>> {
        let time = self
            .last_time
            .ok_or("保存できる多局の確定時刻がありません")?;
        if self.stations.iter().any(|station| station.power_cut) {
            return Err("1局だけ電源を入れ直した後の多局状態は保存できません".into());
        }
        let mut due = vec![Duration::ZERO; self.stations.len()];
        for &(next, index) in &self.due {
            due[index] = next;
        }
        let stations = self
            .stations
            .iter()
            .zip(due)
            .enumerate()
            .map(|(index, (plc, next))| {
                let cpu = plc
                    .runner
                    .checkpoint()
                    .map_err(|error| format!("PLC {index}: {error}"))?;
                Ok(StationState {
                    next,
                    cpu: Cow::Owned(cpu),
                })
            })
            .collect::<Result<_>>()?;
        let networks = self
            .networks
            .iter()
            .map(|net| net.checkpoint(&self.stations))
            .collect::<Result<_>>()?;
        let state = State {
            time,
            stations,
            networks,
        };
        let outages: Vec<_> = self
            .stations
            .iter()
            .enumerate()
            .flat_map(|(station, plc)| {
                plc.outages.iter().map(move |&(start, end)| StationOutage {
                    station,
                    start,
                    end,
                })
            })
            .collect();
        let mut bytes = if outages.is_empty() {
            MAGIC
        } else {
            OUTAGE_MAGIC
        }
        .to_vec();
        let encoded = if outages.is_empty() {
            codec().serialize_into(&mut bytes, &state)
        } else {
            let ends = self
                .stations
                .iter()
                .map(|station| station.last_end)
                .collect();
            codec().serialize_into(
                &mut bytes,
                &OutageState {
                    state,
                    outages,
                    ends,
                },
            )
        };
        encoded.map_err(|error| format!("多局状態を書き出せません: {error}"))?;
        Ok(bytes)
    }

    /// Build an independent replacement from the same ordered station IRs and
    /// link configuration. The caller verifies the original project identities.
    pub fn from_checkpoint(docs: &[&TrialIr], networks: &[Network], bytes: &[u8]) -> Result<Self> {
        let ordinary = bytes.strip_prefix(MAGIC);
        let data = ordinary
            .or_else(|| bytes.strip_prefix(OUTAGE_MAGIC))
            .ok_or("多局状態の形式または版が一致しません")?;
        if data.len() as u64 > MAX_BYTES {
            return Err("多局状態が容量上限を超えています".into());
        }
        let decode_error = |e| format!("多局状態を読み込めません: {e}");
        let (state, outages, ends) = if ordinary.is_some() {
            (
                codec().deserialize(data).map_err(decode_error)?,
                Vec::new(),
                None,
            )
        } else {
            let saved: OutageState = codec().deserialize(data).map_err(decode_error)?;
            if saved.outages.is_empty() || saved.ends.len() != saved.state.stations.len() {
                return Err("局停止を含む多局状態の項目が一致しません".into());
            }
            (saved.state, saved.outages, Some(saved.ends))
        };
        if docs.len() != state.stations.len() || networks.len() != state.networks.len() {
            return Err("保存時と局構成またはリンク設定が異なります".into());
        }
        let engines = docs
            .iter()
            .zip(&state.stations)
            .enumerate()
            .map(|(index, (doc, saved))| {
                Engine::import_end(doc, &saved.cpu).map_err(|e| format!("PLC {index}: {e}"))
            })
            .collect::<Result<_>>()?;
        let mut plc = Self::new(engines)
            .map_err(|e| e.message)?
            .with_networks(networks.to_vec())?
            .with_outages(outages)?;
        plc.due.clear();
        let mut last = None;
        for (index, (station, saved)) in plc.stations.iter_mut().zip(state.stations).enumerate() {
            let scheduled_time = last_event(saved.next, station.period, state.time)?;
            let end = ends
                .as_ref()
                .map_or(Some(scheduled_time), |ends| ends[index]);
            let scans = station.runner.scan_number() as u128;
            if active_scans(station, saved.next.as_nanos()) != scans
                || !end.is_some_and(|end| {
                    end <= scheduled_time
                        && end.as_nanos() % station.period.as_nanos() == 0
                        && !station.offline(end)
                        && active_scans(station, end.as_nanos()) + 1 == scans
                })
            {
                return Err(format!("PLC {index} のENDと次回スキャン時刻が一致しません"));
            }
            station.last_end = end;
            last = last.max(Some(scheduled_time));
            plc.due.insert((saved.next, index));
        }
        for (net, saved) in plc.networks.iter_mut().zip(state.networks) {
            last = last.max(Some(last_event(saved.next, net.period, state.time)?));
            net.restore(saved, &mut plc.stations)?;
        }
        if last != Some(state.time) {
            return Err("保存時刻に確定したスキャンまたはリンク転送がありません".into());
        }
        plc.last_time = last;
        Ok(plc)
    }
}
