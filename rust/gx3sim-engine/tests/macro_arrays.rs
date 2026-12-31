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

/// P_ARGM from D3342, the first word of its STRING call: LEN(cTbl[0]), the word at cCopy[1], then the input (D720) and
/// the output (D726). `retained` makes the output one that is copied after the body, and `same` gives it the input's
/// array. `element` is written into the words of cCopy[0] before the call, which the body leaves alone.
fn string_call(retained: bool, same: bool, element: [u16; 3]) -> Result<Vec<u16>, String> {
    let mut ir = project();
    let mut bodies = ir.st.as_mut().unwrap().iter_mut().filter_map(|sheet| sheet.body.as_mut());
    let body = bodies.find(|body| body.name == "P_ARGM").unwrap();
    for (device, value) in ["D726", "D727", "D728"].into_iter().zip(element) {
        let assigns = |node: &&mut gx3sim_ir::st::StNode| node.kind == "assign" && node.children[0].value == device;
        body.statements.iter_mut().find(assigns).unwrap().children[1].value = value.to_string();
    }
    let call = body.calls.as_mut().unwrap().calls.iter_mut().find(|call| call.fb_type == "FB_STRM").unwrap();
    let input = call.arguments.iter().find(|port| port.formal_name == "cTbl").unwrap().actual_operand.clone();
    let output = call.arguments.iter_mut().find(|port| port.formal_name == "cCopy").unwrap();
    if same {
        output.actual_operand = input.clone();
        body.labels.iter_mut().find(|label| label.0 == output.start).unwrap().2 = input;
    }
    if retained {
        output.formal_class = "VAR_OUTPUT_RETAIN".into();
        let row = output.formal_row;
        let table = call.callee_table.clone();
        let classes = ir.fbd.as_mut().unwrap().table_classes.get_mut(&table).unwrap();
        classes.iter_mut().find(|(own, _)| *own == row).unwrap().1 = "VAR_OUTPUT_RETAIN".into();
    }
    let range = DeviceRange { area: "D".into(), start: 3342, points: 14, unit: AccessUnit::Word };
    let (_, mut values) = ScanRunner::new(Engine::new(&ir).unwrap()).scan_observed(&[range])?;
    values.remove(0)
}

/// With one array for cTbl and a retained cCopy, the copy after the body would undo what the body wrote in it. GX Works3
/// has not been compared.
#[test]
fn a_string_array_copied_back_must_not_change_one_that_the_body_works_on() {
    string_call(true, false, [67, 0, 0]).unwrap();
    let error = string_call(true, true, [67, 0, 0]).unwrap_err();
    assert!(error.contains("fb_direct_argument_overlap"), "{error}");
}

/// The body writes "AB" at D720, which is cTbl[0], and 'XY' to cCopy[1], which is at D723 when both are one array.
#[test]
fn one_string_array_for_two_arguments_keeps_what_the_body_writes_through_each() {
    let values = string_call(false, true, [67, 0, 0]).unwrap();
    assert_eq!(values, [2, 68, 16961, 0, 0, 22872, 0, 0, 67, 0, 0, 68, 0, 0]);
}

/// The words of an element need not be a text: STRING[4] without a NUL in its five bytes.
#[test]
fn an_element_that_the_body_leaves_alone_may_hold_no_text() {
    let values = string_call(false, false, [0x4241, 0x4443, 0x0045]).unwrap();
    assert_eq!(values, [2, 22872, 16961, 0, 0, 66, 0, 0, 0x4241, 0x4443, 0x0045, 22872, 0, 0]);
}
