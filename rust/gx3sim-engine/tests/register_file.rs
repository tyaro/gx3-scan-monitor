use gx3sim_engine::Engine;
use gx3sim_ir::read_ir;
use std::path::Path;

#[test]
fn configured_qdr_reads_and_writes_both_bytes_of_the_same_zr_word() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cpu_registers");
    let doc = read_ir(root.join("file-bytes.json.gz")).unwrap();
    let mut engine = Engine::new(&doc).unwrap();
    engine.configure_register_file("3:設備".into(), 4);
    let expected: Vec<String> =
        serde_json::from_str(include_str!("fixtures/cpu_registers/end-digests.json")).unwrap();
    for hash in expected {
        engine.scan().unwrap();
        assert_eq!(engine.end_digest(), hash);
    }
}
