//! Restore saved device memory before the first scan.
use crate::database::Database;
use crate::{Archive, Result};
use serde_json::{json, Value};
use std::collections::{btree_map::Entry, BTreeMap};
use std::ops::Range;

const TIMER_CURRENT: i64 = 0x42;
const LATCH_RECORD: u16 = 0x3407;

type Cells<T> = BTreeMap<(&'static str, u32), T>;
type LatchRanges = BTreeMap<i64, Vec<Range<u64>>>;

fn word_area(code: i64) -> Option<&'static str> {
    match code {
        0x20 => Some("D"),
        0x28 => Some("ZR"),
        0x30 => Some("W"),
        _ => None,
    }
}

fn cell_runs<T>(cells: Cells<T>) -> Vec<(&'static str, u32, Vec<T>)> {
    let mut runs: Vec<(&'static str, u32, Vec<T>)> = Vec::new();
    for ((area, address), value) in cells {
        if let Some((last_area, last_start, values)) = runs.last_mut() {
            if *last_area == area
                && u64::from(*last_start) + values.len() as u64 == u64::from(address)
            {
                values.push(value);
                continue;
            }
        }
        runs.push((area, address, vec![value]));
    }
    runs
}

fn read_saved(
    archive: &Archive,
    selected: Option<&str>,
    mut restore: impl FnMut(i64, u32, &[u8]) -> Result<()>,
) -> Result<()> {
    let mut ranges = BTreeMap::new();
    let mut found = false;
    for member in archive
        .members()
        .iter()
        .filter(|member| !member.is_dir && member.name.to_ascii_lowercase().ends_with("_dm.db"))
    {
        if selected.is_some_and(|name| name != member.name) {
            continue;
        }
        found = true;
        let db = Database::member(archive, &member.name)?;
        for row in db.query(
            "SELECT MemorySEQ, DevCode, ExtCode, ExtNo, DevNo, MemSize, MemData
             FROM MEMORY_DATA ORDER BY DevNo, MemorySEQ",
        )? {
            let invalid = || {
                format!(
                    "{} / MemorySEQ={:?}: 保存範囲の形式が不正です",
                    member.name, row[0]
                )
            };
            let code = row[1].integer().ok_or_else(invalid)?;
            let ext_code = row[2].integer().ok_or_else(invalid)?;
            let ext_no = row[3].integer().ok_or_else(invalid)?;
            let base = row[4]
                .integer()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(invalid)?;
            let size = row[5]
                .integer()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(invalid)?;
            let data = row[6].blob().ok_or_else(invalid)?;
            let end = u64::from(base) + u64::from(size);
            if data.len() as u64 != u64::from(size) * 2 || end > u64::from(u32::MAX) + 1 {
                return Err(invalid());
            }
            let range = ranges
                .entry((code, ext_code, ext_no))
                .or_insert((member.name.as_str(), 0));
            if range.0 != member.name {
                return Err(format!(
                    "保存デバイスメモリの領域 DevCode={code}, ExtCode={ext_code}, ExtNo={ext_no} が複数あります（{} / {}）",
                    range.0, member.name
                ));
            }
            if u64::from(base) < range.1 {
                return Err(format!(
                    "{}: 保存デバイスメモリの範囲が重複しています（DevCode={code}, DevNo={base}）",
                    member.name
                ));
            }
            range.1 = end;
            if ext_code == 0 && ext_no == 0 {
                restore(code, base, data)?;
            }
        }
    }
    if let Some(name) = selected {
        if !found {
            return Err(format!("保存デバイスメモリが見つかりません: {name}"));
        }
    }
    Ok(())
}

fn control_bits(control_system: bool) -> Cells<bool> {
    let mut bits = BTreeMap::new();
    if control_system {
        bits.insert(("SM", 1634), true);
    }
    bits
}

pub(crate) fn initial_dm(
    archive: &Archive,
    control_system: bool,
    rows: &[Value],
    selected: Option<&str>,
) -> Result<Value> {
    let mut words = BTreeMap::new();
    let mut currents = BTreeMap::new();
    read_saved(archive, selected, |code, base, data| {
        if let Some(area) = word_area(code) {
            for (offset, value) in values(data).enumerate() {
                words.insert((area, base + offset as u32), value);
            }
        } else if code == TIMER_CURRENT {
            for (offset, current) in values(data).enumerate().filter(|(_, value)| *value != 0) {
                let name = format!("T{}", base + offset as u32);
                if current > 32767 {
                    return Err(format!(
                        "保存タイマ {name} の現在値が範囲外です（{current}）"
                    ));
                }
                currents.insert(name, current);
            }
        }
        Ok(())
    })?;
    let settings = timer_settings(rows, &currents);
    let timers: Vec<_> = currents
        .into_iter()
        .map(|(name, current)| {
            let setting = settings.get(name.as_str()).unwrap_or(&Value::Null);
            json!([name, current, setting])
        })
        .collect();
    Ok(json!({
        "words": cell_runs(words), "bits": cell_runs(control_bits(control_system)),
        "labels": null, "timers": timers,
    }))
}

fn values(data: &[u8]) -> impl Iterator<Item = u16> + '_ {
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|word| u16::from_le_bytes([word[0], word[1]]))
}

fn timer_settings<'a>(
    rows: &'a [Value],
    currents: &BTreeMap<String, u16>,
) -> BTreeMap<&'a str, Value> {
    let mut settings = BTreeMap::new();
    for instruction in rows
        .iter()
        .filter_map(|row| row["instructions"].as_array())
        .flatten()
    {
        if !matches!(
            instruction["model"]["name"].as_str(),
            Some("timer_coil" | "high_speed_timer_coil" | "long_timer_coil")
        ) {
            continue;
        }
        let Some(name) = instruction["operands"][0]["operand"].as_str() else {
            continue;
        };
        if !currents.contains_key(name) {
            continue;
        }
        let operand = &instruction["operands"][1];
        let setting = match (operand["operand"].as_str(), operand["type"].as_str()) {
            (Some(raw), Some(code)) if raw.starts_with("c{") => {
                timer_constant(raw, code).map_or(Value::Null, |value| json!(value))
            }
            (Some(raw), Some("A16")) if !raw.is_empty() => json!([raw, "A16"]),
            _ => Value::Null,
        };
        match settings.entry(name) {
            Entry::Vacant(entry) => {
                entry.insert(setting);
            }
            Entry::Occupied(mut entry) if entry.get() != &setting => {
                entry.insert(Value::Null);
            }
            _ => {}
        }
    }
    settings
}

fn timer_constant(raw: &str, code: &str) -> Option<i64> {
    let mut kind = None;
    let mut value = None;
    for field in raw.strip_prefix("c{")?.strip_suffix('}')?.split(':') {
        let (key, text) = field.split_once('=')?;
        let target = match key {
            "s" => &mut kind,
            "v" => &mut value,
            _ => continue,
        };
        if target.replace(text).is_some() {
            return None;
        }
    }
    let number = value?.parse::<i64>().ok()?;
    match (kind?, code) {
        ("K_1" | "H_1", "A16" | "A16u" | "A16s") if (-32768..65536).contains(&number) => {
            Some(if code == "A16s" {
                i64::from(number as i16)
            } else {
                i64::from(number as u16)
            })
        }
        ("K_2" | "H_2", "A32" | "A32u" | "A32s") if (-2147483648..4294967296).contains(&number) => {
            Some(if code == "A32s" {
                i64::from(number as i32)
            } else {
                i64::from(number as u32)
            })
        }
        _ => None,
    }
}

pub(crate) fn initial_latch(
    archive: &Archive,
    control_system: bool,
    selected: Option<&str>,
) -> Result<(Value, Vec<gx3sim_ir::LatchRange>)> {
    let ranges = latch_ranges(archive)?;
    let mut words = BTreeMap::new();
    let mut bits = control_bits(control_system);
    read_saved(archive, selected, |code, base, data| {
        let Some(allowed) = ranges.get(&code) else {
            return Ok(());
        };
        for (offset, value) in values(data).enumerate() {
            let number = base + offset as u32;
            if let Some(area) = word_area(code) {
                if allowed
                    .iter()
                    .any(|range| range.contains(&u64::from(number)))
                {
                    words.insert((area, number), value);
                }
            } else if code == 0x14 {
                // B is the verified bit area of this CPU.PRM record.
                for bit in 0..16 {
                    let point = u64::from(number) * 16 + bit;
                    if allowed.iter().any(|range| range.contains(&point)) {
                        bits.insert(("B", point as u32), value & (1 << bit) != 0);
                    }
                }
            }
        }
        Ok(())
    })?;
    let state = json!({
        "words": cell_runs(words), "bits": cell_runs(bits), "labels": null, "timers": [],
    });
    Ok((state, display_latch_ranges(ranges)))
}

pub(crate) fn configured_latch_ranges(archive: &Archive) -> Result<Vec<gx3sim_ir::LatchRange>> {
    latch_ranges(archive).map(display_latch_ranges)
}

fn display_latch_ranges(ranges: LatchRanges) -> Vec<gx3sim_ir::LatchRange> {
    ranges
        .into_iter()
        .flat_map(|(code, ranges)| {
            let area = word_area(code).unwrap_or("B");
            ranges
                .into_iter()
                .filter(|range| !range.is_empty())
                .map(move |range| gx3sim_ir::LatchRange {
                    area: area.into(),
                    start: range.start as u32,
                    end: range.end,
                })
        })
        .collect()
}

fn latch_ranges(archive: &Archive) -> Result<LatchRanges> {
    if let Some(ranges) = cpu_latch_ranges(&archive.read("CPU.PRM")?)? {
        return Ok(ranges);
    }

    // An empty W3PA latch table has no row payload: only the table header
    // (1, 1, 4 and zero rows) and the fixed 56-byte metadata trailer.
    crate::project::parameters::find_item(archive, 2045, |record| {
        let empty_header = [1u32, 1, 4, 0].map(u32::to_le_bytes);
        if record.len() != 80 || &record[8..24] != empty_header.as_flattened() {
            return Err("CPU.PRM に 0x3407 がなく、W3PA 項目2045は空のラッチ範囲表ではありません".into());
        }
        Ok(LatchRanges::new())
    })?
    .ok_or_else(|| "CPU.PRM にラッチ範囲のレコード0x3407がありません".into())
}

fn cpu_latch_ranges(data: &[u8]) -> Result<Option<LatchRanges>> {
    let invalid = || "CPU.PRM のラッチ範囲を読み取れません".to_owned();
    if data.len() < 16 || !data.starts_with(&[0x80, 0]) {
        return Err(invalid());
    }
    let mut at = usize::from(u16::from_le_bytes([data[2], data[3]]));
    if at < 16 || at % 2 != 0 {
        return Err(invalid());
    }
    let mut result = None;
    while data.get(at..) != Some(&[0xff; 4]) {
        let header = data
            .get(at..)
            .and_then(|body| body.get(..8))
            .ok_or_else(invalid)?;
        let words = u32::from_le_bytes(header[..4].try_into().unwrap());
        let length = (words as usize)
            .checked_mul(2)
            .filter(|len| *len >= 8)
            .ok_or_else(invalid)?;
        let end = at
            .checked_add(length)
            .filter(|end| *end <= data.len())
            .ok_or_else(invalid)?;
        if u16::from_le_bytes([header[4], header[5]]) == LATCH_RECORD {
            if result.is_some() || length < 12 {
                return Err(invalid());
            }
            let count = u32::from_le_bytes(data[at + 8..at + 12].try_into().unwrap());
            if u64::from(count) * 12 + 12 != length as u64 {
                return Err(invalid());
            }
            let mut ranges = LatchRanges::new();
            for record in data[at + 12..end].as_chunks::<12>().0 {
                let code = i64::from(u16::from_le_bytes([record[0], record[1]]));
                if word_area(code).is_none() && code != 0x14 {
                    continue;
                }
                let points = u64::from(u32::from_le_bytes(record[4..8].try_into().unwrap()));
                let first = u64::from(u32::from_le_bytes(record[8..12].try_into().unwrap()));
                let end = first + points;
                if end > u64::from(u32::MAX) + 1 {
                    return Err(invalid());
                }
                ranges.entry(code).or_default().push(first..end);
            }
            result = Some(ranges);
        }
        at = end;
    }
    Ok(result)
}

/// Preserve declaration and instance values as lazy label initialization rules.
pub(crate) fn label_initial(archive: &Archive) -> Result<Value> {
    type Label = (String, i64);
    type Assignment = (Label, Label);
    use std::collections::BTreeSet;

    let mut declarations = BTreeMap::new();
    let mut individual = BTreeMap::<Assignment, String>::new();
    let mut ambiguous = BTreeSet::new();
    let mut device_assigned = BTreeSet::new();

    let row_key = |row: &[crate::database::Value]| -> Result<Label> {
        Ok((
            row[0].text().ok_or("初期値のラベル表IDが不正")?.to_owned(),
            row[1].integer().ok_or("初期値のラベル行IDが不正")?,
        ))
    };
    if archive
        .names()
        .any(|name| name.eq_ignore_ascii_case("LabelData.db"))
    {
        let db = Database::member(archive, "LabelData.db")?;
        for row in db.query(
            "SELECT r.LabelID,r.RowID,i.ColumnStrValue
             FROM RowTbl r JOIN LabelTbl t ON t.LabelID=r.LabelID
             JOIN ColumnDataTbl n ON n.LabelID=r.LabelID AND n.RowID=r.RowID AND n.ColumnID=2
             JOIN ColumnDataTbl i ON i.LabelID=r.LabelID AND i.RowID=r.RowID AND i.ColumnID=6
             WHERE r.RowID>0 AND n.ColumnStrValue<>'' AND i.ColumnStrValue<>''",
        )? {
            let key = row_key(&row)?;
            let value = row[2].text().ok_or("ラベル宣言の初期値がTEXT以外")?;
            if declarations.insert(key.clone(), value.to_owned()).is_some() {
                return Err(format!("ラベル宣言の初期値が重複 {key:?}"));
            }
        }
        let columns = db.query("PRAGMA table_info(DeviceAssignTbl)")?;
        if [
            "LabelID",
            "RowID",
            "RelatedLabelID",
            "RelatedRowID",
            "MELSECDevice",
            "InitialValue",
        ]
        .iter()
        .all(|n| columns.iter().any(|row| row[1].text() == Some(*n)))
        {
            for row in db.query(
                "SELECT LabelID,RowID,RelatedLabelID,RelatedRowID,MELSECDevice,
                        CAST(InitialValue AS TEXT) FROM DeviceAssignTbl",
            )? {
                let key = (row_key(&row)?, row_key(&row[2..])?);
                let device = row[4].text().unwrap_or_default();
                if !device.is_empty()
                    && !["GV:", "LV:", "LLV:", "TMP:"]
                        .iter()
                        .any(|p| device.starts_with(p))
                {
                    device_assigned.insert(key.clone());
                }
                if let Some(value) = row[5].text().filter(|v| !v.is_empty()) {
                    if !ambiguous.contains(&key) {
                        match individual.entry(key.clone()) {
                            Entry::Vacant(entry) => {
                                entry.insert(value.to_owned());
                            }
                            Entry::Occupied(entry) => {
                                entry.remove();
                                ambiguous.insert(key);
                            }
                        }
                    }
                }
            }
        } else if !columns.is_empty() {
            return Err("DeviceAssignTblにラベル初期値の照合に必要な列がありません".into());
        }
    }
    Ok(json!({
        "declarations": declarations.into_iter().collect::<Vec<_>>(),
        "individual": individual.into_iter().collect::<Vec<_>>(),
        "ambiguous": ambiguous,
        "device_assigned": device_assigned,
    }))
}

#[cfg(test)]
mod first_scan_tests {
    use super::*;
    use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, DeviceWrite, ScanRunner};
    use gx3sim_engine::Engine;

    #[test]
    fn missing_latch_record_requires_an_explicit_empty_parameter_table() {
        let sample =
            Archive::from_bytes(include_bytes!("../../../samples/contact-coil.gx3").to_vec())
                .unwrap();
        let parameters = sample.read("main.w3pa").unwrap();
        let with_table = |record: &[u8]| {
            let mut data = parameters.clone();
            data.extend_from_slice(record);
            let bytes = sample.replace_template_member("main.w3pa", &data).unwrap();
            Archive::from_bytes(bytes).unwrap()
        };
        // W3PA table header, row count zero, and fixed metadata trailer.
        let mut empty: Vec<_> = [80u32, 2045, 1, 1, 4, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        empty.resize(80, 0);
        let archive = with_table(&empty);
        let (state, ranges) = initial_latch(&archive, false, None).unwrap();
        assert!(ranges.is_empty());
        assert_eq!(state["words"], json!([]));
        assert_eq!(state["bits"], json!([]));

        assert!(initial_latch(&sample, false, None).is_err());
        let mut cpu = archive.read("CPU.PRM").unwrap();
        cpu.pop(); // A damaged terminator must not trigger the fallback.
        let bytes = archive.replace_template_member("CPU.PRM", &cpu).unwrap();
        let damaged = Archive::from_bytes(bytes).unwrap();
        assert!(initial_latch(&damaged, false, None).is_err());
        assert!(initial_latch(&with_table(&empty.repeat(2)), false, None).is_err());
        empty[20] = 1;
        assert!(initial_latch(&with_table(&empty), false, None).is_err());
    }

    #[test]
    fn first_scan_resets_unlatched_devices_and_preserves_latched_values() {
        // This synthetic save contains B10=B11=ON and D10=345, D11=678.
        // CPU.PRM latches only B11, D11 and the two result words D100–D101.
        let archive =
            Archive::from_bytes(include_bytes!("../tests/fixtures/first-scan-latch.zip").to_vec())
                .unwrap();
        let (initial_state, latch_ranges) = initial_latch(&archive, false, None).unwrap();
        let model = "ld-contacts-provisional-1";
        let contact = |device: &str, negated: bool| {
            let (operation, ld_operation, name) = if negated {
                ("B", "b", "negated_contact")
            } else {
                ("A", "a", "contact")
            };
            json!({
                "kind": "data", "cell": "0,0", "operation": operation,
                "ld_category": "ct", "ld_operation": ld_operation, "logic_type": "l",
                "condition": "a", "operands": [{"operand": device, "type": "Abl"}],
                "model": {"name": name, "version": model, "pulse": false}
            })
        };
        let coil = |device: &str| {
            json!({
                "kind": "data", "cell": "1,0", "operation": "OUT",
                "ld_category": "cl", "ld_operation": "c", "logic_type": "",
                "condition": "a", "operands": [{"operand": device, "type": "Abl"}],
                "model": {"name": "coil", "version": model, "pulse": false}
            })
        };
        let mov = |source: &str, target: &str| {
            json!({
                "kind": "data", "cell": "1,0", "operation": "MOV",
                "ld_category": "cl", "ld_operation": "MOV", "logic_type": "",
                "condition": "a", "operands": [
                    {"operand": source, "type": "A16"}, {"operand": target, "type": "A16"}
                ],
                "model": {"name": "transfer", "version": model, "pulse": false}
            })
        };
        let rungs = [
            [contact("B10", true), coil("M100")],
            [contact("B11", false), coil("M101")],
            [contact("SM402", false), mov("D10", "D100")],
            [contact("SM402", false), mov("D11", "D101")],
        ];
        let mut rows = Vec::new();
        let mut sheets = Vec::new();
        for (index, instructions) in rungs.into_iter().enumerate() {
            let key = ["LD".to_owned(), format!("r{index}")];
            rows.push(json!({
                "key": key, "position": index, "mil_member": "test_MilDB.db",
                "pointers": [], "instructions": instructions
            }));
            sheets.push(json!({
                "program_position": 1, "program_name": "INIT_CHECK", "block_position": 0,
                "block_name": "LD", "key": key, "language": "LD"
            }));
        }
        let doc = crate::decode(&json!({
            "format": "gx3reader.trial", "version": 2, "model_versions": [model],
            "source": {"name": "First scan latch test", "sha256": archive.sha256()},
            "trial": {
                "initial": "latch", "control_system": false, "clock": [2026, 11, 26, 12, 0, 0, 4],
                "indeterminate": "stop", "operation_error": "stop", "scans": 2, "scan_ms": 10,
                "inputs": [], "timed_inputs": []
            },
            "plan": {"sheets": sheets, "not_run": [], "other_languages": {}, "skipped_programs": []},
            "rows": rows,
            "labels": {"declarations": {}, "fb_tables": [], "member_locations": [], "member_at": []},
            "initial_state": initial_state,
            "latch_ranges": latch_ranges
        }))
        .unwrap();
        let mut runner = ScanRunner::new(Engine::new(&doc).unwrap());
        let range = |area: &str, start, unit| DeviceRange {
            area: area.into(),
            start,
            points: 2,
            unit,
        };
        let ranges = [
            range("B", 0x10, AccessUnit::Bit),
            range("D", 10, AccessUnit::Word),
            range("M", 100, AccessUnit::Bit),
            range("D", 100, AccessUnit::Word),
        ];
        assert_eq!(
            runner.io().read(&ranges).unwrap(),
            [vec![0, 1], vec![0, 678], vec![0, 0], vec![777, 888]]
        );
        for scan in 0..2 {
            let (end, values) = runner.scan_observed(&ranges).unwrap();
            assert_eq!(end.scan, scan);
            assert_eq!(
                values,
                [vec![0, 1], vec![0, 678], vec![1, 1], vec![0, 678]].map(Ok),
                "END {scan}"
            );
        }

        let writes = [
            DeviceWrite {
                area: "B".into(),
                start: 0x10,
                values: vec![1, 0],
                unit: AccessUnit::Bit,
            },
            DeviceWrite {
                area: "D".into(),
                start: 10,
                values: vec![432, 987],
                unit: AccessUnit::Word,
            },
        ];
        let (end, values) = runner.scan_observed_with_inputs(&writes, &ranges).unwrap();
        assert_eq!(end.scan, 2);
        assert_eq!(
            values,
            [vec![1, 0], vec![432, 987], vec![0, 0], vec![0, 678]].map(Ok)
        );

        runner = runner.restart(&doc).unwrap();
        assert_eq!(runner.scan_number(), 0);
        assert_eq!(
            runner.io().read(&ranges).unwrap(),
            [vec![0, 0], vec![0, 987], vec![0, 0], vec![0, 678]]
        );
        let (end, values) = runner.scan_observed(&ranges).unwrap();
        assert_eq!(end.scan, 0);
        assert_eq!(
            values,
            [vec![0, 0], vec![0, 987], vec![1, 0], vec![0, 987]].map(Ok)
        );
    }

    /// While M0 is ON the sample (samples/retain-labels/build.mjs) writes the same values to
    /// VAR_GLOBAL_RETAIN labels and to ordinary ones, and to devices inside and outside its latch
    /// ranges (B100-B10F, D500-D509, W100-W10F). It copies the labels to D100/M100 and D200/M200.
    /// The values after the restart are those of the CPU simulator of GX Works3 after STOP and RESET.
    #[test]
    fn retained_global_labels_and_latched_devices_survive_a_restart() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/retain-labels.gx3");
        let options = crate::Options { initial: "latch".into(), ..Default::default() };
        let (decoded, _) = crate::convert(&path, &options).unwrap();
        let doc = crate::decode(&decoded).unwrap();
        let word = |area: &str, start, points| DeviceRange { area: area.into(), start, points, unit: AccessUnit::Word };
        let bit = |area: &str, start, points| DeviceRange { area: area.into(), start, points, unit: AccessUnit::Bit };
        let shown = |labels, device, link| {
            [word("D", labels, 15), bit("M", labels, 2), word("D", device, 1), word("W", link, 1), bit("B", link, 1)]
        };
        let ranges = [shown(100, 500, 0x100), shown(200, 600, 0x200)].concat();
        let m0 = |on| DeviceWrite { area: "M".into(), start: 0, values: vec![on], unit: AccessUnit::Bit };
        // D109 and D209 are not written.
        let words = vec![11, 0, 4464, 1, 0, 16416, 12, 13, 14, 0, 16, 17, 14464, 1, 18];
        let written = |device, link| [words.clone(), vec![1, 1], vec![device], vec![link], vec![1]].map(Ok);
        let (kept, lost) = (written(21, 23), written(22, 24));
        let cleared = [vec![0; 15], vec![0, 0], vec![0], vec![0], vec![0]].map(Ok);

        let mut runner = ScanRunner::new(Engine::new(&doc).unwrap());
        let (_, values) = runner.scan_observed_with_inputs(&[m0(1)], &ranges).unwrap();
        assert_eq!(values, [kept.clone(), lost].concat());
        runner.scan_observed_with_inputs(&[m0(0)], &ranges).unwrap();
        let mut runner = runner.restart(&doc).unwrap();
        let (end, values) = runner.scan_observed(&ranges).unwrap();
        assert_eq!(end.scan, 0);
        assert_eq!(values, [kept, cleared].concat());
    }

    /// The sample (samples/retain-local/build.mjs) writes its values in the first scan only and
    /// copies them out in every scan. Its latch ranges are the defaults of GX Works3: none.
    /// The values after the restart are those of the CPU simulator of GX Works3 after STOP and RESET.
    #[test]
    fn retained_labels_of_programs_and_function_blocks_survive_a_restart() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/retain-local.gx3");
        let options = crate::Options { initial: "latch".into(), ..Default::default() };
        let (decoded, _) = crate::convert(&path, &options).unwrap();
        let doc = crate::decode(&decoded).unwrap();
        assert!(doc.latch_ranges.as_ref().is_some_and(Vec::is_empty));
        let word = |start, points| DeviceRange { area: "D".into(), start, points, unit: AccessUnit::Word };
        // A program, an instance of a program, a global instance, a nested instance, devices.
        let ranges = [
            word(100, 6),
            word(110, 8),
            word(120, 8),
            word(130, 3),
            word(160, 4),
            // M500, L500, F500, B500, M8000, L8000
            DeviceRange { area: "M".into(), start: 160, points: 6, unit: AccessUnit::Bit },
        ];
        let mut runner = ScanRunner::new(Engine::new(&doc).unwrap());
        let (_, values) = runner.scan_observed(&ranges).unwrap();
        let written = [
            vec![11, 12, 13, 21, 22, 23],
            (101..=108).collect(),
            (301..=308).collect(),
            vec![501, 504, 508],
            vec![31, 32, 33, 34],
            vec![1; 6],
        ];
        assert_eq!(values, written.map(Ok));
        runner.scan_observed(&ranges).unwrap();
        let mut runner = runner.restart(&doc).unwrap();
        let kept = [
            vec![11, 12, 13, 0, 0, 0],
            vec![101, 102, 103, 0, 0, 0, 0, 108],
            vec![301, 302, 303, 0, 0, 0, 0, 308],
            vec![501, 0, 508],
            vec![0; 4],
            vec![0, 1, 0, 0, 0, 1],
        ];
        for _ in 0..2 {
            let (_, values) = runner.scan_observed(&ranges).unwrap();
            assert_eq!(values, kept.clone().map(Ok));
        }
    }

    /// The sample (samples/retain-timer/build.mjs) runs a retained and a plain label of each timer
    /// and counter type to its setting, and others only part of the way. The values after the
    /// restart are those of the CPU simulator of GX Works3 after STOP and RESET.
    #[test]
    fn retained_timers_counters_and_public_variables_survive_a_restart() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/retain-timer.gx3");
        let options = crate::Options { initial: "latch".into(), scan_ms: 10.0, ..Default::default() };
        let (decoded, _) = crate::convert(&path, &options).unwrap();
        let doc = crate::decode(&decoded).unwrap();
        let word = |start, points| DeviceRange { area: "D".into(), start, points, unit: AccessUnit::Word };
        let ranges = [
            word(150, 9),
            // The current value and the contact of each label before it runs in the first scan.
            word(200, 24),
            DeviceRange { area: "M".into(), start: 200, points: 12, unit: AccessUnit::Bit },
            // TIMER, RETENTIVETIMER and COUNTER with a far setting: before and after they run in
            // the first scan, and in every scan.
            word(240, 3),
            word(250, 3),
            word(260, 3),
        ];
        let mut runner = ScanRunner::new(Engine::new(&doc).unwrap());
        let mut values = Vec::new();
        // The counters count the 1 s clock up to 5.
        for _ in 0..600 {
            values = runner.scan_observed(&ranges).unwrap().1;
        }
        let part = values[5].clone().unwrap();
        assert_eq!(values[0], Ok(vec![701, 703, 704, 703, 0, 801, 803, 804, 803]));
        assert_eq!(values[1..5], [Ok(vec![0; 24]), Ok(vec![0; 12]), Ok(vec![0; 3]), Ok(vec![0, 0, 1])]);
        assert!(part[0] > 50 && part[0] == part[1] && part[2] == 1, "{part:?}");

        let mut runner = runner.restart(&doc).unwrap();
        let (_, values) = runner.scan_observed(&ranges).unwrap();
        // The order is a retained and a plain label of each type.
        let currents: Vec<_> = (0..24).map(|at| if at % 4 == 0 { 5 } else { 0 }).collect();
        let contacts: Vec<_> = (0..12).map(|at| (at + 1) % 2).collect();
        assert_eq!(values[0], Ok(vec![0, 703, 0, 703, 0, 0, 803, 0, 803]));
        assert_eq!(values[1], Ok(currents));
        assert_eq!(values[2], Ok(contacts));
        // The input of the counter is still ON, so it does not count again.
        assert_eq!(values[3..], [Ok(part.clone()), Ok(part.clone()), Ok(part.clone())]);
        for _ in 0..100 {
            runner.scan_observed(&ranges).unwrap();
        }
        // The timers go on from the kept value, 1 s later.
        let (_, values) = runner.scan_observed(&ranges).unwrap();
        assert_eq!(values[5], Ok(vec![part[0] + 10, part[1] + 10, 1]));
    }
}


#[cfg(all(test, gx3sim_private_regressions))]
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/initial.rs"));
