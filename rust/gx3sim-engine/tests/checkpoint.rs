use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, DeviceWrite, ScanRunner};
use gx3sim_engine::Engine;
use std::path::Path;

fn fixture(name: &str) -> gx3sim_ir::TrialIr {
    gx3sim_ir::read_ir(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

#[test]
fn restored_cpus_resume_each_end_and_manual_memory() {
    for name in [
        "relay.json",
        "native-fbd.json.gz",
        "subroutine.json.gz",
        "pointer-mixed.json.gz",
        "ld-fb.json.gz",
    ] {
        let doc = fixture(name);
        let mut running = ScanRunner::new(Engine::new(&doc).unwrap());
        let mut restarted = ScanRunner::new(Engine::new(&doc).unwrap());
        let ranges = [DeviceRange {
            area: "D".into(),
            start: 700,
            points: 2,
            unit: AccessUnit::Word,
        }];
        for scan in 0..doc.trial.scans.min(8) as usize {
            let input = if scan == 1 {
                vec![DeviceWrite {
                    area: "D".into(),
                    start: 700,
                    values: vec![0x8000, 19],
                    unit: AccessUnit::Word,
                }]
            } else {
                Vec::new()
            };
            let (end, observed) = running.scan_observed_with_inputs(&input, &ranges).unwrap();
            let (resumed, reads) = restarted
                .scan_observed_with_inputs(&input, &ranges)
                .unwrap();
            assert_eq!((end.scan, &observed), (resumed.scan, &reads), "{name}");
            assert_eq!(
                running.end_digest().unwrap(),
                restarted.end_digest().unwrap(),
                "{name}"
            );
            restarted =
                ScanRunner::from_checkpoint(&doc, &restarted.checkpoint().unwrap()).unwrap();
            assert_eq!(restarted.scan_number(), scan + 1);
            assert_eq!(restarted.observe_end(&ranges).unwrap(), observed);
            assert_eq!(
                restarted.end_digest().unwrap(),
                running.end_digest().unwrap(),
                "{name}"
            );
        }
    }
}

#[test]
fn rejects_missing_end_and_external_writes() {
    let doc = fixture("relay.json");
    let mut runner = ScanRunner::new(Engine::new(&doc).unwrap());
    assert!(runner.checkpoint().is_err());
    runner.scan().unwrap();
    let bytes = runner.checkpoint().unwrap();
    assert!(ScanRunner::from_checkpoint(&doc, &bytes[..bytes.len() - 1]).is_err());
    let mut trailing = bytes;
    trailing.push(0);
    assert!(ScanRunner::from_checkpoint(&doc, &trailing).is_err());
    runner
        .io()
        .accept(&[DeviceWrite {
            area: "M".into(),
            start: 0,
            values: vec![1],
            unit: AccessUnit::Bit,
        }])
        .unwrap();
    assert!(runner.checkpoint().is_err());
    runner.scan().unwrap();
    assert!(runner.checkpoint().is_err());
}
