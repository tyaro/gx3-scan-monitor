use std::path::Path;

#[test]
fn unresolved_jump_is_reported_only_when_taken() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
    let mut ir = gx3sim_ir::read_ir(fixture).unwrap();
    let jump = &mut ir.rows[0].instructions[1];
    jump.operation = "CJ".into();
    jump.ld_operation = "CJ".into();
    jump.operands[0].operand = "P42".into();
    jump.operands[0].type_code = "p".into();
    jump.model = gx3sim_ir::ModelBinding::Bound {
        name: "jump".into(),
        version: "ld-jumps-provisional-1".into(),
        pulse: false,
    };
    for definitions in [0, 1, 2] {
        ir.rows[3].pointers = vec![("P42".into(), String::new()); definitions];
        let mut engine = gx3sim_engine::Engine::new(&ir).unwrap();
        // X0 is OFF for the first scan and rises in the second.
        engine.scan().unwrap();
        if definitions == 1 {
            engine.scan().unwrap();
        } else {
            assert_eq!(engine.scan().unwrap_err(), "jump_target_unresolved: P42");
        }
    }
}

#[test]
fn stop_latches_across_regular_and_profiled_scans() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
    let mut ir = gx3sim_ir::read_ir(fixture).unwrap();
    // X0 switches ON at 200 ms, after a completed initial scan.
    let coil = &mut ir.rows[0].instructions[1];
    coil.operation = "STOP".into();
    coil.ld_operation = "STOP".into();
    coil.operands.clear();
    coil.model = gx3sim_ir::ModelBinding::Bound {
        name: "cpu_stop".into(),
        version: "ld-stop-provisional-1".into(),
        pulse: false,
    };
    let mut engine = gx3sim_engine::Engine::new(&ir).unwrap();
    engine.scan().unwrap();
    assert!(engine.scan().unwrap_err().ends_with("cpu_stopped: STOP"));
    let stopped = engine.end_digest();
    assert_eq!(
        engine.scan_profiled().err().as_deref(),
        Some("cpu_stopped: STOP")
    );
    assert_eq!(engine.scan().unwrap_err(), "cpu_stopped: STOP");
    assert_eq!(engine.end_digest(), stopped);
}

#[test]
fn relay_matches_python_at_every_end() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    // Recorded by gx3reader --run-ir --end-digests with this fixture.
    let expected = [
        "531a0778df26764593f58802e775c49c996da57df20b169714d085898ff9793c",
        "fd79470b518ce647d9b64b91ec7d5878be79798d7c8e2f65211ce3ff6c646d10",
        "7ff1ddc0265d0f699f29abf3cf77db06d4a5b42ee8c398a8e6b171b4f3ac9d84",
        "145080e9566369b8c942a657cfebd9eb88c72323e134fd51f004c1fc0d36c533",
        "9f44cfdd0660c11abf7d5df66cd53275cf548f929d932d6434b030d20a113f5b",
        "6adc155409b3085c191b1bd5c21dec837b137ae50e3134076502d97a524e91fa",
        "6adc155409b3085c191b1bd5c21dec837b137ae50e3134076502d97a524e91fa",
        "6adc155409b3085c191b1bd5c21dec837b137ae50e3134076502d97a524e91fa",
    ];
    assert_eq!(ir.trial.scans, expected.len() as u64);
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
}

#[test]
fn nested_ecall_preserves_arguments_and_shared_edges() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/subroutine.json.gz");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    // Two call sites use the same edge cell. P901 forwards its FD0 to P902.
    let expected = [
        "5f87256a3166de0d1f8d306c3d293de7815ff616b19b394968ad7743b73b55a7",
        "aa0b8b15d8afdb02bfa276c924c1073a5134aa98baeb30878721ece8ade74234",
        "4f35fa96d37ae61a8a8159de50e90ca67b2214454690076f46cd77cab41fb8e4",
        "8e79e341a15239b84e82346dcef817732e8a3a69e23a1bccc369003d548422f8",
        "28282a9b399b6b9f06077e739a8f276e3d3b4c7f081150c4f478b85cc3a67ff4",
        "c02293f3b161ebe5c6394b5dd072acedef9a9d572785f433b0903c1a96c56406",
        "7e2fdc780086c746d07adaa88d642270739f601744c60002e6e13cfa1791e71f",
        "e820f746f9d8d6fe923cfb4672404d355a2d02ff0d43457653582ea4e906dbea",
    ];
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
}

#[test]
fn fbd_return_and_temporaries_preserve_the_mixed_schedule() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/native-fbd.json.gz");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    // Two FBD sheets exercise conditional RETURN, temporaries and contact edges.
    // The subsequent LD block observes the final state of the FBD sheets.
    let expected = [
        "69388bfec7b1dfd7ead33e7439aae5db71cde0154ab5d88278f557407a357317",
        "a3fdf0e164223485c9c108c03be711eccc02cda3bf761146e6f4dbdd013d359b",
        "a3fdf0e164223485c9c108c03be711eccc02cda3bf761146e6f4dbdd013d359b",
        "dc06ee4bfb83cbe4f5660e306d232c27daae8c416114c2cf6e04f6c9ce22bcb2",
        "619b80585a4d5176b71c4376101af82bf263b8823957b89d55276bb4215f9dd7",
        "6461f09cbb6ec3e8ae53d9d4f7862302a831930684af1169ba7bbb1d24f9957e",
        "0e7923da3320853e50a736aad0c44f5391058f21e5c611eebb2b043c67c68867",
        "0e7923da3320853e50a736aad0c44f5391058f21e5c611eebb2b043c67c68867",
    ];
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
    let mut profiled = gx3sim_engine::Engine::new(&ir).unwrap();
    for digest in expected {
        let profile = profiled.scan_profiled().unwrap();
        assert_eq!(
            profile.programs.keys().copied().collect::<Vec<_>>(),
            [(0, "FBD"), (0, "LD")]
        );
        assert_eq!(profiled.end_digest(), digest);
    }
}

#[test]
fn fbd_ld_fb_instances_preserve_work_arrays_jumps_and_edges() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ld-fb.json.gz");
    let mut ir = gx3sim_ir::read_ir(fixture).unwrap();
    // Two instances share the LD definition, with separate rising-edge state
    // and packed WORD arrays. The powered CJ skips the array writes.
    // R is the ZR of block 0 in the digest too.
    let expected = [
        "e7f565ea2f0a2b50e1035f9e2f6840b83c0aafd644b725231a3acc31f180ba78",
        "5a8eb4dfa6e297026e039078d366237ab1deabe28c4c40aca74a5c866519be42",
        "3b41675ec24251fd71279d42b1bb41031b0aa49fc9286a68d1c5736a6f0f5ca6",
        "e1c53fead7c6bf7b11a37a86fe31d9b970b85072dd660c5214efd232504e24b8",
        "e5f846dab4d8f605020bf0b87bf3ad9da3266d6eedecf913c530b0bc7187a30c",
        "ed69c40a77f173941f022dd80d3bb1c82336e1ae66adfde33965efc139c454b8",
    ];
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
    // A re-ordered body table still runs by saved row position, including CJ.
    ir.fbd
        .as_mut()
        .unwrap()
        .ld_fbs
        .get_mut("Absolute")
        .unwrap()
        .rows
        .reverse();
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
}

#[test]
fn ld_fb_call_runs_port_segments_with_separate_instance_timers() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ld-call.json.gz");
    let ir = gx3sim_ir::read_ir(fixture).unwrap();
    // Each call has an input grid, an input value, an output grid and an
    // output value. The two instances start and reset their timers separately. The second
    // coil goes on in scan 1 and counts the pulse of that scan, so its contact closes in scan 2.
    let expected = [
        "0a19aebc8d5b323b9a504f6579c6abcbccdef9ab9c389eeba533b59ffec2d646",
        "f11dbfd4df86a93fa34e7d35ca88332dc12a3894c76c51dc8784165b883abca6",
        "5694f7e2559742f17d5e3bf602d5dd30db34c9c65d8966661abba54ba1274f36",
        "856bdee3c28820cd8373b5b7ab1f3e606d365509f63ee4808317b71ab102ec64",
        "109c65ea1b1adf5a791743914496d7d22cfd15f29225447e76db4aa140fd1dcb",
        "109c65ea1b1adf5a791743914496d7d22cfd15f29225447e76db4aa140fd1dcb",
    ];
    assert_eq!(gx3sim_engine::run(&ir, expected.len()).unwrap(), expected);
}
