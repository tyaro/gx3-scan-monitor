use gx3sim_engine::{Engine, RedundantPair};
use gx3sim_ir::read_ir;
use std::path::Path;

#[test]
fn saved_redundancy_rows_match_both_python_cpu_memories_at_every_end() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/redundancy");
    let engine =
        |side| Engine::new(&read_ir(folder.join(format!("cpu-{side}.json.gz"))).unwrap()).unwrap();
    let mut pair = RedundantPair::new(engine(0), engine(1));
    let expected: Vec<(usize, bool, usize, [String; 2])> =
        serde_json::from_str(include_str!("fixtures/redundancy/end-digests.json")).unwrap();
    for (scan, (issuer, tracking, control, digests)) in expected.into_iter().enumerate() {
        pair.tracking = tracking;
        pair.scan(issuer).unwrap();
        assert_eq!(pair.control_side(), control, "scan {}", scan + 1);
        for (index, digest) in digests.iter().enumerate() {
            assert_eq!(
                &pair.side(index).unwrap().end_digest(),
                digest,
                "side {index} at scan {}",
                scan + 1
            );
        }
    }
}
