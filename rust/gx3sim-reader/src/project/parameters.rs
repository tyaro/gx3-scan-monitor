//! Scan order in CPU.PRM record 3700h, checked against independent W3PA item 3601.
use crate::archive::Archive;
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
    file_name: String,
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

fn cpu_rows(data: &[u8]) -> Result<Vec<(String, u16)>, String> {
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
            programs.push((name, u16::from(take(&mut b, 14)?[0])));
        }
        if !b.is_empty() && b != [255; 2] {
            return Err("unexpected CPU program table trailer".into());
        }
        rows = Some(programs);
    }
    rows.ok_or_else(|| "missing CPU program table".into())
}
fn table_rows(record: &[u8]) -> Result<Vec<(String, u16)>, String> {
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
        let name = utf16(fields.get(&1).ok_or("missing item 3601 name")?)?
            .trim_end_matches('\0')
            .to_owned();
        let kind = u16::from_le_bytes(
            (*fields.get(&2).ok_or("missing item 3601 execution type")?)
                .try_into()
                .map_err(|_| "invalid item 3601 execution type")?,
        );
        settings.push((name, kind));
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
    let cpu = cpu_rows(&archive.read("CPU.PRM")?)?;
    let table = find_item(archive, 3601, table_rows)?;
    if table.as_ref() != Some(&cpu) {
        return Err("CPU.PRM 3700h and W3PA item 3601 disagree".into());
    }
    Ok(cpu)
}
