//! Read and write the CPU parameters whose location is known in both stores:
//! CPU.PRM (sent to the PLC) and the W3PA items (shown by GX Works3).
//!
//! CPU.PRM record 3409h follows the memory and device settings one to one and is
//! also embedded in converted programs. How GX Works3 derives it is unknown, so it
//! is left as it was: a written project always needs a full conversion.
use crate::archive::Archive;
use crate::project::parameters::{cpu_records, next_cpu_record, take, u16le, u32le, utf16};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const K: u32 = 1024;
const MEMORY: u16 = 0x3400;
const DEVICES: u16 = 0x3401;
const LATCH: u16 = 0x3407;
const FILE_REGISTER: u16 = 0x3300;
const USE_COMMON_FILE: u16 = 2;
/// (device, area code, W3PA item) for the devices that can be written.
const WRITABLE: [(&str, u16, u32); 4] =
    [("M", 0x01, 2002), ("B", 0x14, 2009), ("D", 0x20, 2011), ("W", 0x30, 2012)];
const MEMORY_ITEMS: [u32; 4] = [1002, 1003, 1004, 1006];
const TRAILER: usize = 56;

type CpuRecords = BTreeMap<u16, Vec<u8>>;
type W3paItems = BTreeMap<u32, Vec<u8>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CpuSettings {
    pub device_points: BTreeMap<String, u32>,
    pub memory_words: MemoryWords,
    /// Capacity left over from the CPU total after the four areas.
    pub unassigned_words: u32,
    pub file_register: Option<FileRegister>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryWords {
    pub device: u32,
    pub label: u32,
    pub latch_label: u32,
    pub file_storage: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRegister {
    pub file_name: String,
    pub words: u32,
}

/// Settings to change. Everything left out stays byte for byte as it was.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CpuSettingsRequest {
    #[serde(default)]
    pub device_points: BTreeMap<String, u32>,
    pub memory_words: Option<MemoryWords>,
    pub file_register: Option<FileRegister>,
}

#[derive(Debug, Serialize)]
pub struct CpuSettingsReport {
    pub state: &'static str,
    pub source_sha256: String,
    pub output_sha256: String,
    pub changed_records: Vec<String>,
    pub before: CpuSettings,
    pub after: CpuSettings,
}

pub fn read(project: &Path) -> Result<CpuSettings> {
    Ok(Stored::load(&Archive::open(project)?)?.settings)
}

pub fn write(
    project: &Path,
    request: &CpuSettingsRequest,
) -> Result<(Vec<u8>, CpuSettingsReport)> {
    write_archive(&Archive::open(project)?, request)
}

fn write_archive(
    archive: &Archive,
    request: &CpuSettingsRequest,
) -> Result<(Vec<u8>, CpuSettingsReport)> {
    let stored = Stored::load(archive)?;
    let after = stored.plan(request)?;
    if after == stored.settings {
        return Err("指定した設定は、元のGX3と同じです".into());
    }
    let (records, items) = stored.changes(&after)?;
    let mut members = BTreeMap::new();
    members.insert("CPU.PRM".to_owned(), replace_records(&stored.cpu, &records)?);
    let mut left: BTreeSet<_> = items.keys().copied().collect();
    for (name, data) in w3pa_members(archive)? {
        let mut output = Vec::with_capacity(data.len());
        let mut changed = false;
        for (item, record) in w3pa_records(&data).map_err(|err| format!("{name}: {err}"))? {
            match items.get(&item) {
                Some(value) => {
                    output.extend_from_slice(value);
                    changed |= value != record;
                    left.remove(&item);
                }
                None => output.extend_from_slice(record),
            }
        }
        if changed {
            members.insert(name, output);
        }
    }
    if let Some(item) = left.first() {
        return Err(format!("W3PA項目 {item} がありません"));
    }
    let bytes = archive.replace_sheet_members(&members)?;
    let generated = Archive::from_bytes(bytes.clone())?;
    if archive.names().ne(generated.names()) {
        return Err("出力GX3のメンバーが一致しません".into());
    }
    for member in generated.members().iter().filter(|member| !member.is_dir) {
        let expected = match members.get(&member.name) {
            Some(data) => data.clone(),
            None => archive.read(&member.name)?,
        };
        if generated.read(&member.name)? != expected {
            return Err(format!("出力GX3の読戻し内容が一致しません: {}", member.name));
        }
    }
    let read_back = Stored::load(&generated)?.settings;
    if read_back != after {
        return Err("出力GX3から読み戻した設定が、指定と一致しません".into());
    }
    let changed_records = records
        .keys()
        .map(|key| format!("CPU.PRM/0x{key:04X}"))
        .chain(items.keys().map(|item| format!("W3PA/{item}")))
        .collect();
    let report = CpuSettingsReport {
        state: "awaiting_gx_works3_conversion",
        source_sha256: archive.sha256().into(),
        output_sha256: generated.sha256().into(),
        changed_records,
        before: stored.settings,
        after: read_back,
    };
    Ok((bytes, report))
}

struct DeviceRow {
    code: u16,
    in_k: bool,
    count: u32,
}

impl DeviceRow {
    fn points(&self) -> Result<u32> {
        let unit = if self.in_k { K } else { 1 };
        self.count.checked_mul(unit).ok_or_else(|| "デバイス点数が範囲外です".into())
    }
}

struct Stored {
    cpu: Vec<u8>,
    settings: CpuSettings,
    total_words: u32,
    devices: Vec<DeviceRow>,
    latches: Vec<(u16, u32, u32)>,
}

impl Stored {
    fn load(archive: &Archive) -> Result<Self> {
        let cpu = archive.read("CPU.PRM")?;
        let mut records = BTreeMap::new();
        let mut rest = cpu_records(&cpu)?;
        while let Some((key, value)) = next_cpu_record(&mut rest)? {
            if records.insert(key, value).is_some() {
                return Err(format!("CPU.PRMのレコード0x{key:04X}が重複しています"));
            }
        }
        let record = |key: u16| {
            records.get(&key).copied().ok_or_else(|| format!("CPU.PRMにレコード0x{key:04X}がありません"))
        };

        let mut data = record(MEMORY)?;
        let mut areas = [0; 5];
        let count = u32le(&mut data)?;
        for area in &mut areas {
            *area = u32le(&mut data)?;
        }
        if count != 5 || !data.is_empty() {
            return Err("CPU.PRM 0x3400のメモリ配分の形式が未対応です".into());
        }
        let [device, label, latch_label, unassigned_words, file_storage] = areas;
        let total_words = areas
            .iter()
            .try_fold(0_u32, |sum, area| sum.checked_add(*area))
            .ok_or("CPU.PRM 0x3400のメモリ容量が範囲外です")?;

        let mut data = record(DEVICES)?;
        let count = u32le(&mut data)?;
        let mut devices = Vec::new();
        for _ in 0..count {
            let code = u16le(&mut data)?;
            let unit = u16le(&mut data)?;
            let row = DeviceRow { code, in_k: unit == 1, count: u32le(&mut data)? };
            if unit > 1 || devices.iter().any(|other: &DeviceRow| other.code == code) {
                return Err("CPU.PRM 0x3401のデバイス点数の形式が未対応です".into());
            }
            devices.push(row);
        }
        if !data.is_empty() {
            return Err("CPU.PRM 0x3401のデバイス点数の形式が未対応です".into());
        }

        let mut latches = Vec::new();
        if let Some(mut data) = records.get(&LATCH).copied() {
            for _ in 0..u32le(&mut data)? {
                let code = u16le(&mut data)?;
                u16le(&mut data)?;
                let count = u32le(&mut data)?;
                latches.push((code, count, u32le(&mut data)?));
            }
            if !data.is_empty() {
                return Err("CPU.PRM 0x3407のラッチ範囲の形式が未対応です".into());
            }
        }

        let file_register = file_register(record(FILE_REGISTER)?)?;
        let mut device_points = BTreeMap::new();
        for (name, code, _) in WRITABLE {
            let row = devices.iter().find(|row| row.code == code);
            device_points.insert(name.to_owned(), row.map_or(Ok(0), DeviceRow::points)?);
        }
        let settings = CpuSettings {
            device_points,
            memory_words: MemoryWords { device, label, latch_label, file_storage },
            unassigned_words,
            file_register,
        };
        let stored = Self { cpu: cpu.clone(), settings, total_words, devices, latches };
        stored.check_w3pa(archive)?;
        Ok(stored)
    }

    /// Both stores must say the same, or it is unclear which one is right.
    fn check_w3pa(&self, archive: &Archive) -> Result<()> {
        let expected = self.items(&self.settings)?;
        let mut found = BTreeSet::new();
        for (name, data) in w3pa_members(archive)? {
            for (item, record) in w3pa_records(&data).map_err(|err| format!("{name}: {err}"))? {
                let Some(value) = expected.get(&item) else { continue };
                if !found.insert(item) {
                    return Err(format!("W3PA項目 {item} が重複しています"));
                }
                if value != record {
                    return Err(format!("CPU.PRMとW3PA項目 {item} の設定が一致しません"));
                }
            }
        }
        match expected.keys().find(|item| !found.contains(item)) {
            Some(item) => Err(format!("W3PA項目 {item} がありません")),
            None => Ok(()),
        }
    }

    fn plan(&self, request: &CpuSettingsRequest) -> Result<CpuSettings> {
        let mut after = self.settings.clone();
        if let Some(memory) = request.memory_words {
            let areas = [memory.device, memory.label, memory.latch_label, memory.file_storage];
            if areas.iter().any(|words| words % K != 0) {
                return Err("メモリ配分は1024ワード単位で指定してください".into());
            }
            let used: u64 = areas.iter().map(|words| u64::from(*words)).sum();
            after.unassigned_words = u64::from(self.total_words)
                .checked_sub(used)
                .and_then(|words| u32::try_from(words).ok())
                .ok_or_else(|| {
                    format!("メモリ配分の合計 {used} ワードが、このGX3の容量 {} ワードを超えます", self.total_words)
                })?;
            after.memory_words = memory;
        }
        for (name, points) in &request.device_points {
            let Some((_, code, _)) = WRITABLE.iter().find(|(device, ..)| device == name) else {
                return Err(format!("デバイス {name} の点数の書込みは未対応です。GX Works3の画面で設定してください"));
            };
            if *points == 0 || points % K != 0 {
                return Err(format!("{name}の点数は、1024点単位で1024点以上を指定してください"));
            }
            if !self.devices.iter().any(|row| row.code == *code && row.in_k) {
                return Err(format!("元のGX3の{name}の点数の形式が未対応です"));
            }
            if let Some((_, count, start)) = self.latches.iter().find(|(latched, count, start)| {
                latched == code && u64::from(*start) + u64::from(*count) > u64::from(*points)
            }) {
                return Err(format!("{name}の点数 {points} が、ラッチ範囲（先頭 {start}、{count} 点）に足りません"));
            }
            after.device_points.insert(name.clone(), *points);
        }
        if let Some(register) = &request.file_register {
            let name = &register.file_name;
            if name.is_empty()
                || name.encode_utf16().count() > 60
                || name.chars().any(|c| c.is_control() || r#"\/:*?"<>|.,;"#.contains(c))
                || name.trim() != name
            {
                return Err("ファイルレジスタのファイル名が不正です（拡張子は付けません）".into());
            }
            if register.words == 0
                || register.words % K != 0
                || register.words / K > u32::from(u16::MAX)
            {
                return Err("ファイルレジスタの容量は1024ワード単位で指定してください".into());
            }
            after.file_register = Some(register.clone());
        }
        let needed = self.minimum_device_words(&after.device_points)?;
        if needed > u64::from(after.memory_words.device) {
            return Err(format!(
                "デバイス点数には少なくとも {needed} ワードが要り、デバイスエリア {} ワードを超えます",
                after.memory_words.device
            ));
        }
        if let Some(register) = &after.file_register {
            if register.words > after.memory_words.file_storage {
                return Err(format!(
                    "ファイルレジスタ {} ワードが、ファイル格納エリア {} ワードを超えます",
                    register.words, after.memory_words.file_storage
                ));
            }
        }
        Ok(after)
    }

    /// A lower bound: only bit and word devices are counted. GX Works3 checks the exact total.
    fn minimum_device_words(&self, points: &BTreeMap<String, u32>) -> Result<u64> {
        let mut words = 0;
        for row in &self.devices {
            let points = match WRITABLE.iter().find(|(_, code, _)| *code == row.code) {
                Some((name, ..)) => points[*name],
                None => row.points()?,
            };
            words += match row.code {
                0x01..=0x15 => u64::from(points).div_ceil(16),
                0x20 | 0x30 | 0x31 => u64::from(points),
                _ => 0,
            };
        }
        Ok(words)
    }

    /// CPU.PRM payloads and whole W3PA records that differ from the stored settings.
    fn changes(&self, after: &CpuSettings) -> Result<(CpuRecords, W3paItems)> {
        let mut records = BTreeMap::new();
        if after.memory_words != self.settings.memory_words {
            let memory = after.memory_words;
            let areas = [
                5, memory.device, memory.label, memory.latch_label,
                after.unassigned_words, memory.file_storage,
            ];
            records.insert(MEMORY, areas.iter().flat_map(|word| word.to_le_bytes()).collect());
        }
        if after.device_points != self.settings.device_points {
            let mut data = (self.devices.len() as u32).to_le_bytes().to_vec();
            for row in &self.devices {
                let count = match WRITABLE.iter().find(|(_, code, _)| *code == row.code) {
                    Some((name, ..)) if row.in_k => after.device_points[*name] / K,
                    _ => row.count,
                };
                data.extend(row.code.to_le_bytes());
                data.extend(u16::from(row.in_k).to_le_bytes());
                data.extend(count.to_le_bytes());
            }
            records.insert(DEVICES, data);
        }
        if after.file_register != self.settings.file_register {
            let register = after.file_register.as_ref().ok_or("ファイルレジスタの設定がありません")?;
            let name: Vec<u16> = register.file_name.encode_utf16().chain([0]).collect();
            let mut data = Vec::new();
            for word in [USE_COMMON_FILE, (register.words / K) as u16, name.len() as u16]
                .into_iter()
                .chain(name)
            {
                data.extend(word.to_le_bytes());
            }
            if data.len() % 4 != 0 {
                data.extend([0xff; 2]);
            }
            records.insert(FILE_REGISTER, data);
        }
        let before = self.items(&self.settings)?;
        let items =
            self.items(after)?.into_iter().filter(|(item, value)| before[item] != *value).collect();
        Ok((records, items))
    }

    fn items(&self, settings: &CpuSettings) -> Result<W3paItems> {
        let mut items = BTreeMap::new();
        let memory = settings.memory_words;
        let areas = [memory.device, memory.label, memory.latch_label, memory.file_storage];
        for (item, words) in MEMORY_ITEMS.into_iter().zip(areas) {
            items.insert(item, scalar(item, &words.to_le_bytes()));
        }
        for (name, code, item) in WRITABLE {
            let points = settings.device_points[name];
            let in_k = self.devices.iter().any(|row| row.code == code && row.in_k);
            let unit = if in_k { K } else { 1 };
            let mut value = Vec::new();
            for word in [u32::from(code), 0, points / unit, unit] {
                value.extend(word.to_le_bytes());
            }
            value.push(0);
            items.insert(item, scalar(item, &value));
        }
        let (mode, words, name) = match &settings.file_register {
            Some(register) => (u32::from(USE_COMMON_FILE), register.words, register.file_name.as_str()),
            None => (0, 0, ""),
        };
        items.insert(3102, scalar(3102, &mode.to_le_bytes()));
        items.insert(3103, scalar(3103, &[u8::from(mode != 0)]));
        items.insert(3104, scalar(3104, &words.to_le_bytes()));
        items.insert(3105, text(3105, name));
        Ok(items)
    }
}

fn file_register(mut data: &[u8]) -> Result<Option<FileRegister>> {
    if data == [0, 0, 0, 0, 0, 0, 0xff, 0xff] {
        return Ok(None);
    }
    let mode = u16le(&mut data)?;
    let words = u32::from(u16le(&mut data)?) * K;
    let chars = usize::from(u16le(&mut data)?);
    let name = utf16(take(&mut data, chars * 2)?)?;
    let file_name = name
        .strip_suffix('\0')
        .filter(|name| mode == USE_COMMON_FILE && !name.is_empty() && !name.contains('\0'))
        .filter(|_| data.is_empty() || data == [0xff; 2])
        .ok_or("CPU.PRM 0x3300のファイルレジスタの設定が未対応です")?;
    Ok(Some(FileRegister { file_name: file_name.to_owned(), words }))
}

fn w3pa_members(archive: &Archive) -> Result<Vec<(String, Vec<u8>)>> {
    archive
        .names()
        .filter(|name| name.to_ascii_lowercase().ends_with(".w3pa"))
        .map(|name| Ok((name.to_owned(), archive.read(name)?)))
        .collect()
}

fn w3pa_records(mut data: &[u8]) -> Result<Vec<(u32, &[u8])>> {
    let mut records = Vec::new();
    while !data.is_empty() {
        let mut header = data;
        let size = u32le(&mut header)? as usize;
        let item = u32le(&mut header)?;
        if size < 8 {
            return Err("W3PA項目の長さが不正です".into());
        }
        records.push((item, take(&mut data, size)?));
    }
    Ok(records)
}

/// One W3PA item: header, body and the fixed trailer of four two-byte fields.
fn record(item: u32, body: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    for word in [(16 + body.len() + TRAILER) as u32, item, 1, 1] {
        data.extend(word.to_le_bytes());
    }
    data.extend_from_slice(body);
    for (index, value) in [(1_u32, 1_u16), (2, 0), (3, 0), (4, 0)] {
        for word in [u32::MAX, index, 2] {
            data.extend(word.to_le_bytes());
        }
        data.extend(value.to_le_bytes());
    }
    data
}

fn scalar(item: u32, value: &[u8]) -> Vec<u8> {
    let mut body = (value.len() as u32).to_le_bytes().to_vec();
    body.extend_from_slice(value);
    record(item, &body)
}

/// A string item: character count, then one UTF-16 row unless it is empty.
fn text(item: u32, value: &str) -> Vec<u8> {
    let units: Vec<u16> = value.encode_utf16().collect();
    let mut body = Vec::new();
    for word in [4, units.len() as u32] {
        body.extend(word.to_le_bytes());
    }
    if !units.is_empty() {
        for word in [1, 2, units.len() as u32 * 2] {
            body.extend(word.to_le_bytes());
        }
        body.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
    }
    record(item, &body)
}

fn replace_records(cpu: &[u8], changes: &CpuRecords) -> Result<Vec<u8>> {
    let mut rest = cpu_records(cpu)?;
    let mut output = cpu[..cpu.len() - rest.len()].to_vec();
    loop {
        let start = rest;
        let Some((key, _)) = next_cpu_record(&mut rest)? else {
            output.extend_from_slice(rest);
            return Ok(output);
        };
        let record = &start[..start.len() - rest.len()];
        match changes.get(&key) {
            Some(value) => {
                output.extend(((value.len() / 2 + 4) as u32).to_le_bytes());
                output.extend_from_slice(&record[4..8]);
                output.extend_from_slice(value);
            }
            None => output.extend_from_slice(record),
        }
    }
}

#[cfg(test)]
mod tests;
