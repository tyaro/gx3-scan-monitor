//! Read and write the CPU parameters whose location is known in both stores:
//! CPU.PRM (sent to the PLC) and the W3PA items (shown by GX Works3).
//!
//! CPU.PRM record 3409h follows the memory and device settings one to one and is
//! also embedded in converted programs. How GX Works3 derives it is unknown, so it is
//! left as it was. GX Works3 renews it when it saves, and copies it into the programs
//! when it converts them, so `Archive::require_converted` can tell the two apart.
//! Projects that differ only in latch ranges or the file register share one 3409h, so
//! a save without conversion cannot be told apart after changing only those.
use crate::archive::Archive;
use crate::project::parameters::{
    self, cpu_records, memory_setting_id, next_cpu_record, take, u16le, u32le, utf16,
};
use crate::Result;
use gx3sim_ir::Trigger;
pub use programs::{EventTrigger, ProgramSetting, StoredProgram};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const K: u32 = 1024;
/// (unit, unit ID, model) of the CPUs whose projects can be written.
const WRITABLE_CPUS: [(&str, &str, &str); 2] =
    [("R04", "4097", "R04CPU"), ("R08EN", "4105", "R08ENCPU")];
pub(crate) const MEMORY: u16 = 0x3400;
const DEVICES: u16 = 0x3401;
const LATCH: u16 = 0x3407;
const FILE_REGISTER: u16 = 0x3300;
const PROGRAMS: u16 = 0x3700;
const EVENTS: u16 = 0x3701;
const PROGRAM_ITEM: u32 = 3601;
const USE_COMMON_FILE: u16 = 2;
/// (device, area code, W3PA item) for the devices that can be written.
const WRITABLE: [(&str, u16, u32); 4] =
    [("M", 0x01, 2002), ("B", 0x14, 2009), ("D", 0x20, 2011), ("W", 0x30, 2012)];
/// Areas whose latch ranges can be written. ZR follows the file register instead.
const LATCHED: [&str; 3] = ["B", "D", "W"];
const ZR: u16 = 0x28;
const LATCH_ITEM: u32 = 2045;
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
    pub latch_ranges: Vec<LatchRange>,
    /// By the name of the program file.
    pub programs: BTreeMap<String, StoredProgram>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatchRange {
    pub device: String,
    pub start: u32,
    pub points: u32,
    /// Latch (1) or latch (2) of the CPU parameters.
    pub latch: u8,
}

fn check_latch_numbers(ranges: &[LatchRange]) -> Result<()> {
    if ranges.iter().any(|range| range.points == 0 || !matches!(range.latch, 1 | 2)) {
        return Err("ラッチ範囲は1点以上、ラッチの種類は1か2で指定してください".into());
    }
    Ok(())
}

/// The ranges of the settings for a trial from an IEC XML, which has no CPU parameters.
pub(crate) fn trial_latch_ranges(ranges: &[LatchRange]) -> Result<Vec<gx3sim_ir::LatchRange>> {
    // The file register is one memory: its ranges are those of ZR.
    if let Some(range) = ranges.iter().find(|range| range.device != "ZR" && !LATCHED.contains(&range.device.as_str())) {
        let hint = if range.device == "R" { "。R の範囲は ZR で書いてください" } else { "" };
        return Err(format!("{} のラッチ範囲は、IEC XMLの試走では使えません（B・D・W・ZR だけ{hint}）", range.device));
    }
    check_latch_numbers(ranges)?;
    ranges
        .iter()
        .map(|range| {
            let end = u64::from(range.start) + u64::from(range.points);
            if end > u64::from(u32::MAX) + 1 {
                return Err(format!("{} のラッチ範囲が表現できる範囲にありません", range.device));
            }
            Ok(gx3sim_ir::LatchRange { area: range.device.clone(), start: range.start, end })
        })
        .collect()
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
    /// Replaces every B, D and W range. The ZR range is kept.
    pub latch_ranges: Option<Vec<LatchRange>>,
    /// By the name of the program file. The execution type itself cannot be written.
    #[serde(default)]
    pub programs: BTreeMap<String, ProgramSetting>,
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

pub(crate) fn writable_cpu(unit: &str, unit_id: &str) -> Option<&'static str> {
    WRITABLE_CPUS
        .iter()
        .find_map(|&(name, id, model)| (name == unit && id == unit_id).then_some(model))
}

fn write_archive(
    archive: &Archive,
    request: &CpuSettingsRequest,
) -> Result<(Vec<u8>, CpuSettingsReport)> {
    // Only compared with real GX Works3 saves for these CPUs so far.
    if writable_cpu(&archive.unit, &archive.unit_id).is_none() {
        return Err(format!(
            "CPU設定の書込みはR04CPUとR08ENCPUだけで確認しています。このGX3のCPU（{}）では、GX Works3の画面で設定してください",
            archive.unit
        ));
    }
    if memory_setting_id(&archive.read("CPU.PRM")?)?.is_none() {
        return Err("CPU.PRMにレコード0x3409が無く、全変換が済んだかを後で確かめられないため、書き込めません".into());
    }
    let stored = Stored::load(archive)?;
    let after = stored.plan(request)?;
    stored.check_programs(request, &after)?;
    if after == stored.settings {
        return Err("指定した設定は、元のGX3と同じです".into());
    }
    let (mut records, mut items) = stored.changes(&after)?;
    if after.programs != stored.settings.programs {
        let (cpu, item) = stored.program_changes(archive, &after)?;
        records.extend(cpu);
        items.insert(PROGRAM_ITEM, item);
    }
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
    let bytes = Archive::from_bytes(archive.replace_sheet_members(&members)?)?.mark_unconverted()?;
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
    /// The programs in the order in which they run.
    order: Vec<String>,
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

        let mut latch_ranges = Vec::new();
        if let Some(mut data) = records.get(&LATCH).copied() {
            for _ in 0..u32le(&mut data)? {
                let code = u16le(&mut data)?;
                let latch = match u16le(&mut data)? {
                    0 => 1,
                    0x0100 => 2,
                    _ => return Err("CPU.PRM 0x3407のラッチ範囲の形式が未対応です".into()),
                };
                let points = u32le(&mut data)?;
                let start = u32le(&mut data)?;
                latch_ranges.push(LatchRange { device: latch_name(code), start, points, latch });
            }
            if !data.is_empty() {
                return Err("CPU.PRM 0x3407のラッチ範囲の形式が未対応です".into());
            }
        }
        // GX Works3 shows the ranges in the order they were entered, so keep that order.
        let stored = crate::project::parameters::find_item(archive, LATCH_ITEM, latch_rows)?
            .ok_or("W3PA項目 2045 がありません")?;
        let sorted = |ranges: &[LatchRange]| {
            let mut ranges = ranges.to_vec();
            ranges.sort_by_key(latch_key);
            ranges
        };
        if sorted(&stored) != sorted(&latch_ranges) {
            return Err("CPU.PRMとW3PA項目 2045 のラッチ範囲が一致しません".into());
        }
        let latch_ranges = stored;

        let file_register = file_register(record(FILE_REGISTER)?)?;
        let mut device_points = BTreeMap::new();
        for (name, code, _) in WRITABLE {
            let row = devices.iter().find(|row| row.code == code);
            device_points.insert(name.to_owned(), row.map_or(Ok(0), DeviceRow::points)?);
        }
        let mut order = Vec::new();
        let mut programs = BTreeMap::new();
        for (index, (name, kind)) in parameters::settings(archive)?.into_iter().enumerate() {
            let own = match kind {
                0 => StoredProgram::Standby,
                1 => StoredProgram::Scan,
                2 => StoredProgram::Initial,
                4 | 5 => match parameters::trigger(archive, index) {
                    Ok(trigger) => StoredProgram::Triggered((&trigger).into()),
                    Err(unreadable) => StoredProgram::Unreadable {
                        execution_type: if kind == 4 { "fixed_scan" } else { "event" },
                        unreadable,
                    },
                },
                _ => StoredProgram::Unreadable {
                    execution_type: "unknown",
                    unreadable: format!("実行タイプ {kind} は未対応です"),
                },
            };
            programs.insert(name.clone(), own);
            order.push(name);
        }
        let settings = CpuSettings {
            device_points,
            memory_words: MemoryWords { device, label, latch_label, file_storage },
            unassigned_words,
            file_register,
            latch_ranges,
            programs,
        };
        let stored = Self { cpu: cpu.clone(), settings, total_words, devices, order };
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
            // GX Works3 latches the whole file register as ZR with latch (2).
            let before = self.settings.file_register.as_ref().map_or(0, |old| old.words);
            let whole = LatchRange { device: "ZR".into(), start: 0, points: before, latch: 2 };
            match after.latch_ranges.iter_mut().find(|range| range.device == "ZR") {
                Some(range) if *range == whole => range.points = register.words,
                Some(range) if u64::from(range.start) + u64::from(range.points) <= u64::from(register.words) => {}
                Some(_) => return Err("ファイルレジスタの容量が、ZRのラッチ範囲に足りません".into()),
                None => after.latch_ranges.push(LatchRange { points: register.words, ..whole }),
            }
            after.file_register = Some(register.clone());
        }
        if let Some(ranges) = &request.latch_ranges {
            if let Some(range) =
                ranges.iter().find(|range| !LATCHED.contains(&range.device.as_str()))
            {
                return Err(format!("{}のラッチ範囲の書込みは未対応です。GX Works3の画面で設定してください", range.device));
            }
            check_latch_numbers(ranges)?;
            let mut written = ranges.clone();
            written.sort_by_key(latch_key);
            after.latch_ranges.retain(|range| !LATCHED.contains(&range.device.as_str()));
            written.append(&mut after.latch_ranges);
            after.latch_ranges = written;
        }
        for (name, setting) in &request.programs {
            let Some(own) = after.programs.get_mut(name) else {
                return Err(format!("{name}: programs のプログラムが、CPUパラメータのプログラム設定にありません"));
            };
            let trigger = setting.trigger().map_err(|error| format!("{name}: {error}"))?;
            *own = StoredProgram::Triggered((&trigger).into());
        }
        self.check_triggers(&after)?;
        check_latches(&after)?;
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

    /// The points of a device, where the project says them.
    fn points_of(&self, area: &str, after: &CpuSettings) -> Result<Option<u32>> {
        if let Some(points) = after.device_points.get(area) {
            return Ok(Some(*points));
        }
        match area {
            "SM" => Ok(Some(4096)),
            "ZR" => Ok(after.file_register.as_ref().map(|own| own.words)),
            _ => {
                let code = parameters::AREAS.iter().find(|own| own.1 == area).map(|own| own.0);
                self.devices.iter().find(|row| Some(row.code) == code).map(DeviceRow::points).transpose()
            }
        }
    }

    /// The device of a trigger whose points are not known, so nothing shows whether it exists.
    fn unknown_points(&self, setting: &ProgramSetting, after: &CpuSettings) -> Result<Option<String>> {
        let Trigger::BitOn { device, .. } = setting.trigger()? else { return Ok(None) };
        let area = crate::device::parse(&device).ok_or("起動の条件のデバイスが不正です")?.area;
        Ok(self.points_of(area, after)?.is_none().then(|| area.to_owned()))
    }

    /// The bits that start programs have to be inside the device points.
    fn check_triggers(&self, after: &CpuSettings) -> Result<()> {
        for (name, program) in &after.programs {
            let StoredProgram::Triggered(setting) = program else { continue };
            let Trigger::BitOn { device, .. } = setting.trigger()? else { continue };
            let Some(device) = crate::device::parse(&device) else { continue };
            let points = self.points_of(device.area, after)?;
            if let Some(points) = points.filter(|points| device.address >= *points) {
                return Err(format!("{name}: 起動の条件 {} が、{}の点数 {points} を超えます", device.name(), device.area));
            }
        }
        Ok(())
    }

    /// Only a new interval or trigger for a program that already has one can be written. What
    /// else GX Works3 keeps for the execution type itself is unknown.
    fn check_programs(&self, request: &CpuSettingsRequest, after: &CpuSettings) -> Result<()> {
        for (name, setting) in &request.programs {
            let reason = match self.settings.programs.get(name) {
                Some(StoredProgram::Triggered(own)) if own.fixed_scan() == setting.fixed_scan() => {
                    // A device without a known code is refused where the trigger is encoded.
                    let trigger = setting.trigger()?;
                    parameters::encode_trigger(&trigger).map_err(|error| format!("{name}: {error}"))?;
                    match self.unknown_points(setting, after)? {
                        Some(area) => format!("{area}の点数を読み取れず、起動の条件が範囲の中かを確かめられません"),
                        None => continue,
                    }
                }
                Some(StoredProgram::Unreadable { unreadable, .. }) => {
                    format!("今の設定を読み取れないため、書き込めません（{unreadable}）")
                }
                _ => format!(
                    "実行タイプの種別が{}ではありません。種別の変更の書込みは未対応です",
                    if setting.fixed_scan() { "定周期" } else { "イベント" }
                ),
            };
            return Err(format!("{name}: {reason}。GX Works3の画面で設定してください"));
        }
        Ok(())
    }

    fn program_changes(&self, archive: &Archive, after: &CpuSettings) -> Result<(CpuRecords, Vec<u8>)> {
        let mut triggers = BTreeMap::new();
        for (index, name) in self.order.iter().enumerate() {
            let own = &after.programs[name];
            if let (true, StoredProgram::Triggered(own)) = (*own != self.settings.programs[name], own) {
                triggers.insert(index, parameters::encode_trigger(&own.trigger()?)?);
            }
        }
        let (new, item) = parameters::with_triggers(archive, &self.cpu, &triggers)?;
        let mut records = CpuRecords::new();
        // Records that stay the same are left out: an empty one would be removed.
        let mut rest = cpu_records(&self.cpu)?;
        while let Some((key, value)) = next_cpu_record(&mut rest)? {
            for (own, new) in [PROGRAMS, EVENTS].into_iter().zip(&new) {
                if key == own && value != new.as_slice() {
                    records.insert(key, new.clone());
                }
            }
        }
        Ok((records, item))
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
        if after.latch_ranges != self.settings.latch_ranges {
            let mut ranges = after.latch_ranges.clone();
            ranges.sort_by_key(latch_key);
            let mut data = (ranges.len() as u32).to_le_bytes().to_vec();
            for range in &ranges {
                data.extend(latch_code(&range.device)?.to_le_bytes());
                data.extend((u16::from(range.latch - 1) << 8).to_le_bytes());
                data.extend(range.points.to_le_bytes());
                data.extend(range.start.to_le_bytes());
            }
            // Without any range, GX Works3 leaves the record out.
            records.insert(LATCH, if ranges.is_empty() { Vec::new() } else { data });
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
        items.insert(LATCH_ITEM, latch_item(&settings.latch_ranges)?);
        Ok(items)
    }
}

fn latch_name(code: u16) -> String {
    match WRITABLE.iter().find(|(_, latched, _)| *latched == code) {
        Some((name, ..)) => (*name).to_owned(),
        None if code == ZR => "ZR".to_owned(),
        None => format!("0x{code:02X}"),
    }
}

fn latch_code(device: &str) -> Result<u16> {
    WRITABLE
        .iter()
        .find_map(|(name, code, _)| (*name == device).then_some(*code))
        .or_else(|| (device == "ZR").then_some(ZR))
        .or_else(|| u16::from_str_radix(device.strip_prefix("0x")?, 16).ok())
        .ok_or_else(|| format!("ラッチ範囲のデバイス {device} が未対応です"))
}

fn latch_key(range: &LatchRange) -> (u16, u32) {
    (latch_code(&range.device).unwrap_or(u16::MAX), range.start)
}

fn check_latches(settings: &CpuSettings) -> Result<()> {
    let mut ranges = settings.latch_ranges.clone();
    ranges.sort_by(|a, b| (&a.device, a.start).cmp(&(&b.device, b.start)));
    for range in &ranges {
        let end = u64::from(range.start) + u64::from(range.points);
        let limit = match range.device.as_str() {
            "ZR" => settings.file_register.as_ref().map(|register| register.words),
            name => settings.device_points.get(name).copied(),
        };
        if limit.is_some_and(|limit| end > u64::from(limit)) {
            return Err(format!(
                "{}のラッチ範囲（先頭 {}、{} 点）が、デバイスの点数を超えます",
                range.device, range.start, range.points
            ));
        }
    }
    if ranges.windows(2).any(|pair| {
        pair[0].device == pair[1].device
            && u64::from(pair[0].start) + u64::from(pair[0].points) > u64::from(pair[1].start)
    }) {
        return Err("ラッチ範囲が重なっています".into());
    }
    Ok(())
}

const LATCH_ROW: usize = 17;

/// Rows of (area code, start, points, 1, latch type), after the same head as a string item.
fn latch_item(ranges: &[LatchRange]) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    for word in [4, ranges.len() as u32] {
        body.extend(word.to_le_bytes());
    }
    if !ranges.is_empty() {
        for word in [1, 2, (ranges.len() * LATCH_ROW) as u32] {
            body.extend(word.to_le_bytes());
        }
    }
    for range in ranges {
        for word in [u32::from(latch_code(&range.device)?), range.start, range.points, 1] {
            body.extend(word.to_le_bytes());
        }
        body.push(range.latch - 1);
    }
    Ok(record(LATCH_ITEM, &body))
}

fn latch_rows(record: &[u8]) -> Result<Vec<LatchRange>> {
    let unsupported = || "W3PA項目 2045 のラッチ範囲の形式が未対応です".to_owned();
    let rows = match record.len() {
        80 => &[],
        _ => record.get(36..record.len().saturating_sub(TRAILER)).ok_or_else(unsupported)?,
    };
    let mut ranges = Vec::new();
    for mut row in rows.chunks(LATCH_ROW) {
        let code = u16::try_from(u32le(&mut row)?).map_err(|_| unsupported())?;
        let start = u32le(&mut row)?;
        let points = u32le(&mut row)?;
        let latch = match take(&mut row, 5)? {
            [1, 0, 0, 0, kind @ (0 | 1)] => kind + 1,
            _ => return Err(unsupported()),
        };
        ranges.push(LatchRange { device: latch_name(code), start, points, latch });
    }
    if latch_item(&ranges)? != record {
        return Err(unsupported());
    }
    Ok(ranges)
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

/// Replace, insert or (with an empty payload) remove records, keeping ascending keys.
fn replace_records(cpu: &[u8], changes: &CpuRecords) -> Result<Vec<u8>> {
    let mut rest = cpu_records(cpu)?;
    let mut output = cpu[..cpu.len() - rest.len()].to_vec();
    let mut left = changes.clone();
    let mut previous = None;
    // The word after the key is a version that can differ between records, for example 3401h
    // with step relays on an R04CPU. A changed record keeps its own. An added one takes that
    // of 3400h, which was the same as that of 3407h in all 41 projects at hand.
    let added = record_version(cpu, MEMORY)?;
    let write = |output: &mut Vec<u8>, key: u16, version: &[u8], value: &[u8]| {
        if !value.is_empty() {
            output.extend(((value.len() / 2 + 4) as u32).to_le_bytes());
            output.extend(key.to_le_bytes());
            output.extend_from_slice(version);
            output.extend_from_slice(value);
        }
    };
    loop {
        let start = rest;
        let Some((key, _)) = next_cpu_record(&mut rest)? else {
            for (key, value) in &left {
                write(&mut output, *key, &added, value);
            }
            output.extend_from_slice(rest);
            return Ok(output);
        };
        let record = &start[..start.len() - rest.len()];
        if previous.is_some_and(|previous| previous >= key) {
            return Err("CPU.PRMのレコードの並びが未対応です".into());
        }
        previous = Some(key);
        while let Some(entry) = left.first_entry().filter(|entry| *entry.key() < key) {
            let (key, value) = entry.remove_entry();
            write(&mut output, key, &added, &value);
        }
        match left.remove(&key) {
            Some(value) => write(&mut output, key, &record[6..8], &value),
            None => output.extend_from_slice(record),
        }
    }
}

pub(crate) fn record_version(cpu: &[u8], wanted: u16) -> Result<[u8; 2]> {
    let mut rest = cpu_records(cpu)?;
    loop {
        let start = rest;
        match next_cpu_record(&mut rest)? {
            Some((key, _)) if key == wanted => return Ok([start[6], start[7]]),
            Some(_) => {}
            None => return Err(format!("CPU.PRMにレコード0x{wanted:04X}がありません")),
        }
    }
}

pub mod guide;
mod programs;
#[cfg(test)]
mod tests;
