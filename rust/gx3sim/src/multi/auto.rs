//! Intersect master station allocations with CPU refresh rows on one virtual network.
use gx3sim_engine::multi::{Endpoint, LinkArea, Network, Route};
use gx3sim_reader::{
    archive::Archive,
    network::{self, NetworkModule, Refresh},
};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

pub(super) struct Automatic {
    pub networks: Vec<Network>,
    pub diagnostics: Vec<String>,
}

struct Member<'a> {
    plc: usize,
    name: &'a str,
    module: NetworkModule,
}

pub(super) fn discover(projects: &[(String, PathBuf)], cycle_ms: u64) -> Result<Automatic, String> {
    if cycle_ms == 0 {
        return Err("自動ネットワークの周期は正の整数で指定してください".into());
    }
    let mut result = Automatic {
        networks: vec![],
        diagnostics: vec![],
    };
    let mut grouped = BTreeMap::<u16, Vec<Member>>::new();
    for (plc, (name, path)) in projects.iter().enumerate() {
        let modules = Archive::open(path)
            .and_then(|archive| network::modules(&archive))
            .map_err(|e| format!("{name} ({}): {e}", path.display()))?;
        if modules.is_empty() {
            result
                .diagnostics
                .push(format!("PLC {name}: CC-Link IE Control ユニットなし"));
        }
        for module in modules {
            let number = u16::try_from(module.network)
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| {
                    format!(
                        "{name} / {}: ネットワーク番号 {} が範囲外です",
                        module.source, module.network
                    )
                })?;
            grouped
                .entry(number)
                .or_default()
                .push(Member { plc, name, module });
        }
    }
    for (number, members) in grouped {
        let mut diagnostics = Vec::new();
        let routes = build(&members, &mut diagnostics)
            .map_err(|e| format!("ネットワーク No.{number}: {e}"))?;
        if routes.is_empty() {
            diagnostics.push("実行可能な局間転送経路なし".into());
        } else {
            result.networks.push(Network {
                // The status needs the state of every station, and some have no project here.
                members: Vec::new(),
                number,
                period: Duration::from_millis(cycle_ms),
                routes,
            });
        }
        result.diagnostics.extend(
            diagnostics
                .into_iter()
                .map(|d| format!("ネットワーク No.{number}: {d}")),
        );
    }
    Ok(result)
}

fn area(name: &str) -> Result<LinkArea, String> {
    match name {
        "LB" => Ok(LinkArea::Lb),
        "LW" => Ok(LinkArea::Lw),
        _ => Err(format!("リンク種別 {name} は未対応です")),
    }
}

// The reader checks the inclusive bounds of every link and CPU span. Its
// exclusive end can be one past the final u32 address.
fn span(start: u32, points: u32) -> Range<u64> {
    let start = u64::from(start);
    start..start + u64::from(points)
}

struct Mapping<'a> {
    member: usize,
    plc: usize,
    row: &'a Refresh,
    link: Range<u64>,
}

impl Mapping<'_> {
    fn endpoint(&self, start: u64) -> Endpoint {
        Endpoint {
            station: self.plc,
            area: self.row.cpu_area.clone(),
            // CPU and link spans are validated before their intersections.
            start: (u64::from(self.row.cpu_start) + (start - self.link.start)) as u32,
        }
    }
}

fn build(members: &[Member], diagnostics: &mut Vec<String>) -> Result<Vec<Route>, String> {
    let mut local = BTreeMap::new();
    let mut masters = Vec::new();
    let mut mappings: BTreeMap<LinkArea, Vec<Mapping>> = BTreeMap::new();
    for (index, member) in members.iter().enumerate() {
        let module = &member.module;
        for station in std::iter::once(module.station).chain(module.redundant_station) {
            if station == 0 || local.insert(station, index).is_some() {
                return Err(format!(
                    "{} / {}: 局番 {station} がゼロまたは重複しています",
                    member.name, module.source
                ));
            }
        }
        if module.master {
            masters.push(member);
        }
        for row in &module.refresh {
            if matches!(row.link.as_str(), "SB" | "SW") {
                continue; // Module-local status devices do not carry station cyclic data.
            }
            let device = area(&row.link)?;
            mappings.entry(device).or_default().push(Mapping {
                member: index,
                plc: member.plc,
                row,
                link: span(row.start, row.points),
            });
        }
    }
    let master = match masters.as_slice() {
        [master] => master,
        [] => {
            diagnostics.push("マスタ局の原本なし・局別割付未解決".into());
            return Ok(vec![]);
        }
        _ => return Err("複数のマスタ局が登録されています".into()),
    };

    let mut allocations = BTreeMap::<(LinkArea, u64, u64), BTreeSet<u32>>::new();
    for allocation in &master.module.allocations {
        let device = area(&allocation.link)?;
        let r = span(allocation.start, allocation.points);
        let stations = allocations.entry((device, r.start, r.end)).or_default();
        if allocation.station == 0 || !stations.insert(allocation.station) {
            return Err(format!(
                "{}{:X} の局別割付が不正または重複しています",
                device.name(),
                r.start
            ));
        }
    }
    if allocations.is_empty() {
        diagnostics.push(format!("{} のマスタ設定に送信割付なし", master.name));
    }
    let mut result = Vec::new();
    let mut previous = None;
    for ((device, start, end), stations) in allocations {
        let owners = stations
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join("/");
        let label = format!(
            "{}{:X}..{}{:X} (局{owners})",
            device.name(),
            start,
            device.name(),
            end - 1
        );
        if previous.is_some_and(|(area, prev_end)| area == device && prev_end > start) {
            return Err(format!("{label}: 局別送信割付が重複しています"));
        }
        previous = Some((device, end));

        // Only UnitConfig's primary/redundant numbers on one module attest a
        // shared owner. Identical geometry alone is insufficient evidence.
        let owner = stations.first().and_then(|s| local.get(s)).copied();
        if stations.iter().any(|s| local.get(s).copied() != owner) {
            return Err(format!(
                "{label}: 同じ送信割付を単一ユニットの主局・冗長局へ対応付けられません"
            ));
        }
        let Some(owner) = owner else {
            diagnostics.push(format!("{label}: 送信局の原本なし"));
            continue;
        };
        let rows = mappings.get(&device).map_or(&[][..], Vec::as_slice);
        join_refresh(device, start..end, rows, owner, &mut result, diagnostics)
            .map_err(|e| format!("{label}: {e}"))?;
    }
    Ok(result)
}

fn join_refresh(
    area: LinkArea,
    assigned: Range<u64>,
    rows: &[Mapping],
    owner: usize,
    routes: &mut Vec<Route>,
    diagnostics: &mut Vec<String>,
) -> Result<(), String> {
    let mut cuts = vec![assigned.start, assigned.end];
    let mut active = Vec::new();
    for row in rows {
        let start = row.link.start.max(assigned.start);
        let end = row.link.end.min(assigned.end);
        if start < end {
            cuts.extend([start, end]);
            active.push(row);
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    for segment in cuts.windows(2) {
        let (mut start, end) = (segment[0], segment[1]);
        let mut source = None;
        let mut receivers = Vec::new();
        for &row in &active {
            if row.link.contains(&start) {
                if row.member != owner {
                    receivers.push(row);
                } else if source.replace(row).is_some() {
                    return Err(format!(
                        "{}{:X}: 送信側のリフレッシュ範囲が重複しています",
                        area.name(),
                        start
                    ));
                }
            }
        }
        let source = match (source, receivers.is_empty()) {
            (Some(source), false) => source,
            (sender, no_receivers) => {
                let reason = if !no_receivers {
                    "送信側のリフレッシュなし"
                } else if sender.is_some() {
                    "登録した受信局のリフレッシュなし"
                } else {
                    "送受信のリフレッシュなし"
                };
                diagnostics.push(format!(
                    "{}{:X}..{}{:X}: {reason}",
                    area.name(),
                    start,
                    area.name(),
                    end - 1
                ));
                continue;
            }
        };
        while start < end {
            let points = (end - start).min(u64::from(u16::MAX)) as u16;
            routes.push(Route {
                area,
                start: start as u32,
                points,
                source: source.endpoint(start),
                receivers: receivers.iter().map(|r| r.endpoint(start)).collect(),
            });
            start += u64::from(points);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gx3sim_reader::network::Allocation;

    fn member(plc: usize, station: u32, start: u32, points: u32, cpu: u32) -> Member<'static> {
        Member {
            plc,
            name: "fixture",
            module: NetworkModule {
                network: 7,
                station,
                redundant_station: None,
                master: false,
                source: "fixture.w3pa".into(),
                allocations: vec![],
                refresh: vec![Refresh {
                    link: "LW".into(),
                    start,
                    points,
                    cpu_area: "D".into(),
                    cpu_start: cpu,
                }],
            },
        }
    }

    fn alloc(station: u32, start: u32, points: u32) -> Allocation {
        Allocation {
            station,
            link: "LW".into(),
            start,
            points,
        }
    }

    #[test]
    fn joins_installed_receivers_at_refresh_boundaries() {
        let mut master = member(2, 1, 12, 8, 100);
        master.module.master = true;
        master.module.redundant_station = Some(2);
        master.module.allocations = vec![alloc(1, 10, 9), alloc(2, 10, 9), alloc(9, 30, 1)];
        let members = vec![master, member(0, 3, 10, 7, 200), member(1, 4, 15, 5, 300)];
        let mut diagnostics = Vec::new();
        let routes = build(&members, &mut diagnostics).unwrap();
        let got = routes
            .iter()
            .map(|r| {
                assert_eq!(r.source.station, 2);
                (
                    r.start,
                    r.points,
                    r.source.start,
                    r.receivers
                        .iter()
                        .map(|e| (e.station, e.start))
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            got,
            vec![
                (12, 3, 100, vec![(0, 202)]),
                (15, 2, 103, vec![(0, 205), (1, 300)]),
                (17, 2, 105, vec![(1, 302)]),
            ]
        );
        assert!(diagnostics
            .iter()
            .any(|d| d.contains("局9") && d.contains("原本なし")));
    }

    #[test]
    fn identical_ranges_need_attested_redundant_ownership() {
        let mut master = member(0, 1, 0, 4, 0);
        master.module.master = true;
        master.module.allocations = vec![alloc(1, 0, 4), alloc(2, 0, 4)];
        let mut members = vec![master, member(1, 3, 0, 4, 0)];
        assert!(build(&members, &mut vec![]).is_err());
        members[1].module.station = 2;
        assert!(build(&members, &mut vec![]).is_err());
        members[0].module.allocations = vec![alloc(1, 0, 4), alloc(2, 3, 4)];
        assert!(build(&members, &mut vec![]).is_err());
        members[0].module.allocations = vec![alloc(7, 0, 4), alloc(8, 0, 4)];
        let mut diagnostics = vec![];
        assert!(build(&members, &mut diagnostics).unwrap().is_empty());
        assert!(diagnostics
            .iter()
            .any(|d| d.contains("局7/8") && d.contains("原本なし")));
    }
}
