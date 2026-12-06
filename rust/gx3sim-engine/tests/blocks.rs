use std::path::Path;

#[test]
fn ld_and_fbd_overlapping_moves_match_python() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/block.json.gz");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    // Both overlap directions, a runtime LD count including zero, BMOVP
    // retrigger, and an FBD constant-count FMOV and overlapping BMOV.
    let expected = [
        "ddd35a54b1798e5b38c97184d6fda2b76ce4760d075e69d7b8c4c0e34f976c3e",
        "c9999906db01c207001b8d36bf1269abd927dee2d2c651249308e258f4d78f7f",
        "5ce361b78e62d603a03d86558b9c6be963604ced42dbf3db49a8e45397b4caa7",
        "5625ad47130a93cfb276a7faaac106fb418f3de180c7a1d218cc3efd74d20ee7",
        "2fe10ba57165d8a803a2f2e2f9f41fdf2ce21f2ac830ba9f06857aec76dbcddb",
        "72efa488c338258fe47c4b61f64efdfa6e352ce1d6a42875d7edf83d22c0cdcb",
        "72efa488c338258fe47c4b61f64efdfa6e352ce1d6a42875d7edf83d22c0cdcb",
        "72efa488c338258fe47c4b61f64efdfa6e352ce1d6a42875d7edf83d22c0cdcb",
    ];
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
}

#[test]
fn fbd_loops_use_signed_counts_and_run_independently_of_the_rung() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fbd-loop.json.gz");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    // FOR precedes the first contact. The count takes values 3, 0, -1, and 7.
    let expected = [
        "1340b61369f1a45a1d5b46313460320f18ba8552323c79c7b07b25a6e0814048",
        "985f13fd9ff71c1f3e2df985f14fc72d6449a9bc3ad7c255a3afd044e1507130",
        "07e3e155b1a7742b616e7bf0211ed9935e2518b0f0eb5f19ecba81db9a9f63ba",
        "53a2afbaadcb00050f014bdac74a44f672148a53addb47dfeb4ca6deeebc116f",
        "0aaea376b9657180eb95dfd1ef1bb980eeb9f3c5ae32949ea1fa75448a77c451",
    ];
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
}

#[test]
fn fbd_division_propagates_a_powered_zero_divisor_under_stop_policy() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fbd-divzero.json.gz");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    assert_eq!(ir.trial.operation_error, "stop");
    let mut engine = gx3sim_engine::Engine::new(&ir).unwrap();
    engine.scan().unwrap();
    let error = engine.scan().unwrap_err();
    assert!(
        error.contains("MIL 2") && error.contains("division_by_zero"),
        "{error}"
    );
}

#[test]
fn fbd_word_logic_and_bit_operations_match_python() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fbd-words.json.gz");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    // In-place and three-operand word logic. TEST, BRST and SFR operate
    // at bit 4, 15 and 0, followed by the OFF condition at index 16.
    let expected = [
        "868a8c2f268309359bf19468e91a7e2fca3f0bff0b38bc92844ff3d029c73ea2",
        "00076cee413f5dd0469a5eacbd53781014747102ad1ab36c93afd39717b8183e",
        "c5cb98f916700b979b1ce9f3ef122356a8ba25c82e2984db6a63819a9a55a6f6",
        "6d883879a6cd48d658910954515ec3e704bdc78f997753a4d326948acecee5f0",
        "6d883879a6cd48d658910954515ec3e704bdc78f997753a4d326948acecee5f0",
    ];
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
}

#[test]
fn ld_and_fbd_share_cpu_pointers_and_known_bits() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pointer-mixed.json.gz");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    // LD sets and copies the address, then FBD offsets the copy, stores through
    // it, and changes bits both in the pointee and in the original pointer.
    let expected = [
        "e69d2bb8a91b42494894c81a3587da87f28c55292cbfe6f2eb7e00fff3a91ba6",
        "7ab5edf1a3f6b54b9b3acbb38eb1843639b2fe10c4a94a593bb5cfd25a44a9b5",
        "043ef3bab67611c6b06e50fc162db93616018271f119441ba736730f32c17b5d",
        "9cf9bb139436ee46bc78ba633aa88332f3cd818dda0b927f2a523f96f2bc5c97",
        "9cf9bb139436ee46bc78ba633aa88332f3cd818dda0b927f2a523f96f2bc5c97",
        "435152e25017a86e1bf17f6f653cd6e8750373a1903a196350c7b70f045b9b06",
    ];
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
}
