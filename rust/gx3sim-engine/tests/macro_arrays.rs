//! Whole arrays given to an FB, with the values of the CPU simulator of GX Works3 (1.130, R08EN).

use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, ScanRunner};
use gx3sim_engine::Engine;
use gx3sim_ir::TrialIr;
use std::path::Path;

/// P_ARGM calls four FBs of the macro type, and P_ARGS the same four of the subroutine type: arrays of BOOL and of a
/// structure as a VAR_IN_OUT, and arrays of STRING and of BOOL as an input and an output. Each body also uses the
/// devices of its arguments, to tell a copy from the variable itself.
fn project() -> TrialIr {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/macro-array-ports.json.gz");
    gx3sim_ir::read_ir(fixture).unwrap()
}

#[test]
fn a_macro_fb_works_on_the_arrays_given_to_it_and_a_subroutine_fb_on_copies() {
    let mut runner = ScanRunner::new(Engine::new(&project()).unwrap());
    let of_macro = [
        // VAR_IN_OUT of BOOL: what the body reads through the argument and through the device, then the four relays.
        1, 1, 1, 1, 1, 1, //
        // VAR_IN_OUT of a structure, then its four words.
        99, 5, 99, 2, 3, 5, //
        // STRING: the length of "AB" and the word "XY", then the input and the output.
        2, 22872, 16961, 0, 0, 66, 0, 0, 67, 0, 0, 22872, 0, 0, //
        // BOOL as an input and an output.
        1, 1, 1, 1, 1, 1, 1, 0,
    ];
    let of_subroutine = [
        2, 2, 2, 1, 1, 1, //
        1, 4, 1, 2, 3, 5, //
        1, 68, 16961, 0, 0, 66, 0, 0, 0, 0, 0, 22872, 0, 0, //
        2, 2, 1, 2, 1, 2, 1, 0,
    ];
    let ranges = [3330, 3364].map(|start| DeviceRange { area: "D".into(), start, points: 34, unit: AccessUnit::Word });
    for _ in 0..3 {
        let (_, values) = runner.scan_observed(&ranges).unwrap();
        assert_eq!(values, [Ok(of_macro.to_vec()), Ok(of_subroutine.to_vec())]);
    }
}

/// `uStr(cTbl := tStrM, cCopy => tStrM, ...)`, with cCopy retained and so copied after the body: it would undo what the
/// body wrote in tStrM itself. GX Works3 has not been compared.
#[test]
fn a_string_array_copied_back_must_not_change_one_that_the_body_works_on() {
    let run = |same: bool| {
        let mut ir = project();
        let mut bodies = ir.st.as_mut().unwrap().iter_mut().filter_map(|sheet| sheet.body.as_mut());
        let body = bodies.find(|body| body.name == "P_ARGM").unwrap();
        let call = body.calls.as_mut().unwrap().calls.iter_mut().find(|call| call.fb_type == "FB_STRM").unwrap();
        let input = call.arguments.iter().find(|port| port.formal_name == "cTbl").unwrap().actual_operand.clone();
        let output = call.arguments.iter_mut().find(|port| port.formal_name == "cCopy").unwrap();
        output.formal_class = "VAR_OUTPUT_RETAIN".into();
        if same {
            output.actual_operand = input.clone();
            body.labels.iter_mut().find(|label| label.0 == output.start).unwrap().2 = input;
        }
        let row = output.formal_row;
        let table = call.callee_table.clone();
        let classes = ir.fbd.as_mut().unwrap().table_classes.get_mut(&table).unwrap();
        classes.iter_mut().find(|(own, _)| *own == row).unwrap().1 = "VAR_OUTPUT_RETAIN".into();
        Engine::new(&ir).unwrap().scan().map(|_| ())
    };
    run(false).unwrap();
    let error = run(true).unwrap_err();
    assert!(error.contains("fb_direct_argument_overlap"), "{error}");
}
