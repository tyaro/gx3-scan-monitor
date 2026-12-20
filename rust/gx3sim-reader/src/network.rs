//! Offline CC-Link IE Control configuration from UnitConfig.dat and W3PA records.
use crate::{database::Database, device, Archive, Result};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkModule {
    pub network: u32,
    pub station: u32,
    pub redundant_station: Option<u32>,
    pub master: bool,
    pub source: String,
    pub allocations: Vec<Allocation>,
    pub refresh: Vec<Refresh>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Allocation {
    pub station: u32,
    pub link: String,
    pub start: u32,
    pub points: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refresh {
    pub link: String,
    pub start: u32,
    pub points: u32,
    pub cpu_area: String,
    pub cpu_start: u32,
}

/// Match each parameter file to one physical module by station type and number.
/// NetworkNo in UnitConfig.dat can be zero, so the network number comes from item 5004.
pub fn modules(archive: &Archive) -> Result<Vec<NetworkModule>> {
    let db = Database::member(archive, "UnitConfig.dat")?;
    let mut units = BTreeMap::new();
    for row in db.query(
        "SELECT p.ObjectID,p.UnitNWType,p.StationNo,p.UnitNWTypeRedundant,p.StationNoRedundant
         FROM ParameterUnit p JOIN Unit u ON u.ObjectID=p.ObjectID
         JOIN Object o ON o.ObjectID=p.ObjectID WHERE p.Identificationkey=0
         AND (p.UnitNWType IN (4865,4866) OR p.UnitNWTypeRedundant IN (4865,4866))",
    )? {
        let number = |col: usize| {
            row[col]
                .integer()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or("UnitConfig.dat のネットワークユニット情報が不正")
        };
        let id = number(0)?;
        let master = match number(1)? {
            0x1301 => true,
            0x1302 => false,
            other => {
                return Err(format!(
                    "ObjectID={id} の主系ネットワーク種別 {other:#x} が未対応"
                ))
            }
        };
        let station = number(2)?;
        let redundant = match (number(3)?, number(4)?) {
            (0, 0) => None,
            (0x1301 | 0x1302, n) if n != 0 && n != station => Some(n),
            _ => return Err(format!("ObjectID={id} の冗長側局設定が不正")),
        };
        if units.insert((master, station), (id, redundant)).is_some() {
            return Err(format!(
                "UnitConfig.dat で局番 {station} のユニット対応が一意でありません"
            ));
        }
    }
    let mut modules = Vec::new();
    for member in archive.members().iter().filter(|m| {
        !m.is_dir
            && m.size >= 8
            && m.name
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("w3pa"))
    }) {
        let data = archive.read(&member.name)?;
        if data.get(4..8) != Some(5003u32.to_le_bytes().as_slice()) {
            continue;
        }
        let mut module = parameter(&data).map_err(|e| format!("{}: {e}", member.name))?;
        let (_, redundant_station) =
            units
                .remove(&(module.master, module.station))
                .ok_or_else(|| {
                    format!(
                        "{}: UnitConfig.dat の局種別・局番 {} と一意に対応しません",
                        member.name, module.station
                    )
                })?;
        module.redundant_station = redundant_station;
        module.source = member.name.clone();
        modules.push(module);
    }
    if let Some((_, (id, _))) = units.first_key_value() {
        return Err(format!(
            "UnitConfig.dat ObjectID={id} に対応する詳細パラメータがありません"
        ));
    }
    modules.sort_by_key(|m| (m.network, m.station));
    Ok(modules)
}

// The caller checks the enclosing record or field length before accessing offsets.
fn dword(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn word(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}

fn parameter(mut data: &[u8]) -> Result<NetworkModule> {
    let mut records = BTreeMap::new();
    while !data.is_empty() {
        if data.len() < 8 {
            return Err("詳細パラメータの項目ヘッダーが欠けています".into());
        }
        let size = dword(data, 0) as usize;
        let key = dword(data, 4);
        if size < 8 || size > data.len() {
            return Err(format!("項目 {key} の長さが不正"));
        }
        let (record, rest) = data.split_at(size);
        data = rest;
        if matches!(key, 5003 | 5004 | 5007 | 5100 | 5110) {
            if size < 80 || [dword(record, 8), dword(record, 12), dword(record, 16)] != [1, 1, 4] {
                return Err(format!("項目 {key} の形式が未対応"));
            }
            if records.insert(key, record).is_some() {
                return Err(format!("項目 {key} が重複"));
            }
        }
    }
    let scalar = |key| -> Result<u32> {
        let record = records
            .get(&key)
            .ok_or_else(|| format!("項目 {key} がありません"))?;
        if record.len() != 80 {
            return Err(format!("項目 {key} がスカラー形式ではありません"));
        }
        Ok(dword(record, 20))
    };
    let master = match scalar(5003)? {
        0 => true,
        1 => false,
        value => return Err(format!("局種別 {value} は未対応")),
    };
    let network = scalar(5004)?;
    let station = scalar(5007)?;
    if network == 0 || station == 0 {
        return Err("ネットワーク番号または局番がゼロです".into());
    }
    let mut allocations = Vec::new();
    if let Some(record) = records.get(&5100) {
        for (row, fields) in rows(record, 5100)? {
            let bytes = field(&fields, 256, 16).map_err(|e| format!("項目 5100 行 {row}: {e}"))?;
            for (link, offset) in [("LB", 0), ("LW", 8)] {
                let start = dword(bytes, offset);
                let points = dword(bytes, offset + 4);
                if points == 0 {
                    continue;
                }
                if start == u32::MAX || start.checked_add(points - 1).is_none() {
                    return Err(format!("項目 5100 行 {row}: {link} 割付範囲が不正"));
                }
                allocations.push(Allocation {
                    station: u32::from(row) + 1,
                    link: link.into(),
                    start,
                    points,
                });
            }
        }
    }
    let mut refresh = Vec::new();
    if let Some(record) = records.get(&5110) {
        for (row, fields) in rows(record, 5110)? {
            if let Some(mapping) =
                refresh_row(fields).map_err(|e| format!("項目 5110 行 {row}: {e}"))?
            {
                refresh.push(mapping);
            }
        }
    }
    Ok(NetworkModule {
        network,
        station,
        redundant_station: None,
        master,
        source: String::new(),
        allocations,
        refresh,
    })
}

type Fields<'a> = BTreeMap<u16, &'a [u8]>;

fn rows(record: &[u8], key: u32) -> Result<BTreeMap<u16, Fields<'_>>> {
    let count = dword(record, 20) as usize;
    let mut body = &record[24..record.len() - 56];
    let mut rows = BTreeMap::new();
    while !body.is_empty() {
        if body.len() < 12 {
            return Err(format!("項目 {key} の内部ヘッダーが欠けています"));
        }
        let row = word(body, 4);
        let field = word(body, 6);
        let size = dword(body, 8) as usize;
        if dword(body, 0) == 0 || size > body.len() - 12 || usize::from(row) >= count {
            return Err(format!("項目 {key} 行 {row} の内部項目が不正"));
        }
        let (value, rest) = body[12..].split_at(size);
        body = rest;
        let columns = rows.entry(row).or_insert_with(Fields::new);
        // 5100 repeats unrelated field numbers under different markers.
        let selected = matches!((key, field), (5100, 256) | (5110, 1..=4));
        if selected && columns.insert(field, value).is_some() {
            return Err(format!("項目 {key} 行 {row} の列 {field} が重複"));
        }
    }
    if rows.len() != count {
        return Err(format!(
            "項目 {key} の宣言行数 {count} が内部行数と一致しません"
        ));
    }
    Ok(rows)
}

fn field<'a>(fields: &Fields<'a>, key: u16, size: usize) -> Result<&'a [u8]> {
    fields
        .get(&key)
        .copied()
        .filter(|b| b.len() == size)
        .ok_or_else(|| format!("列 {key} の形式が不正"))
}

fn refresh_row(fields: Fields<'_>) -> Result<Option<Refresh>> {
    if word(field(&fields, 1, 2)?, 0) != 0 {
        return Err("CPU側の指定方式が未対応".into());
    }
    let name = fields
        .get(&2)
        .filter(|s| s.len() % 2 == 0)
        .ok_or("CPU側デバイス名が不正")?;
    let utf16: Vec<_> = name
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    let name = String::from_utf16(&utf16)
        .map_err(|_| "CPU側デバイス名が不正")?
        .to_ascii_uppercase();
    let name = name.trim_end_matches('\0');
    let address = field(&fields, 3, 10)?;
    let words = dword(field(&fields, 4, 4)?, 0);
    if name.is_empty() && words == 0 {
        return Ok(None);
    }
    let cpu = device::parse(name).ok_or_else(|| format!("CPU側デバイス {name:?} が未対応"))?;
    let (link, bit) = match word(address, 0) {
        0x14 => ("LB", true),
        0x15 => ("SB", true),
        0x30 => ("LW", false),
        0x31 => ("SW", false),
        code => return Err(format!("リンク側デバイス {code:#x} が未対応")),
    };
    let start = dword(address, 2);
    // The count is in words for both widths: 16 points each for LB and SB.
    let points = words
        .checked_mul(if bit { 16 } else { 1 })
        .ok_or("リフレッシュ範囲が不正")?;
    if dword(address, 6) != 0 || bit != cpu.bit {
        return Err("リンク側の形式またはCPU側とのデバイス幅が不正".into());
    }
    if points == 0
        || start.checked_add(points - 1).is_none()
        || cpu.address.checked_add(points - 1).is_none()
    {
        return Err("リフレッシュ範囲が不正".into());
    }
    Ok(Some(Refresh {
        link: link.into(),
        start,
        points,
        cpu_area: cpu.area.into(),
        cpu_start: cpu.address,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(key: u32, value: u32, body: &[u8]) -> Vec<u8> {
        let mut data: Vec<_> = [80 + body.len() as u32, key, 1, 1, 4, value]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        data.extend_from_slice(body);
        data.extend_from_slice(&[0; 56]);
        data
    }

    fn column(row: u16, key: u16, data: &[u8]) -> Vec<u8> {
        [
            1u32.to_le_bytes().as_slice(),
            &row.to_le_bytes(),
            &key.to_le_bytes(),
            &(data.len() as u32).to_le_bytes(),
            data,
        ]
        .concat()
    }

    fn refresh_fields(index: u16, name: &[u8], addr: &[u8], points: u32) -> Vec<u8> {
        [
            column(index, 1, &[0; 2]),
            column(index, 2, name),
            column(index, 3, addr),
            column(index, 4, &points.to_le_bytes()),
        ]
        .concat()
    }

    #[test]
    fn skips_empty_refresh_rows_between_active_rows() {
        let addr = [0x30, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let cpu_name = |name: &str| {
            name.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        let parse = |empty_name: &[u8], count| {
            let body = [
                refresh_fields(0, &cpu_name("D7"), &addr, 1),
                refresh_fields(1, empty_name, &addr, count),
                refresh_fields(2, &cpu_name("D9"), &addr, 2),
            ]
            .concat();
            parameter(
                &[
                    record(5003, 0, &[]),
                    record(5004, 1, &[]),
                    record(5007, 1, &[]),
                    record(5110, 3, &body),
                ]
                .concat(),
            )
        };
        for empty in [&[][..], &[0, 0]] {
            let module = parse(empty, 0).unwrap();
            let mappings: Vec<_> = module
                .refresh
                .iter()
                .map(|r| (r.cpu_start, r.points))
                .collect();
            assert_eq!(mappings, [(7, 1), (9, 2)]);
            assert!(parse(empty, 1).is_err());
        }
        assert!(parse(&cpu_name("D8"), 0).is_err());
    }

    #[test]
    fn decodes_relocated_refresh_and_rejects_invalid_tables() {
        let scalars = [
            record(5003, 0, &[]),
            record(5004, 7, &[]),
            record(5007, 1, &[]),
        ]
        .concat();
        let allocation: Vec<_> = [0x80u32, 16, 0x20, 32]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let name: Vec<_> = "BFE\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let addr = [
            0x14u16.to_le_bytes().as_slice(),
            &0x80u32.to_le_bytes(),
            &[0; 4],
        ]
        .concat();
        let table = [
            column(0, 1, &[0; 2]),
            column(0, 2, &name),
            column(0, 3, &addr),
            column(0, 4, &2u32.to_le_bytes()),
        ]
        .concat();
        let header = [scalars, record(5100, 1, &column(0, 256, &allocation))].concat();
        let parse = |body: &[u8], count| {
            parameter(&[header.as_slice(), &record(5110, count, body)].concat())
        };
        let module = parse(&table, 1).unwrap();
        assert_eq!(module.network, 7);
        assert_eq!(
            module.allocations[1],
            Allocation {
                station: 1,
                link: "LW".into(),
                start: 0x20,
                points: 32
            }
        );
        assert_eq!(
            module.refresh,
            [Refresh {
                link: "LB".into(),
                start: 0x80,
                points: 32,
                cpu_area: "B".into(),
                cpu_start: 0xfe
            }]
        );
        // A word device counts single words.
        let name: Vec<_> = "W20\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut word_addr = addr.clone();
        word_addr[..2].copy_from_slice(&0x30u16.to_le_bytes());
        let words = parse(&refresh_fields(0, &name, &word_addr, 2), 1).unwrap();
        assert_eq!(words.refresh[0].points, 2);
        let name: Vec<_> = "B0\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(parse(&refresh_fields(0, &name, &addr, 1 << 28), 1).is_err());
        assert!(parse(&table, 2).is_err());
        assert!(parse(&table[..table.len() - 1], 1).is_err());
        assert!(parse(&[table, column(0, 4, &8u32.to_le_bytes())].concat(), 1).is_err());
    }

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../private-regressions/gx3sim-reader/network-1.rs"
    ));
}
