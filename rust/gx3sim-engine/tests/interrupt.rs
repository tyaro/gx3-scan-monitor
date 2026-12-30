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

#[test]
fn a_block_selected_in_an_interrupt_ends_with_the_interrupt() {
    use serde_json::json;
    // GX Works3 1.130 (CPU simulator): I31 entered in block 1, ran RSET K0, and the scan went on in block 1.
    let end = |operation: &str, model: &str, version: &str| {
        json!({"kind": "data", "operation": operation, "cell": "0,0", "ld_category": "cl", "ld_operation": operation,
            "logic_type": "", "condition": "a", "operands": [], "model": {"name": model, "version": version, "pulse": false}})
    };
    let contact = json!({"kind": "data", "operation": "A", "cell": "0,0", "ld_category": "ct", "ld_operation": "a",
        "logic_type": "l", "condition": "a", "operands": [{"operand": "SM400", "type": "Abl"}],
        "model": {"name": "contact", "version": "ld-contacts-provisional-1", "pulse": false}});
    let rset = |block: i32| {
        json!({"kind": "data", "operation": "RSET", "cell": "1,0", "ld_category": "cl", "ld_operation": "RSET",
            "logic_type": "", "condition": "a",
            "operands": [{"operand": format!("c{{s=K_1:v={block}:si=s}}"), "type": "A16"}],
            "model": {"name": "file_register_block", "version": "ld-file-register-provisional-1", "pulse": false}})
    };
    for (inside, stops) in [(0, false), (2, true)] {
        let rows = [
            vec![contact.clone(), rset(1)],
            vec![end("FEND", "program_end", "ld-loops-provisional-1")],
            vec![contact.clone(), rset(inside)],
            vec![end("IRET", "program_control", "ld-r08p-program-control-provisional-1")],
        ];
        let key = |n: usize| json!(["B", format!("r{n}")]);
        let sheets: Vec<_> = (0..rows.len())
            .map(|n| json!({"program_position": 1, "program_name": "TEST", "block_name": "LD", "key": key(n),
                "block_position": 0, "language": "LD"}))
            .collect();
        let rows: Vec<_> = rows.into_iter().enumerate()
            .map(|(n, instructions)| {
                let pointers = if n == 2 { json!([["d{s=I:a=29:vt=nn}", "0,0"]]) } else { json!([]) };
                json!({"key": key(n), "position": n, "mil_member": "", "pointers": pointers, "instructions": instructions})
            })
            .collect();
        let doc = json!({"format": "gx3reader.ld-trial", "version": 1,
            "model_versions": ["ld-contacts-provisional-1", "ld-file-register-provisional-1", "ld-loops-provisional-1",
                "ld-r08p-program-control-provisional-1"],
            "source": {"name": "RSET in an interrupt", "sha256": "0".repeat(64), "tree_sha256": null},
            "trial": {"initial": "zero", "control_system": false, "clock": [2026, 11, 26, 12, 0, 0, 4],
                "indeterminate": "stop", "operation_error": "stop", "scans": 2, "scan_ms": 10, "inputs": [], "timed_inputs": []},
            "plan": {"sheets": sheets, "not_run": [], "other_languages": {}, "skipped_programs": []},
            "rows": rows, "subroutines": null, "timer_limits": null, "units": null,
            "labels": {"declarations": {}, "fb_tables": [], "member_locations": [], "member_at": []}});
        let doc = gx3sim_ir::read_json(doc.to_string().as_bytes()).unwrap();
        let mut engine = Engine::new(&doc).unwrap();
        engine.configure_register_file("3:FILEREG".into(), 65536);
        engine.scan().unwrap();
        let before = engine.end_digest(); // SD312 is 1.
        let result = engine.run_interrupt("TEST", 29);
        if stops {
            assert!(result.unwrap_err().contains("file_register_block_range: 2"));
        } else {
            assert!(result.unwrap());
            assert_eq!(engine.end_digest(), before);
        }
    }
}
