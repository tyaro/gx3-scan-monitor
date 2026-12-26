use super::*;
use std::path::PathBuf;

fn sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/st-dword.gx3")
}

fn request(json: &str) -> CpuSettingsRequest {
    serde_json::from_str(json).unwrap()
}

fn rejected(json: &str) -> String {
    write(&sample(), &request(json)).unwrap_err()
}

const EVERYTHING: &str = r#"{
    "device_points": {"M": 30720, "B": 12288, "D": 22528, "W": 16384},
    "memory_words": {"device": 102400, "label": 102400, "latch_label": 4096, "file_storage": 69632},
    "file_register": {"file_name": "FILEREG", "words": 65536},
    "latch_ranges": [
        {"device": "W", "start": 0, "points": 1024, "latch": 1},
        {"device": "D", "start": 11000, "points": 1048, "latch": 2}
    ]
}"#;

#[test]
fn writes_every_setting_and_reads_it_back() {
    let (bytes, report) = write(&sample(), &request(EVERYTHING)).unwrap();
    let after = Stored::load(&Archive::from_bytes(bytes).unwrap()).unwrap().settings;
    assert_eq!(after, report.after);
    assert_eq!(after.device_points["D"], 22528);
    assert_eq!(after.device_points["W"], 16384);
    assert_eq!(after.memory_words.file_storage, 69632);
    assert_eq!(after.file_register.unwrap().file_name, "FILEREG");
    let latches: Vec<_> =
        after.latch_ranges.iter().map(|r| (r.device.as_str(), r.start, r.points, r.latch)).collect();
    assert_eq!(latches, [("D", 11000, 1048, 2), ("W", 0, 1024, 1), ("ZR", 0, 65536, 2)]);
    let total = |s: &CpuSettings| {
        let m = s.memory_words;
        m.device + m.label + m.latch_label + m.file_storage + s.unassigned_words
    };
    assert_eq!(total(&report.before), total(&report.after));
    assert_eq!(report.state, "awaiting_gx_works3_conversion");
}

#[test]
fn leaves_every_other_record_and_member_alone() {
    let source = Archive::open(&sample()).unwrap();
    let (bytes, report) = write(&sample(), &request(r#"{"device_points": {"D": 20480}}"#)).unwrap();
    assert_eq!(report.changed_records, ["CPU.PRM/0x3401", "W3PA/2011"]);
    let output = Archive::from_bytes(bytes).unwrap();
    let (before, after) = (source.read("CPU.PRM").unwrap(), output.read("CPU.PRM").unwrap());
    assert_eq!(before.len(), after.len());
    assert_eq!(before.iter().zip(&after).filter(|(a, b)| a != b).count(), 1);
    let mut changed = Vec::new();
    for (name, data) in w3pa_members(&source).unwrap() {
        let written = output.read(&name).unwrap();
        for (old, new) in w3pa_records(&data).unwrap().iter().zip(w3pa_records(&written).unwrap()) {
            if *old != new {
                changed.push(old.0);
            }
        }
    }
    assert_eq!(changed, [2011]);
}

#[test]
fn returns_to_the_original_bytes_when_the_change_is_undone() {
    let source = Archive::open(&sample()).unwrap();
    let points = Stored::load(&source).unwrap().settings.device_points["D"];
    let (bytes, _) = write(&sample(), &request(r#"{"device_points": {"D": 20480}}"#)).unwrap();
    let changed = Archive::from_bytes(bytes).unwrap();
    let undo = CpuSettingsRequest {
        device_points: BTreeMap::from([("D".into(), points)]),
        ..Default::default()
    };
    let (bytes, _) = write_archive(&changed, &undo).unwrap();
    let undone = Archive::from_bytes(bytes).unwrap();
    for member in source.members().iter().filter(|member| !member.is_dir) {
        assert_eq!(source.read(&member.name).unwrap(), undone.read(&member.name).unwrap());
    }
}

#[test]
fn refuses_settings_it_cannot_write_safely() {
    let all = |memory: &str| format!(r#"{{"memory_words": {memory}}}"#);
    assert!(rejected(r#"{"device_points": {"L": 8192}}"#).contains("未対応"));
    assert!(rejected(r#"{"device_points": {"D": 1000}}"#).contains("1024点単位"));
    assert!(rejected(r#"{"device_points": {"D": 0}}"#).contains("1024点以上"));
    assert!(rejected(r#"{"device_points": {"D": 1048576}}"#).contains("デバイスエリア"));
    assert!(rejected(&all(r#"{"device": 4194304, "label": 0, "latch_label": 0, "file_storage": 0}"#))
        .contains("容量"));
    assert!(rejected(&all(r#"{"device": 1024, "label": 0, "latch_label": 0, "file_storage": 0}"#))
        .contains("デバイスエリア"));
    assert!(rejected(r#"{"file_register": {"file_name": "FR", "words": 67107840}}"#)
        .contains("ファイル格納エリア"));
    assert!(rejected(r#"{"file_register": {"file_name": "A.QDR", "words": 1024}}"#)
        .contains("ファイル名"));
    assert!(rejected("{}").contains("同じ"));
    assert!(serde_json::from_str::<CpuSettingsRequest>(r#"{"device": {"D": 1024}}"#).is_err());
}

#[test]
fn refuses_a_project_whose_two_stores_disagree() {
    let source = Archive::open(&sample()).unwrap();
    let stored = Stored::load(&source).unwrap();
    let after = stored.plan(&request(r#"{"device_points": {"D": 20480}}"#)).unwrap();
    let (records, _) = stored.changes(&after).unwrap();
    let cpu = replace_records(&stored.cpu, &records).unwrap();
    let bytes = source.replace_template_member("CPU.PRM", &cpu).unwrap();
    let error = Stored::load(&Archive::from_bytes(bytes).unwrap()).err().unwrap();
    assert!(error.contains("2011"), "{error}");
}

#[test]
fn keeps_latch_ranges_inside_the_device_points() {
    let latch = |start: u32, points: u32| {
        format!(r#"{{"device": "D", "start": {start}, "points": {points}, "latch": 1}}"#)
    };
    let ask = |points: u32, latches: &[String]| {
        format!(r#"{{"device_points": {{"D": {points}}}, "latch_ranges": [{}]}}"#, latches.join(","))
    };
    let error = rejected(&ask(11264, &[latch(11000, 1024)]));
    assert!(error.contains("点数を超えます"), "{error}");
    let error = rejected(&ask(12288, &[latch(1024, 10), latch(1000, 25)]));
    assert!(error.contains("重なって"), "{error}");
    assert!(rejected(&ask(12288, &[latch(0, 0)])).contains("1点以上"));
    let zr = r#"{"latch_ranges": [{"device": "ZR", "start": 0, "points": 1, "latch": 2}]}"#;
    assert!(rejected(zr).contains("未対応"));

    let (bytes, _) = write(&sample(), &request(&ask(12288, &[latch(11000, 1024)]))).unwrap();
    let latched = Archive::from_bytes(bytes).unwrap();
    let error = write_archive(&latched, &request(r#"{"device_points": {"D": 11264}}"#)).unwrap_err();
    assert!(error.contains("点数を超えます"), "{error}");
}

#[test]
fn the_capacity_reader_accepts_names_of_odd_and_even_length() {
    for name in ["FILEREG", "DATA"] {
        let json = format!(r#"{{"file_register": {{"file_name": "{name}", "words": 4096}}}}"#);
        let (bytes, _) = write(&sample(), &request(&json)).unwrap();
        let archive = Archive::from_bytes(bytes).unwrap();
        let capacity = crate::project::parameters::file_register_capacity(&archive).unwrap();
        assert_eq!(capacity.words, 4096);
        assert_eq!(serde_json::to_value(&capacity).unwrap()["file_name"], name);
    }
}

#[test]
fn a_written_project_is_marked_until_gx_works3_saves_it() {
    let source = Archive::open(&sample()).unwrap();
    assert!(source.require_converted().is_ok());
    let (bytes, _) = write(&sample(), &request(r#"{"device_points": {"D": 20480}}"#)).unwrap();
    let written = Archive::from_bytes(bytes).unwrap();
    assert!(written.require_converted().unwrap_err().contains("全変換"));
    let (bytes, _) = write_archive(&written, &request(r#"{"device_points": {"D": 21504}}"#)).unwrap();
    assert!(Archive::from_bytes(bytes).unwrap().require_converted().is_err());
}

#[test]
fn a_project_saved_without_conversion_is_refused() {
    // GX Works3 renewed 3409h in CPU.PRM, but the converted programs keep the old one.
    let source = Archive::open(&sample()).unwrap();
    let cpu = source.read("CPU.PRM").unwrap();
    let saved = replace_records(&cpu, &BTreeMap::from([(0x3409, vec![0x5a; 8])])).unwrap();
    let bytes = source.replace_template_member("CPU.PRM", &saved).unwrap();
    let saved = Archive::from_bytes(bytes).unwrap();
    assert!(saved.require_converted().unwrap_err().contains("全変換"));
}

#[test]
fn writes_only_where_a_conversion_can_be_checked_later() {
    let source = Archive::open(&sample()).unwrap();
    let cpu = source.read("CPU.PRM").unwrap();
    let without = replace_records(&cpu, &BTreeMap::from([(0x3409, Vec::new())])).unwrap();
    let bytes = source.replace_template_member("CPU.PRM", &without).unwrap();
    let other = Archive::from_bytes(bytes).unwrap();
    assert!(other.require_converted().is_ok(), "reading stays as it was");
    let error = write_archive(&other, &request(r#"{"device_points": {"D": 20480}}"#)).unwrap_err();
    assert!(error.contains("0x3409"), "{error}");
}

#[test]
fn existing_m_latches_limit_the_m_points() {
    let mut stored = Stored::load(&Archive::open(&sample()).unwrap()).unwrap();
    let latch = LatchRange { device: latch_name(0x01), start: 11000, points: 1024, latch: 1 };
    stored.settings.latch_ranges = vec![latch.clone()];
    let error = stored.plan(&request(r#"{"device_points": {"M": 11264}}"#)).unwrap_err();
    assert!(error.contains("点数を超えます"), "{error}");
    let kept = stored.plan(&request(r#"{"device_points": {"M": 16384}, "latch_ranges": []}"#)).unwrap();
    assert_eq!(kept.latch_ranges, [latch]);
}

#[test]
fn the_guide_checks_replaced_m_latches_against_the_new_points() {
    let load = || {
        let mut stored = Stored::load(&Archive::open(&sample()).unwrap()).unwrap();
        stored.settings.latch_ranges =
            vec![LatchRange { device: "M".into(), start: 2048, points: 16, latch: 1 }];
        stored
    };
    let replace = r#"{"device_points": {"M": 1024}, "latch_ranges": [{"device": "M", "start": 0, "points": 512, "latch": 1}]}"#;
    let target = guide::target(load(), &request(replace)).unwrap();
    assert_eq!(target.latch_ranges, [LatchRange { device: "M".into(), start: 0, points: 512, latch: 1 }]);
    // A range that stays is still a limit.
    let error = guide::target(load(), &request(r#"{"device_points": {"M": 1024}}"#)).unwrap_err();
    assert!(error.contains("点数を超えます"), "{error}");
}

#[test]
fn changed_records_keep_their_own_version() {
    // R04CPU projects hold 3401h and 340Ah under other versions than the rest.
    let mut cpu = Archive::open(&sample()).unwrap().read("CPU.PRM").unwrap();
    let mut at = cpu.len() - cpu_records(&cpu).unwrap().len();
    while cpu[at..at + 4] != [0xFF; 4] {
        let size = u32::from_le_bytes(cpu[at..at + 4].try_into().unwrap()) as usize * 2;
        let key = u16::from_le_bytes([cpu[at + 4], cpu[at + 5]]);
        cpu[at + 7] = if matches!(key, 0x3401 | 0x340A) { 2 } else { 1 };
        at += size;
    }
    let changes = BTreeMap::from([(0x3300, vec![0; 8]), (0x3401, vec![7; 8]), (0x3407, vec![9; 4])]);
    assert!(record_version(&cpu, 0x3407).is_err(), "the sample has no latch record");
    let changed = replace_records(&cpu, &changes).unwrap();
    for (key, version) in [(0x3300, 1), (0x3401, 2), (0x3407, 1), (0x340A, 2), (0x3C00, 1)] {
        assert_eq!(record_version(&changed, key).unwrap(), [0, version], "{key:04X}");
    }
}

#[test]
fn writes_only_to_the_verified_cpu() {
    let mut other = Archive::open(&sample()).unwrap();
    other.unit_id = "4098".into();
    let error = write_archive(&other, &request(r#"{"device_points": {"D": 20480}}"#)).unwrap_err();
    assert!(error.contains("R04CPUとR08ENCPUだけ"), "{error}");
}

#[test]
fn the_zr_latch_follows_the_file_register() {
    let register = |words: u32| {
        request(&format!(r#"{{"file_register": {{"file_name": "DATA", "words": {words}}}}}"#))
    };
    let (bytes, _) = write(&sample(), &register(4096)).unwrap();
    let small = Archive::from_bytes(bytes).unwrap();
    let (_, report) = write_archive(&small, &register(8192)).unwrap();
    let zr = LatchRange { device: "ZR".into(), start: 0, points: 8192, latch: 2 };
    assert_eq!(report.after.latch_ranges.last(), Some(&zr));
    assert!(report.changed_records.contains(&"CPU.PRM/0x3407".into()));
    assert!(report.changed_records.contains(&"W3PA/2045".into()));
}

fn states(archive: &Archive, json: &str) -> (Vec<(String, guide::StepState)>, guide::StepState) {
    let guide = guide::from_archive(archive, None, &request(json)).unwrap();
    (guide.steps.into_iter().map(|step| (step.value, step.state)).collect(), guide.conversion)
}

#[test]
fn the_guide_separates_unset_written_and_verified() {
    use guide::StepState::{CheckOnScreen, ToSet, Verified, Written};
    let source = Archive::open(&sample()).unwrap();
    let (before, conversion) = states(&source, EVERYTHING);
    assert_eq!(before.len(), 4 + 3 + 4 + 2 + 1);
    assert_eq!((before[0].clone(), conversion), (("100 Kワード".into(), ToSet), ToSet));
    assert!(before.contains(&("22K".into(), ToSet)));
    assert!(before.contains(&("0 ～ 3FF".into(), ToSet)));

    let (bytes, _) = write(&sample(), &request(EVERYTHING)).unwrap();
    let written = Archive::from_bytes(bytes).unwrap();
    let (after, conversion) = states(&written, EVERYTHING);
    assert!(after.iter().all(|(_, state)| *state == Written), "{after:?}");
    assert_eq!(conversion, ToSet);

    // The sample itself was converted and saved by GX Works3.
    let points = source_points(&source);
    let same = format!(r#"{{"device_points": {{"D": {points}, "L": 8192}}}}"#);
    let (saved, conversion) = states(&source, &same);
    assert_eq!(saved, [("18K".into(), Verified), ("8K".into(), CheckOnScreen)]);
    assert_eq!(conversion, CheckOnScreen, "nothing shows a conversion without the earlier project");
}

fn source_points(archive: &Archive) -> u32 {
    Stored::load(archive).unwrap().settings.device_points["D"]
}

#[test]
fn the_guide_asks_to_clear_leftover_latches_and_refuses_impossible_settings() {
    let (bytes, _) = write(&sample(), &request(EVERYTHING)).unwrap();
    let written = Archive::from_bytes(bytes).unwrap();
    let (steps, _) = states(&written, r#"{"latch_ranges": []}"#);
    assert_eq!(steps.len(), 2);
    assert!(steps.iter().all(|step| *step == ("設定なし".into(), guide::StepState::ToSet)));
    for (json, reason) in [
        (r#"{"device_points": {"X": 1024}}"#, "設定できません"),
        (r#"{"device_points": {"D": 1048576}}"#, "デバイスエリア"),
        (r#"{"latch_ranges": [{"device": "L", "start": 0, "points": 1, "latch": 1}]}"#, "ラッチ(2)だけ"),
        (
            r#"{"device_points": {"M": 1024}, "latch_ranges": [{"device": "M", "start": 2048, "points": 1, "latch": 1}]}"#,
            "点数を超えます",
        ),
        (
            r#"{"latch_ranges": [{"device": "T", "start": 0, "points": 9, "latch": 1}, {"device": "C", "start": 4, "points": 1, "latch": 1}, {"device": "T", "start": 8, "points": 1, "latch": 2}]}"#,
            "重なっています",
        ),
        ("{}", "項目がありません"),
    ] {
        let error = guide::from_archive(&written, None, &request(json)).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
}

/// `source` as if it had other settings before GX Works3 changed them to the present ones.
fn earlier(source: &Archive, json: &str, other_id: bool) -> Archive {
    let (bytes, _) = write_archive(source, &request(json)).unwrap();
    let archive = Archive::from_bytes(bytes).unwrap();
    if !other_id {
        return archive;
    }
    let cpu = archive.read("CPU.PRM").unwrap();
    let cpu = replace_records(&cpu, &BTreeMap::from([(0x3409, vec![1; 8])])).unwrap();
    Archive::from_bytes(archive.replace_template_member("CPU.PRM", &cpu).unwrap()).unwrap()
}

#[test]
fn only_a_changed_setting_id_shows_the_conversion() {
    use guide::StepState::{CheckOnScreen, ToSet, Verified};
    let source = Archive::open(&sample()).unwrap();
    let points = source_points(&source);
    let same = format!(r#"{{"device_points": {{"D": {points}}}, "latch_ranges": []}}"#);
    let check = |before: &Archive, json: &str| {
        let guide = guide::from_archive(&source, Some(before), &request(json)).unwrap();
        (guide.conversion, guide.only_requested_changes)
    };
    let latch = r#"{"latch_ranges": [{"device": "D", "start": 0, "points": 16, "latch": 1}]}"#;
    // The same D points and another latch range: 3409h stays, so nothing is shown.
    assert_eq!(check(&earlier(&source, latch, false), &same), (CheckOnScreen, Some(true)));
    let smaller = earlier(&source, r#"{"device_points": {"D": 1024}}"#, true);
    assert_eq!(check(&smaller, &same), (Verified, Some(true)));
    // Another project, or settings beyond the request.
    let other = earlier(&source, r#"{"device_points": {"D": 1024, "W": 1024}}"#, true);
    assert_eq!(check(&other, &same), (CheckOnScreen, Some(false)));
    assert_eq!(check(&smaller, r#"{"device_points": {"D": 1024}}"#), (ToSet, Some(false)));
}

/// `archive` with the latch ranges of `other` in both places that hold them.
fn with_latches_of(archive: &Archive, other: &Archive) -> Archive {
    let record = |archive: &Archive| {
        let cpu = archive.read("CPU.PRM").unwrap();
        let mut records = cpu_records(&cpu).unwrap();
        while let Some((key, value)) = next_cpu_record(&mut records).unwrap() {
            if key == 0x3407 {
                return value.to_vec();
            }
        }
        panic!("no latch record")
    };
    let item = |archive: &Archive| {
        latch_item(&Stored::load(archive).unwrap().settings.latch_ranges).unwrap()
    };
    let swap = |data: &[u8], old: &[u8], new: &[u8]| {
        assert_eq!(old.len(), new.len());
        let at = data.windows(old.len()).position(|window| window == old)?;
        Some([&data[..at], new, &data[at + old.len()..]].concat())
    };
    let cpu = swap(&archive.read("CPU.PRM").unwrap(), &record(archive), &record(other)).unwrap();
    let mut members = BTreeMap::from([("CPU.PRM".to_owned(), cpu)]);
    for (name, data) in w3pa_members(archive).unwrap() {
        if let Some(data) = swap(&data, &item(archive), &item(other)) {
            members.insert(name, data);
        }
    }
    assert_eq!(members.len(), 2);
    Archive::from_bytes(archive.replace_sheet_members(&members).unwrap()).unwrap()
}

#[test]
fn the_guide_covers_the_file_register_latch() {
    use guide::StepState::{CheckOnScreen, ToSet, Written};
    let register = |words: u32| {
        format!(r#"{{"file_register": {{"file_name": "FILEREG", "words": {words}}}}}"#)
    };
    let source = Archive::open(&sample()).unwrap();
    let small = earlier(&source, &register(1024), false);
    let large = earlier(&small, &register(2048), false);
    let leftover = with_latches_of(&large, &small);
    let last = |now: &Archive, before: Option<&Archive>| {
        let guide = guide::from_archive(now, before, &request(&register(2048))).unwrap();
        let step = guide.steps.into_iter().last().unwrap();
        (step.value, step.current.unwrap(), step.state)
    };
    let (whole, old) = ("0 ～ 2047".to_owned(), "0 ～ 1023".to_owned());
    assert_eq!(last(&source, None), (whole.clone(), "設定なし".into(), ToSet));
    assert_eq!(last(&small, None), (whole.clone(), old.clone(), ToSet));
    assert_eq!(last(&large, Some(&small)), (whole.clone(), whole.clone(), Written));
    assert_eq!(last(&leftover, Some(&small)), (whole, old.clone(), ToSet));
    assert_eq!(last(&leftover, None), (old.clone(), old, CheckOnScreen));
}

fn periodic() -> Archive {
    Archive::open(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/iec-periodic.gx3")).unwrap()
}

const SAVED: &str = include_str!("../../../../samples/iec-periodic/settings.json");

/// Every kind of trigger in another place than GX Works3 saved it.
const OTHERS: &str = r#"{"programs": {
    "FAST": {"fixed_scan": "2000ms"},
    "SLOW": {"fixed_scan": "0.5ms"},
    "ON_M50": {"event": {"elapsed": "250ms"}},
    "ON_WORD": {"event": {"elapsed": "65535s"}},
    "EVERY_1S": {"event": {"bit_on": "w01a.f"}}
}}"#;

#[test]
fn writes_triggers_and_returns_to_the_bytes_of_gx_works3() {
    let source = periodic();
    let (bytes, report) = write_archive(&source, &request(OTHERS)).unwrap();
    assert_eq!(report.changed_records, ["CPU.PRM/0x3700", "CPU.PRM/0x3701", "W3PA/3601"]);
    let changed = Archive::from_bytes(bytes).unwrap();
    let settings = Stored::load(&changed).unwrap().settings;
    let shown = serde_json::to_value(&settings.programs).unwrap();
    assert_eq!(shown["MAIN"], "scan");
    assert_eq!(shown["FAST"]["fixed_scan"], "2s");
    assert_eq!(shown["SLOW"]["fixed_scan"], "0.5ms");
    assert_eq!(shown["ON_M50"]["event"]["elapsed"], "250ms");
    assert_eq!(shown["ON_WORD"]["event"]["elapsed"], "65535s");
    assert_eq!(shown["EVERY_1S"]["event"]["bit_on"], "W1A.F");

    // GX Works3 saved the settings of the sample, so writing them again shows that the bytes are its own.
    let (bytes, _) = write_archive(&changed, &request(SAVED)).unwrap();
    let undone = Archive::from_bytes(bytes).unwrap();
    for member in source.members().iter().filter(|member| !member.is_dir) {
        assert!(source.read(&member.name).unwrap() == undone.read(&member.name).unwrap(), "{}", member.name);
    }
}

#[test]
fn writes_only_the_records_of_the_triggers_that_change() {
    let ask = |json: &str| write_archive(&periodic(), &request(json)).map(|(_, report)| report.changed_records);
    let fixed = ask(r#"{"programs": {"FAST": {"fixed_scan": "10ms"}}}"#);
    assert_eq!(fixed.unwrap(), ["CPU.PRM/0x3700", "W3PA/3601"]);
    let event = ask(r#"{"programs": {"ON_M50": {"event": {"bit_on": "SM400"}}}}"#);
    assert_eq!(event.unwrap(), ["CPU.PRM/0x3701", "W3PA/3601"]);
    let both = ask(r#"{"device_points": {"D": 20480}, "programs": {"FAST": {"fixed_scan": "10ms"}}}"#);
    assert_eq!(both.unwrap(), ["CPU.PRM/0x3401", "CPU.PRM/0x3700", "W3PA/2011", "W3PA/3601"]);
    assert!(ask(SAVED).unwrap_err().contains("同じ"));
    assert!(ask(r#"{"programs": {"EVERY_1S": {"event": {"elapsed": "1000ms"}}}}"#).unwrap_err().contains("同じ"));
}

#[test]
fn refuses_triggers_it_cannot_write_safely() {
    for (json, reason) in [
        (r#"{"programs": {"NONE": {"fixed_scan": "10ms"}}}"#, "プログラム設定にありません"),
        (r#"{"programs": {"MAIN": {"fixed_scan": "10ms"}}}"#, "種別が定周期ではありません"),
        (r#"{"programs": {"FAST": {"event": {"bit_on": "M1"}}}}"#, "種別がイベントではありません"),
        (r#"{"programs": {"FAST": {"fixed_scan": "61s"}}}"#, "0.5ms単位"),
        (r#"{"programs": {"ON_M50": {"event": {"bit_on": "L50"}}}}"#, "L50 の書込みは未対応"),
        (r#"{"programs": {"ON_M50": {"event": {"interrupt": "I50"}}}}"#, "割込みポインタ"),
        (r#"{"programs": {"ON_M50": {"event": {"bit_on": "M999999"}}}}"#, "点数"),
        (r#"{"programs": {"ON_M50": {"event": {"bit_on": "SM4096"}}}}"#, "点数"),
        // The trigger that stays, with fewer points than it needs.
        (r#"{"device_points": {"M": 1024}, "programs": {"ON_M50": {"event": {"bit_on": "M1024"}}}}"#, "点数"),
    ] {
        let error = write_archive(&periodic(), &request(json)).unwrap_err();
        assert!(error.contains(reason), "{json}: {error}");
    }
}

/// `periodic` as if ON_M50 cleared the outputs. No project saved by GX Works3 shows this so far.
fn clears_outputs() -> Archive {
    clears_outputs_of(&periodic())
}

fn clears_outputs_of(source: &Archive) -> Archive {
    let (name, data) = w3pa_members(source)
        .unwrap()
        .into_iter()
        .find(|(_, data)| w3pa_records(data).unwrap().iter().any(|own| own.0 == PROGRAM_ITEM))
        .unwrap();
    // Row 3 (ON_M50), field 512, one byte.
    let entry = [3, 0, 0, 2, 1, 0, 0, 0, 0];
    let at = data.windows(entry.len()).position(|own| own == entry).unwrap();
    let mut data = data;
    data[at + 8] = 1;
    Archive::from_bytes(source.replace_template_member(&name, &data).unwrap()).unwrap()
}

#[test]
fn an_unreadable_trigger_is_shown_and_kept() {
    let source = clears_outputs();
    let shown = serde_json::to_value(Stored::load(&source).unwrap().settings.programs).unwrap();
    assert_eq!(shown["ON_M50"]["execution_type"], "event");
    assert!(shown["ON_M50"]["unreadable"].as_str().unwrap().contains("クリアする"));
    let ask = |json: &str| write_archive(&source, &request(json));
    let error = ask(r#"{"programs": {"ON_M50": {"event": {"bit_on": "M51"}}}}"#).unwrap_err();
    assert!(error.contains("読み取れない"), "{error}");
    // The other programs can still be written.
    assert!(ask(r#"{"programs": {"EVERY_1S": {"event": {"bit_on": "M51"}}}}"#).is_ok());

    let (steps, _) = states(&source, r#"{"programs": {"ON_M50": {"event": {"bit_on": "M50"}}}}"#);
    use guide::StepState::{CheckOnScreen, Verified};
    assert_eq!(steps[0], ("イベント".into(), Verified));
    assert!(steps[1..].iter().all(|step| step.1 == CheckOnScreen), "{steps:?}");
}

#[test]
fn the_guide_shows_the_dialogs_of_the_triggers() {
    use guide::StepState::{ToSet, Verified, Written};
    let source = periodic();
    let (steps, _) = states(&source, SAVED);
    assert_eq!(steps.len(), 5 + 2 + 3 * 3);
    assert!(steps.iter().all(|step| step.1 == Verified), "{steps:?}");

    let (bytes, _) = write_archive(&source, &request(OTHERS)).unwrap();
    let written = Archive::from_bytes(bytes).unwrap();
    assert!(states(&written, OTHERS).0.iter().all(|step| step.1 == Written));
    let compared = guide::from_archive(&source, Some(&written), &request(SAVED)).unwrap();
    assert_eq!(compared.only_requested_changes, Some(true));
    let compared = guide::from_archive(&source, Some(&written), &request(r#"{"programs": {"FAST": {"fixed_scan": "50ms"}}}"#));
    assert_eq!(compared.unwrap().only_requested_changes, Some(false));

    // A change of the execution type, and a device that cannot be written: both by hand.
    let json = r#"{"programs": {"MAIN": {"fixed_scan": "10ms"}, "ON_M50": {"event": {"bit_on": "L50"}}}}"#;
    let guide = guide::from_archive(&source, None, &request(json)).unwrap();
    let rows: Vec<_> =
        guide.steps.iter().map(|step| (step.value.as_str(), step.current.as_deref().unwrap(), step.state)).collect();
    assert_eq!(
        rows,
        [
            ("定周期", "スキャン", ToSet),
            ("イベント", "イベント", Verified),
            ("10（単位 ms）", "設定なし", ToSet),
            ("ビットデータのON(TRUE)", "ビットデータのON(TRUE)", Verified),
            ("L50", "M50", ToSet),
            ("クリアしない", "クリアしない", Verified),
        ]
    );
    let text = guide.markdown();
    assert!(text.contains("プログラム設定 → プログラム設定 → プログラム設定 <詳細設定> → MAIN の「詳細設定情報」 → 定周期実行タイプ詳細設定"));
    assert!(!text.contains("ラッチ範囲設定"));
}

#[test]
fn a_trigger_needs_a_device_whose_points_are_known() {
    use guide::StepState::{CheckOnScreen, Verified};
    let ask = |device: &str| request(&format!(r#"{{"programs": {{"ON_M50": {{"event": {{"bit_on": "{device}"}}}}}}}}"#));
    // The sample has no file register.
    let error = write_archive(&periodic(), &ask("ZR0.0")).unwrap_err();
    assert!(error.contains("ZRの点数を読み取れず"), "{error}");
    let register = request(r#"{"file_register": {"file_name": "FR", "words": 1024}}"#);
    let (bytes, _) = write_archive(&periodic(), &register).unwrap();
    let with_register = Archive::from_bytes(bytes).unwrap();
    assert!(write_archive(&with_register, &ask("ZR1023.0")).is_ok());
    let error = write_archive(&with_register, &ask("ZR1024.0")).unwrap_err();
    assert!(error.contains("点数 1024 を超えます"), "{error}");
    assert!(write_archive(&periodic(), &ask("SW0.0")).is_ok());

    // Without the row of SW in the device points.
    let mut stored = Stored::load(&periodic()).unwrap();
    stored.devices.retain(|row| row.code != 0x31);
    let asked = ask("SW0.0");
    let after = stored.plan(&asked).unwrap();
    assert!(stored.check_programs(&asked, &after).unwrap_err().contains("SWの点数を読み取れず"));

    // A project that holds the trigger all the same: the screen has to show the rest.
    let trigger = Trigger::BitOn { device: "ZR0".into(), bit: Some(0) };
    let source = periodic();
    let cpu = source.read("CPU.PRM").unwrap();
    let new = BTreeMap::from([(3, parameters::encode_trigger(&trigger).unwrap())]);
    let ([programs, events], item) = parameters::with_triggers(&source, &cpu, &new).unwrap();
    let cpu = replace_records(&cpu, &BTreeMap::from([(PROGRAMS, programs), (EVENTS, events)])).unwrap();
    let mut members = BTreeMap::from([("CPU.PRM".to_owned(), cpu)]);
    for (name, data) in w3pa_members(&source).unwrap() {
        let records = w3pa_records(&data).unwrap();
        if records.iter().any(|own| own.0 == PROGRAM_ITEM) {
            let own = |own: &(u32, &[u8])| if own.0 == PROGRAM_ITEM { item.clone() } else { own.1.to_vec() };
            members.insert(name, records.iter().flat_map(own).collect());
        }
    }
    let held = Archive::from_bytes(source.replace_sheet_members(&members).unwrap()).unwrap();
    let (steps, _) = states(&held, r#"{"programs": {"ON_M50": {"event": {"bit_on": "ZR0.0"}}}}"#);
    let steps: Vec<_> = steps.iter().map(|step| step.1).collect();
    assert_eq!(steps, [Verified, Verified, CheckOnScreen, Verified]);
}

#[test]
fn an_unreadable_setting_leaves_the_comparison_and_the_conversion_open() {
    use guide::StepState::{CheckOnScreen, Verified};
    let source = clears_outputs();
    let points = source_points(&source);
    let before = earlier(&source, r#"{"device_points": {"D": 20480}}"#, true);
    let check = |json: &str| {
        let guide = guide::from_archive(&source, Some(&before), &request(json)).unwrap();
        let open = guide.markdown().contains("指定どおりかを確かめられません");
        (guide.conversion, guide.only_requested_changes, open)
    };
    assert_eq!(check(&format!(r#"{{"device_points": {{"D": {points}}}}}"#)), (Verified, Some(true), false));
    let event = r#""programs": {"ON_M50": {"event": {"bit_on": "M50"}}}"#;
    assert_eq!(check(&format!(r#"{{"device_points": {{"D": {points}}}, {event}}}"#)), (CheckOnScreen, None, true));
    // A setting that was not asked for, that cannot be read, and that is another one than before.
    let (bytes, _) = write_archive(&periodic(), &request(r#"{"programs": {"ON_M50": {"event": {"bit_on": "M51"}}}}"#)).unwrap();
    let other = clears_outputs_of(&Archive::from_bytes(bytes).unwrap());
    let other = earlier(&other, r#"{"device_points": {"D": 20480}}"#, true);
    let points = format!(r#"{{"device_points": {{"D": {points}}}}}"#);
    let guide = guide::from_archive(&source, Some(&other), &request(&points)).unwrap();
    assert_eq!((guide.conversion, guide.only_requested_changes), (CheckOnScreen, None));
    // Another difference still shows.
    assert_eq!(check(&format!("{{{event}}}")).1, Some(false));
}
