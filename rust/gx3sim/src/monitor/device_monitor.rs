//! Read-only consecutive device addresses sampled at a successful scan boundary.
use super::session::Point;
use gx3sim_engine::scan_boundary::DeviceRange;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) struct Range {
    points: Vec<Point>,
}

impl Range {
    pub fn parse(first: &str, count: usize, format: &str) -> Result<Self, String> {
        let first = first.to_ascii_uppercase();
        let device = gx3sim_reader::device::parse(&first).ok_or("先頭番地が不正です")?;
        let (stride, suffix) = match (device.bit, format) {
            (true, "bit") | (false, "u16" | "hex") => (1, ""),
            (false, "i16") => (1, ":S"),
            (false, "i32") => (2, ":D"),
            (false, "u32") => (2, ":UD"),
            (false, "real") => (2, ":E"),
            _ => return Err("デバイスに対応する型を選んでください".into()),
        };
        if !(1..=128).contains(&count) {
            return Err("表示行数は1〜128です".into());
        }
        if device
            .address
            .checked_add((count * stride - 1) as u32)
            .is_none()
        {
            return Err("表示する番地の範囲が上限を超えています".into());
        }
        let points = (0..count)
            .map(|index| {
                let address = device.address + (index * stride) as u32;
                let base = if matches!(device.area, "X" | "Y" | "B" | "W" | "SB" | "SW" | "DX" | "DY") {
                    format!("{}{address:X}", device.area)
                } else {
                    format!("{}{address}", device.area)
                };
                Point::parse(&format!("{base}{suffix}"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { points })
    }

    pub fn observe(
        &self,
        limits: &BTreeMap<String, u32>,
        read: impl FnOnce(&[DeviceRange]) -> Result<Vec<Result<Vec<u16>, String>>, String>,
    ) -> Result<Vec<Value>, String> {
        let valid = |point: &Point| {
            limits
                .get(&point.range.area)
                .is_none_or(|limit| point.range.start + (point.range.points as u32 - 1) < *limit)
        };
        let ranges = self
            .points
            .iter()
            .filter(|point| valid(point))
            .map(|point| point.range.clone())
            .collect::<Vec<_>>();
        let mut values = read(&ranges)?.into_iter();
        Ok(self
            .points
            .iter()
            .map(|point| {
                let words = if valid(point) {
                    values
                        .next()
                        .unwrap_or_else(|| Err("監視結果がありません".into()))
                } else {
                    Err("CPUのデバイス割付範囲外".into())
                };
                let count = point.range.points;
                let mut value = point.value(words);
                value["words"] = json!(count);
                value
            })
            .collect())
    }

    pub fn limit(&self, limits: &BTreeMap<String, u32>) -> Option<u32> {
        limits.get(&self.points[0].range.area).copied()
    }
}

/// Confirm allocations the same way as gx3reader.configuration: the CPU.PRM
/// quantity and one w3pa allocation item must agree before applying a limit.
pub(super) fn limits(path: &std::path::Path, sha256: &str) -> BTreeMap<String, u32> {
    gx3sim_reader::archive::Archive::open(path)
        .ok()
        .filter(|archive| archive.sha256() == sha256)
        .map(|archive| limits_from_archive(&archive))
        .unwrap_or_default()
}

pub(super) fn limits_from_archive(archive: &gx3sim_reader::archive::Archive) -> BTreeMap<String, u32> {
    read_limits(archive).unwrap_or_default()
}

fn read_limits(archive: &gx3sim_reader::archive::Archive) -> Option<BTreeMap<String, u32>> {
    let cpu = archive.read("CPU.PRM").ok()?;
    let u16_at = |bytes: &[u8], at| {
        bytes
            .get(at..at + 2)
            .map(|raw| u16::from_le_bytes(raw.try_into().unwrap()))
    };
    let u32_at = |bytes: &[u8], at| {
        bytes
            .get(at..at + 4)
            .map(|raw| u32::from_le_bytes(raw.try_into().unwrap()))
    };
    if !cpu.starts_with(&[0x80, 0]) {
        return None;
    }
    let mut offset = u16_at(&cpu, 2)? as usize;
    if offset < 16 || offset % 2 != 0 {
        return None;
    }
    let mut allocation = None;
    while let Some(header) = cpu.get(offset..offset + 8) {
        let length = (u32_at(header, 0)? as usize).checked_mul(2)?;
        let end = offset.checked_add(length)?;
        if length < 8 || end > cpu.len() {
            return None;
        }
        if u16_at(header, 4)? == 0x3401 {
            let array = cpu.get(offset + 12..end)?;
            if allocation.is_some()
                || array.len() != (u32_at(&cpu, offset + 8)? as usize).checked_mul(8)?
            {
                return None;
            }
            allocation = Some(array);
        }
        offset = end;
    }
    if cpu.get(offset..) != Some(&[0xff; 4]) {
        return None;
    }
    let quantity = allocation?;
    let areas = [("M", 1, 2002), ("D", 32, 2011), ("W", 48, 2012)];
    let mut entries = BTreeMap::<u32, Vec<(u32, u32, u32)>>::new();
    for member in archive
        .names()
        .filter(|name| name.to_ascii_lowercase().ends_with(".w3pa"))
    {
        let Ok(data) = archive.read(member) else {
            continue;
        };
        let mut offset = 0;
        let mut items = Vec::new();
        while offset < data.len() {
            let Some(length) = u32_at(&data, offset) else {
                items.clear();
                break;
            };
            let Some(end) = offset.checked_add(length as usize) else {
                items.clear();
                break;
            };
            if length < 8 || end > data.len() {
                items.clear();
                break;
            }
            let key = u32_at(&data, offset + 4)?;
            if areas.iter().any(|(_, _, item)| *item == key) {
                if length != 93
                    || [
                        u32_at(&data, offset + 8)?,
                        u32_at(&data, offset + 12)?,
                        u32_at(&data, offset + 16)?,
                    ] != [1, 1, 17]
                {
                    items.clear();
                    break;
                }
                items.push((
                    key,
                    (
                        u32_at(&data, offset + 20)?,
                        u32_at(&data, offset + 28)?,
                        u32_at(&data, offset + 32)?,
                    ),
                ));
            }
            offset = end;
        }
        for (key, item) in items {
            entries.entry(key).or_default().push(item);
        }
    }
    Some(
        areas
            .into_iter()
            .filter_map(|(area, code, item)| {
                let mut counts = quantity
                    .chunks_exact(8)
                    .filter(|bytes| u16_at(bytes, 0) == Some(code));
                let row = counts.next()?;
                let &[(item_code, count, multiplier)] = entries.get(&item)?.as_slice() else {
                    return None;
                };
                if counts.next().is_some()
                    || u16_at(row, 2)? != 1
                    || item_code != u32::from(code)
                    || u32_at(row, 4)? != count
                    || multiplier == 0
                {
                    return None;
                }
                Some((area.into(), count.checked_mul(multiplier)?))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_register_ranges_use_decimal_addresses_and_real_word_pairs() {
        let range = Range::parse("ZR8342", 2, "real").unwrap();
        let values = range
            .observe(&BTreeMap::new(), |ranges| {
                assert_eq!(
                    ranges
                        .iter()
                        .map(|r| (r.area.as_str(), r.start, r.points))
                        .collect::<Vec<_>>(),
                    [("ZR", 8342, 2), ("ZR", 8344, 2)],
                );
                Ok(vec![Ok(vec![0, 0x4248]), Ok(vec![0, 0xc1a0])])
            })
            .unwrap();
        assert_eq!(values[0]["value"], json!(50.0));
        assert_eq!(values[1]["value"], json!(-20.0));
        assert!(Range::parse("ZR8342", 1, "bit").is_err());
    }
}
