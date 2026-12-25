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
    "file_register": {"file_name": "FILEREG", "words": 65536}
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
    let mut stored = Stored::load(&Archive::open(&sample()).unwrap()).unwrap();
    stored.latches = vec![(0x20, 1024, 11000)];
    let error = stored.plan(&request(r#"{"device_points": {"D": 11264}}"#)).unwrap_err();
    assert!(error.contains("ラッチ範囲"), "{error}");
    assert!(stored.plan(&request(r#"{"device_points": {"D": 12288}}"#)).is_ok());
}
