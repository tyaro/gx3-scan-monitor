use gx3sim_ir::{read_ir, Input, InputValue, TrialIr};
use std::path::Path;

fn fixture() -> TrialIr {
    read_ir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/integer.json.gz")).unwrap()
}

#[test]
fn signed_arithmetic_and_conversions_match_python_each_scan() {
    // The Python-exported fixture includes wrapping 16- and 32-bit operations,
    // negative sign extension, narrowing, and a held and retriggered +P.
    let expected = [
        "f7a690604a7a50781f219381e1ba65d97049c060208ffe80b676f4404fc6b895",
        "0854eceb062f911f5a2f3ea4e7b711f43d2fe410cb05f9aa1f6d9beff3e99140",
        "50a04be2a912322b0140094b31a44a9e73d9eade577feef3039151ac8b70facb",
        "ddafc484a05ff59d408d09c4ee3d30a38eb79cabd226e955332f6816a6fe2da8",
        "cd6f5d08d435adae5f5f4ddb38bf78f8a37115b6e2dc3b28eb8fcb4fbc8e4b33",
        "7e0ab61dbbe10d6259406a5d0b96a64367610185e843cac16853e00e915f3ea6",
        "162693a690a31c4f92dd241c8bf3269cd9ff377c21f7df1e3e4700ac8bfba5dc",
        "c6be0ff467db53361c8c64e40f7ffe73b4e645aa306097c80d82a201414a259d",
    ];
    assert_eq!(
        gx3sim_engine::run(&fixture(), expected.len()).unwrap(),
        expected
    );
}

#[test]
fn narrowing_outside_the_signed_range_stops_under_skip_policy() {
    for value in [-32769, 32768] {
        let mut doc = fixture();
        let op = doc
            .rows
            .iter_mut()
            .flat_map(|row| &mut row.instructions)
            .find(|i| i.ld_operation == "DINT2INT")
            .unwrap();
        op.operands[0].operand = "D30".into();
        doc.trial.inputs.push(Input {
            operand: "D30".into(),
            type_code: "A32s".into(),
            value: InputValue::Integer(value),
        });
        let expected = format!("conversion_out_of_range: {value} to A16s");
        assert!(gx3sim_engine::run(&doc, 1).unwrap_err().contains(&expected));
    }
}

#[test]
fn four_word_multiply_and_quotient_remainder_match_python() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wide.json.gz");
    let mut doc = read_ir(path).unwrap();
    // Both signs, clipped LIMIT results, pulse counts, and two scans where
    // each width of divide skips its write and sets the CPU error registers.
    let expected = [
        "f09ccf59207b9baeb576924047f9d1fa9e2cc00728beeedc4c536763d84ce330",
        "7fc741e3736b68a3ab2024219453c5ae7138d63fee14ffcf0639b95678720aee",
        "c63bed8b458369811bb6d8523509bb50c57037cfb8bcc8b156d044fc13d8a235",
        "9d3c932329989f294a0e9cc92f128521a698ed2b20d4ae146359842f79873515",
        "78d12b61f7a96a873e83e43fc7113504fd453d25f287e1b1c483f929b6fb302e",
        "d4639b2c5e91c45e4ab33500c11bec3a9783c9e65d3ae80f04673d7c5cece6fb",
        "57570985742b7927e717ff003781ab0b94061802650ccb1c354688e6c28c4e3c",
        "01e6c12419e240450b7f8c201e1bffe07bc3745e4878e3043baf344690680724",
    ];
    assert_eq!(gx3sim_engine::run(&doc, expected.len()).unwrap(), expected);
    let divisor = doc
        .trial
        .inputs
        .iter_mut()
        .find(|input| input.operand == "D2")
        .unwrap();
    divisor.value = InputValue::Integer(-1);
    assert!(gx3sim_engine::run(&doc, 1)
        .unwrap_err()
        .contains("division_overflow: -32768/-1"));
}
