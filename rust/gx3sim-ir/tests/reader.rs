use flate2::write::GzEncoder;
use flate2::Compression;
use gx3sim_ir::{read_ir, read_json};
use serde_json::{json, Value};
use std::io::Write;

fn v1() -> Value {
    json!({
        "format": "gx3reader.ld-trial", "version": 1, "model_versions": [],
        "source": { "name": "試走", "sha256": "a".repeat(64), "tree_sha256": null },
        "trial": { "initial": "zero", "control_system": false, "clock": [2026, 11, 26, 12, 0, 0, 4],
                   "indeterminate": "stop", "operation_error": "skip", "scans": 2,
                   "scan_ms": 200, "inputs": [], "timed_inputs": [] },
        "plan": { "sheets": [{ "key": ["body", "1"], "language": "LD", "program_position": 1,
                               "block_position": 0, "program_name": "P", "block_name": null }],
                  "not_run": [], "other_languages": {}, "skipped_programs": [] },
        "rows": [{ "key": ["body", "1"], "stop": "ld_row_unavailable" }],
        "labels": { "declarations": {}, "fb_tables": [], "member_locations": [], "member_at": [] },
        "timer_limits": null, "subroutines": null, "units": null
    })
}

fn parse(doc: &Value) -> Result<gx3sim_ir::TrialIr, String> {
    read_json(serde_json::to_vec(doc).unwrap().as_slice())
}

#[test]
fn distinguish_legacy_cpu_identity_from_unresolved_and_configured_models() {
    let mut doc = v1();
    assert_eq!(
        parse(&doc).unwrap().source.cpu_model.as_deref(),
        Some("R04CPU")
    );
    doc["source"]["cpu_model"] = Value::Null;
    assert_eq!(parse(&doc).unwrap().source.cpu_model, None);
    doc["source"]["cpu_model"] = json!("R08PCPU");
    assert_eq!(
        parse(&doc).unwrap().source.cpu_model.as_deref(),
        Some("R08PCPU")
    );
}

#[test]
fn load_plain_v1_and_gzip_v2_with_initial_state() {
    let mut doc = v1();
    assert_eq!(parse(&doc).unwrap().trial.scans, 2);
    doc["version"] = json!(2);
    doc["format"] = json!("gx3reader.trial");
    doc["trial"]["initial"] = json!("dm+labels");
    doc["initial_state"] = json!({
        "words": [["D", 5, [16, 0]], ["D", 10000, [7]]], "bits": [],
        "labels": {"declarations": [[["10", -1], "7"]], "individual": [],
                   "ambiguous": [], "device_assigned": []},
        "timers": [["T0", 7, ["D5", "A16"]]]
    });
    let path = std::env::temp_dir().join(format!("gx3sim-ir-test-{}.json.gz", std::process::id()));
    let file = std::fs::File::create_new(&path).unwrap();
    let mut gzip = GzEncoder::new(file, Compression::fast());
    gzip.write_all(&serde_json::to_vec(&doc).unwrap()).unwrap();
    gzip.finish().unwrap();
    let ir = read_ir(&path);
    std::fs::remove_file(path).unwrap();
    assert_eq!(ir.unwrap().initial_state.unwrap().words[0].2, [16, 0]);
    doc["initial_state"]["words"][1][1] = json!(6);
    assert!(parse(&doc).unwrap_err().contains("overlapping"));
}

#[test]
fn reject_inconsistent_versions_and_rows() {
    let mut doc = v1();
    doc["version"] = json!(2);
    assert!(parse(&doc).is_err());
    doc["version"] = json!(1);
    doc["rows"][0]["instructions"] = json!([]);
    assert!(parse(&doc).is_err());
    doc["rows"][0] = json!({ "key": ["body", "1"], "position": 0, "mil_member": "MIL",
        "pointers": [], "instructions": [{ "kind": "branch", "cell": "a", "operation": "MPS",
            "ld_category": "", "ld_operation": "", "logic_type": "", "condition": "", "operands": [],
            "model": {"name": "branch", "version": "ld-contacts-provisional-1", "pulse": false} }] });
    assert!(parse(&doc).unwrap_err().contains("model_versions"));
    doc["model_versions"] = json!(["ld-contacts-provisional-1"]);
    assert!(parse(&doc).is_ok());
    doc["model_versions"] = json!(["ld-contacts-provisional-2"]);
    doc["rows"][0]["instructions"][0]["model"]["version"] = json!("ld-contacts-provisional-2");
    assert!(parse(&doc)
        .unwrap_err()
        .contains("unsupported model version"));
}

#[test]
fn typed_fbd_bindings_follow_their_mil_and_plan() {
    use flate2::read::GzDecoder;
    use gx3sim_ir::fbd::MilEntry;
    let wire = include_bytes!("fixtures/typed_fbd.json.gz");
    let doc: Value = serde_json::from_reader(GzDecoder::new(&wire[..])).unwrap();
    let ir = parse(&doc).unwrap();
    let section = ir.fbd.unwrap();
    let row = &section.sheets[0].row;
    assert!(matches!(row.entries[1], MilEntry::Annotation(_)));
    let call = &row.binding.functions[0];
    assert_eq!(call.model.as_ref().unwrap().name, "ADD");
    assert_eq!(call.sources[1], (2, "D1".into(), 4));
    assert_eq!(section.returns[0].1, "after_last_sheet");

    let mut bad = doc.clone();
    bad["fbd"]["sheets"][0]["binding"]["functions"][0]["sources"][1][2] = json!(3);
    assert!(parse(&bad).unwrap_err().contains("port move"));
    let mut bad = doc.clone();
    bad["fbd"]["sheets"][0]["entries"][2]["position"] = json!(2);
    assert!(parse(&bad).unwrap_err().contains("MIL positions"));
    let mut bad = doc.clone();
    bad["fbd"]["returns"][0][1] = json!("return_destination_missing");
    assert!(parse(&bad).unwrap_err().contains("return destinations"));
    let mut bad = doc;
    bad["fbd"]["ld_fbs"]["missing"] = json!({"table":"1","rows":[["no-body", "no-row"]]});
    assert!(parse(&bad).unwrap_err().contains("LD body rows"));
}
