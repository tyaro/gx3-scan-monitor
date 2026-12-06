use gx3sim_engine::Engine;
use gx3sim_ir::read_ir;
use std::path::Path;

#[test]
fn interrupt_returns_and_individual_mask_blocks_delivery() {
    // Converted I29 body and IRET. The SIMASK enable operand is a device
    // driven to zero and one on successive scans.
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/program_control/interrupt.json.gz");
    let doc = read_ir(fixture).unwrap();
    let mut engine = Engine::new(&doc).unwrap();
    engine.scan().unwrap();
    let before = engine.end_digest();
    assert!(!engine.run_interrupt("TEST", 29).unwrap());
    assert_eq!(engine.end_digest(), before);
    engine.scan().unwrap();
    let before = engine.end_digest();
    assert!(engine.run_interrupt("TEST", 29).unwrap());
    assert_ne!(engine.end_digest(), before);
    assert!(engine
        .run_interrupt("TEST", 1024)
        .unwrap_err()
        .contains("interrupt_pointer_out_of_range"));
}
