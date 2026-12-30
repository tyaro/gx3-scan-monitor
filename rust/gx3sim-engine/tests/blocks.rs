use std::path::Path;

#[test]
fn ld_and_fbd_overlapping_moves_match_python() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/block.json.gz");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    // Both overlap directions, a runtime LD count including zero, BMOVP
    // retrigger, and an FBD constant-count FMOV and overlapping BMOV.
    // R is the ZR of block 0 in the digest too.
    let expected = [
        "47009e613f8c15ab3b9a3108049a1bef71c9b6b52f6100b70f5042db38afa630",
        "7ca553d1d8df2756cab04f47041235ff84c639eab7c01ec4f80530e57178cf16",
        "be6451301b0b17616aea15d8979b849e9e7d26be1e0d5ef2eed6e1bba84f1b8e",
        "0e4a7e41f4d712ca75acdae304678d2c34baa36f2653de88f4e0677cc44fd635",
        "ead333a31e9d094f754628414b3bfdd8129f32bb37c42d2a5322c7435fdb0d93",
        "debbf7012868f93e56e18eb99bc5a6573242784c1a269d7e3f3a4196b7c2eeaa",
        "debbf7012868f93e56e18eb99bc5a6573242784c1a269d7e3f3a4196b7c2eeaa",
        "debbf7012868f93e56e18eb99bc5a6573242784c1a269d7e3f3a4196b7c2eeaa",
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
    // R is the ZR of block 0 in the digest too.
    let expected = [
        "251b059f39c5fbcf0ab634efc57a86fcc5d79fd2e634a01ccefc52aa6c31254a",
        "f8a4f476a8c1c8852a97a6208cda3dfde6948022b283a5209bfd4d1fe7238252",
        "3b22a2bc5158e7574d5c5c095ebadf698d8c9a2e6c6c300eb8faa8eb19fac92d",
        "e450c73eccacf6e78b3f7a0c8d046f313fa77dab42c8474a717648ef7c021adf",
        "e450c73eccacf6e78b3f7a0c8d046f313fa77dab42c8474a717648ef7c021adf",
        "95dd810cbcc53cffbea738793e9611b848806f0f4f94ad1965004fd3328ede50",
    ];
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
}
