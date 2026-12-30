//! Scan order in CPU.PRM record 3700h, checked against independent W3PA item 3601.
use crate::archive::Archive;
use crate::cpu_settings::{EventTrigger, ProgramSetting};
use gx3sim_ir::Trigger;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

pub(crate) fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
    let (value, rest) = data
        .split_at_checked(n)
        .ok_or("truncated parameter record")?;
    *data = rest;
    Ok(value)
}
pub(crate) fn u16le(data: &mut &[u8]) -> Result<u16, String> {
    Ok(u16::from_le_bytes(take(data, 2)?.try_into().unwrap()))
}
pub(crate) fn u32le(data: &mut &[u8]) -> Result<u32, String> {
    Ok(u32::from_le_bytes(take(data, 4)?.try_into().unwrap()))
}
pub(crate) fn utf16(data: &[u8]) -> Result<String, String> {
    if !data.len().is_multiple_of(2) {
        return Err("odd UTF-16 length".into());
    }
    let units: Vec<_> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    String::from_utf16(&units).map_err(|e| e.to_string())
}
pub(crate) fn cpu_records(data: &[u8]) -> Result<&[u8], String> {
    let mut h = data;
    if u16le(&mut h)? != 128 {
        return Err("unsupported CPU.PRM header".into());
    }
    let offset = usize::from(u16le(&mut h)?);
    if offset < 16 || offset % 2 != 0 {
        return Err("CPU.PRM record offset".into());
    }
    data.get(offset..)
        .ok_or_else(|| "CPU.PRM record offset".into())
}

pub(crate) fn next_cpu_record<'a>(records: &mut &'a [u8]) -> Result<Option<(u16, &'a [u8])>, String> {
    if *records == [255; 4] {
        return Ok(None);
    }
    let mut h = *records;
    let words = u32le(&mut h)? as usize;
    let key = u16le(&mut h)?;
    if words < 4 {
        return Err("bad CPU.PRM length".into());
    }
    let record = take(
        records,
        words.checked_mul(2).ok_or("CPU.PRM length overflow")?,
    )?;
    Ok(Some((key, &record[8..])))
}

/// The eight bytes GX Works3 derives from the memory and device settings.
pub(crate) fn memory_setting_id(cpu: &[u8]) -> Result<Option<[u8; 8]>, String> {
    let mut records = cpu_records(cpu)?;
    while let Some((key, value)) = next_cpu_record(&mut records)? {
        if key == 0x3409 {
            return value.try_into().map(Some).map_err(|_| "CPU.PRM 0x3409 の長さが未対応です".into());
        }
    }
    Ok(None)
}

#[derive(Serialize)]
pub(crate) struct FileRegisterCapacity {
    pub(crate) words: u32,
    last_word: u32,
    pub(crate) file_name: String,
    source: &'static str,
}

pub(crate) fn file_register_capacity(archive: &Archive) -> Result<FileRegisterCapacity, String> {
    let data = archive.read("CPU.PRM")?;
    let mut records = cpu_records(&data)?;
    let mut setting = None;
    // The common file setting stores the selected file name and capacity in K words.
    while let Some((key, record)) = next_cpu_record(&mut records)? {
        if key == 0x3300 && setting.replace(record).is_some() {
            return Err("CPU.PRM のファイルレジスタ設定 0x3300 が重複しています".into());
        }
    }
    let mut setting = setting.ok_or("CPU.PRM にファイルレジスタ設定 0x3300 がありません")?;
    let mode = u16le(&mut setting)?;
    if mode != 2 {
        return Err(format!(
            "CPU.PRM 0x3300 のファイルレジスタ設定方式 {mode} は未対応です"
        ));
    }
    let words = u32::from(u16le(&mut setting)?) * 1024;
    let last_word = words
        .checked_sub(1)
        .ok_or("CPU.PRM 0x3300 のファイルレジスタ容量が0です")?;
    let chars = usize::from(u16le(&mut setting)?);
    let name = utf16(take(&mut setting, chars * 2)?)?;
    // The payload is padded to four bytes: three words come before the name.
    let padding: &[u8] = if chars.is_multiple_of(2) { &[0xff; 2] } else { &[] };
    let file_name = name
        .strip_suffix('\0')
        .filter(|name| !name.is_empty() && !name.contains('\0') && setting == padding)
        .ok_or("CPU.PRM 0x3300 のファイル名形式が未対応です")?;
    Ok(FileRegisterCapacity {
        words,
        last_word,
        file_name: file_name.to_owned(),
        source: "CPU.PRM/0x3300",
    })
}

type Fields<'a> = BTreeMap<u16, &'a [u8]>;

/// The programs with the 14 bytes after each name; the first of them is the execution type.
fn cpu_rows(data: &[u8]) -> Result<Vec<(String, [u8; 14])>, String> {
    let mut records = cpu_records(data)?;
    let mut rows = None;
    while let Some((key, mut b)) = next_cpu_record(&mut records)? {
        if key != 0x3700 {
            continue;
        }
        if rows.is_some() {
            return Err("duplicate CPU program table".into());
        }
        let mut programs = vec![];
        let mut names = HashSet::new();
        for _ in 0..u16le(&mut b)? {
            let size = usize::from(u16le(&mut b)?);
            let chars = usize::from(u16le(&mut b)?);
            if size != chars + 9 {
                return Err("invalid CPU program name length".into());
            }
            let name = utf16(take(&mut b, chars * 2)?)?
                .trim_end_matches('\0')
                .to_owned();
            if name.is_empty() || !names.insert(name.clone()) {
                return Err("empty or duplicate CPU program name".into());
            }
            programs.push((name, take(&mut b, 14)?.try_into().unwrap()));
        }
        if !b.is_empty() && b != [255; 2] {
            return Err("unexpected CPU program table trailer".into());
        }
        rows = Some(programs);
    }
    rows.ok_or_else(|| "missing CPU program table".into())
}

/// The triggers of the event execution type programs, by the position of the program from 1.
fn cpu_events(data: &[u8]) -> Result<BTreeMap<u16, &[u8]>, String> {
    let mut records = cpu_records(data)?;
    let mut events = None;
    while let Some((key, mut b)) = next_cpu_record(&mut records)? {
        if key != 0x3701 {
            continue;
        }
        let mut rows = BTreeMap::new();
        for _ in 0..u32le(&mut b)? {
            let words = usize::from(u16le(&mut b)?);
            let position = u16le(&mut b)?;
            let size = (words * 2).checked_sub(4).ok_or("invalid CPU event length")?;
            if rows.insert(position, take(&mut b, size)?).is_some() {
                return Err("duplicate CPU event program".into());
            }
        }
        if !b.is_empty() && b != [255; 2] || events.replace(rows).is_some() {
            return Err("unexpected or duplicate CPU event table".into());
        }
    }
    Ok(events.unwrap_or_default())
}

fn table_rows(record: &[u8]) -> Result<Vec<(String, u16)>, String> {
    table_fields(record)?
        .into_iter()
        .map(|fields| {
            let name = utf16(fields.get(&1).ok_or("missing item 3601 name")?)?
                .trim_end_matches('\0')
                .to_owned();
            Ok((name, short(&fields, 2)?))
        })
        .collect()
}

fn short(fields: &Fields, field: u16) -> Result<u16, String> {
    fields
        .get(&field)
        .and_then(|own| <[u8; 2]>::try_from(*own).ok())
        .map(u16::from_le_bytes)
        .ok_or_else(|| format!("missing or invalid item 3601 field {field}"))
}

/// The fields of each program, in the order of the programs.
fn table_fields(record: &[u8]) -> Result<Vec<Fields<'_>>, String> {
    if record.len() < 80 {
        return Err("truncated item 3601".into());
    }
    let mut b = &record[8..record.len() - 56];
    if [u32le(&mut b)?, u32le(&mut b)?, u32le(&mut b)?] != [1, 1, 4] {
        return Err("unsupported item 3601 header".into());
    }
    let count = u32le(&mut b)? as usize;
    let mut rows = BTreeMap::new();
    while !b.is_empty() {
        if u32le(&mut b)? == 0 {
            return Err("invalid item 3601 marker".into());
        }
        let row = u16le(&mut b)?;
        let field = u16le(&mut b)?;
        let size = u32le(&mut b)? as usize;
        let fields = rows.entry(row).or_insert_with(BTreeMap::new);
        if fields.insert(field, take(&mut b, size)?).is_some() {
            return Err("duplicate item 3601 field".into());
        }
    }
    if rows.len() != count {
        return Err("item 3601 program count mismatch".into());
    }
    let mut settings = vec![];
    for (i, (index, fields)) in rows.into_iter().enumerate() {
        if i != usize::from(index) {
            return Err("missing item 3601 program".into());
        }
        settings.push(fields);
    }
    Ok(settings)
}
pub(crate) fn find_item<T>(
    archive: &Archive,
    item: u32,
    decode: impl Fn(&[u8]) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let mut table = None;
    for name in archive
        .names()
        .filter(|n| n.to_ascii_lowercase().ends_with(".w3pa"))
    {
        let data = archive.read(name)?;
        let mut b = data.as_slice();
        while !b.is_empty() {
            let mut h = b;
            let size = u32le(&mut h)? as usize;
            let key = u32le(&mut h)?;
            if size < 8 {
                return Err(format!("{name}: invalid parameter size"));
            }
            let record = take(&mut b, size)?;
            if key == item {
                if table.is_some() {
                    return Err(format!("duplicate item {item}"));
                }
                table = Some(decode(record)?);
            }
        }
    }
    Ok(table)
}

pub(crate) fn settings(archive: &Archive) -> Result<Vec<(String, u16)>, String> {
    let cpu: Vec<_> = cpu_rows(&archive.read("CPU.PRM")?)?
        .into_iter()
        .map(|(name, data)| (name, u16::from(data[0])))
        .collect();
    let table = find_item(archive, 3601, table_rows)?;
    if table.as_ref() != Some(&cpu) {
        return Err("CPU.PRM 3700h and W3PA item 3601 disagree".into());
    }
    Ok(cpu)
}

/// When the fixed scan (4) or event (5) execution type program at `index` runs. Item 3601 says it
/// with units and device names, and CPU.PRM, which goes to the CPU, has to say the same.
pub(crate) fn trigger(archive: &Archive, index: usize) -> Result<Trigger, String> {
    let data = archive.read("CPU.PRM")?;
    let (name, cpu) = cpu_rows(&data)?.into_iter().nth(index).ok_or("missing CPU program")?;
    let events = cpu_events(&data)?;
    let event = u16::try_from(index + 1).ok().and_then(|position| events.get(&position).copied());
    find_item(archive, 3601, |record| {
        let rows = table_fields(record)?;
        let fields = rows.get(index).ok_or("missing item 3601 program")?;
        decode_trigger(fields, &cpu, event)
    })
    .and_then(|own| own.ok_or_else(|| "missing item 3601".into()))
    .map_err(|error| format!("{name}: {error}"))
}

/// All that both stores hold about when the program `name` runs, read or not.
pub(crate) fn raw_trigger(archive: &Archive, name: &str) -> Result<Vec<Vec<u8>>, String> {
    let data = archive.read("CPU.PRM")?;
    let rows = cpu_rows(&data)?;
    let index = rows.iter().position(|own| own.0 == name).ok_or("missing CPU program")?;
    let mut raw = vec![rows[index].1.to_vec()];
    let position = u16::try_from(index + 1).map_err(|error| error.to_string())?;
    raw.extend(cpu_events(&data)?.get(&position).map(|own| own.to_vec()));
    let fields = find_item(archive, 3601, |record| {
        let rows = table_fields(record)?;
        let own = rows.get(index).ok_or("missing item 3601 program")?;
        Ok(own.iter().map(|(field, own)| [&field.to_le_bytes(), *own].concat()).collect::<Vec<_>>())
    })?;
    raw.extend(fields.ok_or("missing item 3601")?);
    Ok(raw)
}

fn decode_trigger(fields: &Fields, cpu: &[u8; 14], event: Option<&[u8]>) -> Result<Trigger, String> {
    let differs = || "CPU.PRM と W3PA 3601 で、周期か起動の条件が一致しません".to_owned();
    match short(fields, 2)? {
        4 => {
            let ms = time(fields, 8, 9, 5)?;
            // The unit of ms counts tenths here.
            let own = cpu_time(&cpu[4..8], 5, 10.0);
            if own != Some(ms) || cpu[1..4] != [0; 3] || cpu[8..] != [0; 6] {
                return Err(differs());
            }
            Ok(Trigger::FixedScan { ms })
        }
        5 => {
            if [512, 1536].iter().any(|field| fields.get(field).is_none_or(|own| *own != [0])) {
                return Err("「出力とタイマの現在値をクリアする」設定のイベントは未対応です".into());
            }
            let kind = short(fields, 256)?;
            let Some(mut event) = event.filter(|_| cpu[1..] == EVENT) else {
                return Err(differs());
            };
            if u32le(&mut event)? != u32::from(kind) {
                return Err(differs());
            }
            match kind {
                1 => {
                    let text = utf16(fields.get(&768).ok_or("missing item 3601 field 768")?)?;
                    let text = text.trim_end_matches('\0');
                    let trigger = ProgramSetting::Event(EventTrigger::BitOn(text.to_owned())).trigger();
                    if let Ok(Trigger::BitOn { device, bit }) = &trigger {
                        let (area, number) = crate::device::parse(device)
                            .map(|own| (own.area, own.address))
                            .unzip();
                        // The device code, the number, zeros, and 4 with the bit of a word device.
                        let (part, last) = bit.map_or((0, 0), |bit| (4, u32::from(bit)));
                        let code = u16le(&mut event)?;
                        match AREAS.iter().find(|own| own.0 == code || Some(own.1) == area) {
                            Some(own) if (own.0, Some(own.1)) == (code, area) => {}
                            Some(_) => return Err(differs()),
                            None => {
                                return Err(format!(
                                    "起動の条件 {text} は未対応です（{} で起動する設定は、CPU.PRM と W3PA 3601 が一致するかを確かめられません）",
                                    area.unwrap_or(device)
                                ));
                            }
                        }
                        let own = (u32le(&mut event)?, u32le(&mut event)?, u16le(&mut event)?, u32le(&mut event)?);
                        if (Some(own.0), own.1, own.2, own.3) != (number, 0, part, last) || !event.is_empty() {
                            return Err(differs());
                        }
                    }
                    trigger
                }
                3 => {
                    let ms = time(fields, 1024, 1280, 6)?;
                    if cpu_time(event, 6, 1.0) != Some(ms) {
                        return Err(differs());
                    }
                    Ok(Trigger::Elapsed { ms })
                }
                _ => Err(format!("起動の条件の種類 {kind} は未対応です（割込みの発生で起動するイベントなど）")),
            }
        }
        kind => Err(format!("unsupported CPU execution type {kind}")),
    }
}

/// What GX Works3 stores for a trigger: the reverse of `decode_trigger`.
pub(crate) struct StoredTrigger {
    cpu: [u8; 14],
    event: Option<Vec<u8>>,
    fields: BTreeMap<u16, Vec<u8>>,
}

pub(crate) fn encode_trigger(trigger: &Trigger) -> Result<StoredTrigger, String> {
    let mut cpu = [0; 14];
    // The fields of the triggers that are not in use hold these.
    let mut fields = BTreeMap::from([
        (8, vec![0; 8]),
        (9, vec![5, 0]),
        (256, vec![1, 0]),
        (768, vec![0; 2]),
        (1024, vec![0; 8]),
        (1280, vec![6, 0]),
    ]);
    // The unit s is kept wherever it can be, as in the settings that are read.
    let time = |ms: f64, code: u16, per_ms: f64| {
        let (number, unit, count) =
            if ms % 1000.0 == 0.0 { (ms / 1000.0, 9, ms / 1000.0) } else { (ms, code, ms * per_ms) };
        let raw = u32::from(unit) << 28 | count as u32;
        (number.to_le_bytes().to_vec(), unit.to_le_bytes().to_vec(), raw.to_le_bytes())
    };
    let event = match trigger {
        Trigger::FixedScan { ms } => {
            let (number, unit, raw) = time(*ms, 5, 10.0);
            fields.extend([(8, number), (9, unit)]);
            cpu[0] = 4;
            cpu[4..8].copy_from_slice(&raw);
            None
        }
        Trigger::BitOn { device, bit } => {
            let own = crate::device::parse(device).ok_or("起動の条件のデバイスが不正です")?;
            let code = AREAS.iter().find(|area| area.1 == own.area).map(|area| area.0).ok_or_else(|| {
                format!("起動の条件 {device} の書込みは未対応です。GX Works3の画面で設定してください")
            })?;
            let text = bit.map_or_else(|| own.name(), |bit| format!("{}.{bit:X}", own.name()));
            fields.insert(768, text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect());
            let (part, last) = bit.map_or((0_u16, 0), |bit| (4, u32::from(bit)));
            let mut event = 1_u32.to_le_bytes().to_vec();
            event.extend(code.to_le_bytes());
            event.extend(own.address.to_le_bytes());
            event.extend([0; 4]);
            event.extend(part.to_le_bytes());
            event.extend(last.to_le_bytes());
            Some(event)
        }
        Trigger::Elapsed { ms } => {
            let (number, unit, raw) = time(*ms, 6, 1.0);
            fields.extend([(256, vec![3, 0]), (1024, number), (1280, unit)]);
            Some([3_u32.to_le_bytes(), raw].concat())
        }
    };
    if event.is_some() {
        cpu[0] = 5;
        cpu[1..].copy_from_slice(&EVENT);
    }
    Ok(StoredTrigger { cpu, event, fields })
}

/// Records 3700h and 3701h of `cpu` and the item 3601 of `archive` with other triggers for the
/// programs at these positions. Their execution types have to be the same as before.
pub(crate) fn with_triggers(
    archive: &Archive,
    cpu: &[u8],
    triggers: &BTreeMap<usize, StoredTrigger>,
) -> Result<([Vec<u8>; 2], Vec<u8>), String> {
    let mut programs = None;
    let mut records = cpu_records(cpu)?;
    while let Some((key, value)) = next_cpu_record(&mut records)? {
        if key == 0x3700 {
            programs = Some(value.to_vec());
        }
    }
    let mut programs = programs.ok_or("missing CPU program table")?;
    let mut events: BTreeMap<_, _> =
        cpu_events(cpu)?.into_iter().map(|(position, own)| (position, own.to_vec())).collect();
    let mut at = 2;
    for (index, (name, own)) in cpu_rows(cpu)?.into_iter().enumerate() {
        // Two lengths, then the name with its terminator, then the 14 bytes.
        at += 4 + 2 * (name.encode_utf16().count() + 1);
        let row = programs.get_mut(at..at + 14).filter(|row| **row == own).ok_or("CPU program table")?;
        at += 14;
        let Some(new) = triggers.get(&index) else { continue };
        let position = u16::try_from(index + 1).map_err(|error| error.to_string())?;
        if new.cpu[0] != own[0] || new.event.is_some() != events.contains_key(&position) {
            return Err(format!("{name}: 実行タイプの種別を変える書込みは未対応です"));
        }
        row.copy_from_slice(&new.cpu);
        if let Some(event) = &new.event {
            events.insert(position, event.clone());
        }
    }
    let mut rows = Vec::new();
    if !events.is_empty() {
        rows.extend((events.len() as u32).to_le_bytes());
    }
    for (position, event) in &events {
        rows.extend((((event.len() + 4) / 2) as u16).to_le_bytes());
        rows.extend(position.to_le_bytes());
        rows.extend_from_slice(event);
    }
    if !rows.len().is_multiple_of(4) {
        rows.extend([255; 2]);
    }
    let item = find_item(archive, 3601, |record| with_fields(record, triggers))?.ok_or("missing item 3601")?;
    Ok(([programs, rows], item))
}

/// Item 3601 with other values for the fields that say when a program runs.
fn with_fields(record: &[u8], triggers: &BTreeMap<usize, StoredTrigger>) -> Result<Vec<u8>, String> {
    let found = table_fields(record)?;
    for (index, new) in triggers {
        let own = found.get(*index).ok_or("missing item 3601 program")?;
        if new.fields.keys().any(|field| !own.contains_key(field)) {
            return Err("W3PA項目 3601 の形式が未対応です".into());
        }
    }
    let (body, trailer) = record.split_at(record.len() - 56);
    let mut output = body[..24].to_vec();
    let mut b = &body[24..];
    while !b.is_empty() {
        let head = take(&mut b, 8)?;
        let size = u32le(&mut b)? as usize;
        let own = take(&mut b, size)?;
        let (row, field) = (u16::from_le_bytes([head[4], head[5]]), u16::from_le_bytes([head[6], head[7]]));
        let new = triggers.get(&usize::from(row)).and_then(|new| new.fields.get(&field));
        let value = new.map_or(own, Vec::as_slice);
        output.extend_from_slice(head);
        output.extend((value.len() as u32).to_le_bytes());
        output.extend_from_slice(value);
    }
    output.extend_from_slice(trailer);
    let size = output.len() as u32;
    output[..4].copy_from_slice(&size.to_le_bytes());
    Ok(output)
}

/// The codes of devices in CPU.PRM, as far as saved projects show them.
pub(crate) const AREAS: [(u16, &str); 7] =
    [(1, "M"), (2, "SM"), (0x14, "B"), (0x20, "D"), (0x28, "ZR"), (0x30, "W"), (0x31, "SW")];

/// Of an event program after its execution type: the unit without an interval.
const EVENT: [u8; 13] = [0, 0, 0, 0, 0, 0, 0x50, 0, 0, 0, 0, 0, 0];

/// A time of item 3601 in ms. `ms` is the code of the unit ms; 9 is s.
fn time(fields: &Fields, value: u16, unit: u16, ms: u16) -> Result<f64, String> {
    let number = fields
        .get(&value)
        .and_then(|own| <[u8; 8]>::try_from(*own).ok())
        .map(f64::from_le_bytes)
        .ok_or_else(|| format!("missing or invalid item 3601 field {value}"))?;
    match short(fields, unit)? {
        9 => Ok(number * 1000.0),
        own if own == ms => Ok(number),
        own => Err(format!("unsupported time unit {own} in item 3601")),
    }
}

/// A time of CPU.PRM in ms: the unit in the top four bits, and below them the count.
fn cpu_time(mut data: &[u8], ms: u32, per_ms: f64) -> Option<f64> {
    let raw = u32le(&mut data).ok().filter(|_| data.is_empty())?;
    let count = f64::from(raw & 0x0fff_ffff);
    match raw >> 28 {
        9 => Some(count * 1000.0),
        own if own == ms => Some(count / per_ms),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Archive {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/iec-periodic.gx3");
        Archive::open(&path).unwrap()
    }

    /// The trigger of the program `name` of the sample, after a change to its fields, its row and its event.
    fn changed(name: &str, change: impl Fn(&mut BTreeMap<u16, Vec<u8>>, &mut [u8; 14], &mut Vec<u8>)) -> Result<Trigger, String> {
        let archive = sample();
        let data = archive.read("CPU.PRM").unwrap();
        let rows = cpu_rows(&data).unwrap();
        let index = rows.iter().position(|(own, _)| own == name).unwrap();
        let events = cpu_events(&data).unwrap();
        let event = events.get(&(index as u16 + 1)).map_or_else(Vec::new, |own| own.to_vec());
        find_item(&archive, 3601, |record| {
            let mut fields: BTreeMap<_, _> = table_fields(record)?[index]
                .iter()
                .map(|(field, own)| (*field, own.to_vec()))
                .collect();
            let (mut cpu, mut event) = (rows[index].1, event.clone());
            change(&mut fields, &mut cpu, &mut event);
            let fields = fields.iter().map(|(field, own)| (*field, own.as_slice())).collect();
            Ok(decode_trigger(&fields, &cpu, (!event.is_empty()).then_some(event.as_slice())))
        })
        .unwrap()
        .unwrap()
    }

    #[test]
    fn reads_the_intervals_and_the_triggers_that_gx_works3_saved() {
        let archive = sample();
        let bit = |device: &str, bit| Trigger::BitOn { device: device.into(), bit };
        let expected = BTreeMap::from([
            ("FAST", Trigger::FixedScan { ms: 50.0 }),
            ("SLOW", Trigger::FixedScan { ms: 500.0 }),
            ("ON_M50", bit("M50", None)),
            ("ON_WORD", bit("D10", Some(3))),
            ("EVERY_1S", Trigger::Elapsed { ms: 1000.0 }),
        ]);
        let mut read = 0;
        for (index, (name, kind)) in settings(&archive).unwrap().iter().enumerate() {
            match expected.get(name.as_str()) {
                Some(own) => assert_eq!(&trigger(&archive, index).unwrap(), own, "{name}"),
                None => assert_eq!(*kind, 1, "{name}"),
            }
            read += usize::from(*kind != 1);
        }
        assert_eq!(read, expected.len());
    }

    #[test]
    fn stops_where_the_two_copies_of_a_trigger_differ() {
        for (name, at) in [("ON_M50", 4), ("ON_M50", 8), ("ON_WORD", 14), ("ON_WORD", 16), ("EVERY_1S", 4)] {
            let error = changed(name, |_, _, event| event[at] ^= 1).unwrap_err();
            assert!(error.contains("一致しません"), "{name} {at}: {error}");
        }
        for (name, at) in [("FAST", 4), ("FAST", 7), ("SLOW", 13), ("ON_M50", 4)] {
            let error = changed(name, |_, cpu, _| cpu[at] ^= 1).unwrap_err();
            assert!(error.contains("一致しません"), "{name} {at}: {error}");
        }
        // Another device of the same number. CPU.PRM still says M.
        for device in ["L50", "X32", "SM50"] {
            let error = changed("ON_M50", |fields, _, _| {
                fields.insert(768, device.encode_utf16().flat_map(u16::to_le_bytes).collect());
            });
            assert!(error.unwrap_err().contains("一致しません"), "{device}");
        }
        // A code that is not known, for a device whose code is.
        let error = changed("ON_M50", |_, _, event| event[4..6].copy_from_slice(&[0xff; 2])).unwrap_err();
        assert!(error.contains("一致しません"), "{error}");
        let error = changed("ON_M50", |_, _, event| event.clear()).unwrap_err();
        assert!(error.contains("一致しません"), "{error}");
        let error = changed("FAST", |fields, _, _| {
            fields.insert(8, 60f64.to_le_bytes().to_vec());
        });
        assert!(error.unwrap_err().contains("一致しません"));
    }

    #[test]
    fn stops_at_triggers_that_are_not_supported() {
        let error = changed("ON_M50", |fields, _, _| {
            fields.insert(512, vec![1]);
        });
        assert!(error.unwrap_err().contains("クリアする"));
        // Neither the device nor the code is known, so nothing shows whether they are the same.
        for code in [[3, 0], [0xff, 0xff]] {
            let error = changed("ON_M50", |fields, _, event| {
                fields.insert(768, "L50".encode_utf16().flat_map(u16::to_le_bytes).collect());
                event[4..6].copy_from_slice(&code);
            });
            assert!(error.unwrap_err().contains("起動の条件 L50 は未対応"), "{code:?}");
        }
        let error = changed("ON_M50", |fields, _, event| {
            fields.insert(256, vec![2, 0]);
            event[0] = 2;
        });
        assert!(error.unwrap_err().contains("起動の条件の種類 2 は未対応"));
        let error = changed("FAST", |fields, _, _| {
            fields.insert(9, vec![7, 0]);
        });
        assert!(error.unwrap_err().contains("unsupported time unit 7"));
        // An interval of 1 s, as GX Works3 saves the default.
        let second = changed("FAST", |fields, cpu, _| {
            fields.insert(8, 1f64.to_le_bytes().to_vec());
            fields.insert(9, vec![9, 0]);
            cpu[4..8].copy_from_slice(&[1, 0, 0, 0x90]);
        });
        assert_eq!(second.unwrap(), Trigger::FixedScan { ms: 1000.0 });
    }
}
