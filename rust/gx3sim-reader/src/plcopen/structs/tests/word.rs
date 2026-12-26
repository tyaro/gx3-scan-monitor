use super::{steps, variables};
use crate::plcopen::{lower::Lower, parse_project, structs::parse_pous_for_gx3, xml};
use gx3sim_ir::plcopen::{Step, Type, Value};

const TYPES: &str = "Spot: PX WORD";
const VARS: &str = "Count INT, Mark WORD, Long DINT, Rate REAL, Flag BOOL, Marks ARRAY[0..3] OF WORD";

fn value(st: &str) -> Value {
    match steps(TYPES, VARS, st).unwrap_or_else(|error| panic!("{st}: {error}")).pop() {
        Some(Step::Assign { value, .. }) => value,
        other => panic!("{st}: {other:?}"),
    }
}

#[test]
fn a_number_and_a_word_device_take_the_type_they_are_used_with() {
    for (st, ty) in [
        ("Count := 5;", Type::Int),
        ("Count := 16#10;", Type::Int),
        ("Mark := 65535;", Type::Word),
        ("Mark := 16#FFFF;", Type::Word),
        ("Long := 5700000;", Type::Dint),
        ("Long := -5700000 / Long;", Type::Dint),
        ("Mark := 60000 - Mark;", Type::Word),
        ("Mark := D0 + Mark;", Type::Word),
        ("Mark := D0;", Type::Word),
        ("Count := D0;", Type::Int),
        ("D0 := Mark;", Type::Word),
        ("D0 := 40000;", Type::Word),
        ("D0 := D1 + 1;", Type::Int),
        ("Mark := Marks[Mark] / 2;", Type::Word),
        ("Flag := D0 > Mark;", Type::Bool),
        ("Mark := NOT Mark;", Type::Word),
        ("Flag := 1 <> Long;", Type::Bool),
        ("Flag := Rate >= Rate;", Type::Bool),
        ("Mark := INT_TO_WORD(D0);", Type::Word),
        ("Count := WORD_TO_INT(D0);", Type::Int),
    ] {
        assert_eq!(value(st).ty().unwrap(), ty, "{st}");
    }
}

#[test]
fn other_mixtures_of_types_are_refused() {
    for (st, part) in [
        ("Count := 40000;", "INT の範囲"),
        ("Count := 16#8000;", "INT の範囲"),
        ("Mark := 65536;", "WORD の範囲"),
        ("Mark := -1;", "WORD の範囲"),
        ("Long := 2147483648;", "DINT の範囲"),
        ("Count := Mark;", "型が一致しません"),
        ("Mark := Count;", "型が一致しません"),
        ("Long := Count;", "型が一致しません"),
        ("D0 := Long;", "型が一致しません"),
        ("Flag := Count = Mark;", "オペランド型"),
        ("Long := Long + Count;", "オペランド型"),
        ("Rate := Rate MOD Rate;", "オペランド型"),
        ("Flag := Flag < Flag;", "オペランド型"),
        ("Count := Count AND Count;", "オペランド型"),
        ("Count := NOT Count;", "NOT には"),
        ("Count := WORD_TO_INT(Count);", "型変換の入力"),
        ("Mark := INT_TO_WORD(Count, Count);", ") が必要"),
        ("Mark := REAL_TO_WORD(Rate);", "REAL_TO_WORD"),
        ("Mark := 2#11;", "'#'"),
        ("Mark := 16#;", "不正な整数"),
        ("Mark := 16#+1;", "不正な整数"),
        ("Mark := -16#1;", "16進"),
    ] {
        let error = steps(TYPES, VARS, st).err().unwrap_or_else(|| panic!("accepted {st}"));
        assert!(error.contains(part), "{st}: {error}");
    }
}

#[test]
fn a_constant_keeps_its_own_type() {
    let constants = r#"<Vars constant="true"><Variable name="LIMIT_NO"><Type><TypeName>INT</TypeName></Type><InitialValue><SimpleValue value="5"/></InitialValue></Variable><Variable name="MASK"><Type><TypeName>WORD</TypeName></Type><InitialValue><SimpleValue value="16#8001"/></InitialValue></Variable></Vars><MainBody>"#;
    let run = |st: &str| {
        let source = super::project(TYPES, VARS, st).replacen("<MainBody>", "<MARK>", 9);
        let at = source.find("<Program ").unwrap();
        let source = source[..at].replace("<MARK>", "<MainBody>") + &source[at..].replacen("<MARK>", constants, 1);
        let (pous, globals) = parse_project(&xml(source.replace("<MARK>", "<MainBody>").as_bytes())?, true)?;
        Lower::new(&pous, &globals)?.program(&pous["TRIAL"])
    };
    let steps = run("Mark := MASK;").unwrap();
    assert!(matches!(steps.as_slice(), [Step::Assign { value: Value::Word(0x8001), .. }]), "{steps:?}");
    run("Count := LIMIT_NO;").unwrap();
    for st in ["Mark := LIMIT_NO;", "Count := MASK;", "Long := LIMIT_NO;"] {
        assert!(run(st).unwrap_err().contains("型が一致しません"), "{st}");
    }
}

#[test]
fn the_gx3_side_refuses_words_and_the_new_operators() {
    let read = |own: &str, st: &str| {
        let source = super::project(TYPES, VARS, st);
        let types = source.find("<DataTypeDecl").unwrap()..source.rfind("</DataTypeDecl>").unwrap() + 15;
        let source = source
            .replace(&source[types], "")
            .replace(&variables("Variable", VARS), &variables("Variable", own))
            .replace(&variables("Variable", "One Spot, Two Spot"), &variables("Variable", "One INT, Two INT"))
            .replace("One.PX := Two.PY;", "One := Two;");
        parse_pous_for_gx3(&xml(source.as_bytes()).unwrap(), true).map(|_| ())
    };
    read("Count INT, Flag BOOL", "Flag := Count = 1;").unwrap();
    for (own, st) in [
        ("Count INT, Mark WORD", "Count := 1;"),
        ("Count INT, Marks ARRAY[0..1] OF WORD", "Count := 1;"),
        ("Count INT, Flag BOOL", "Flag := Count <> 1;"),
        ("Count INT, Flag BOOL", "Flag := Flag XOR Flag;"),
        ("Count INT, Flag BOOL", "IF Flag THEN Count := 1 + Count / 2; END_IF;"),
        ("Count INT, Flag BOOL", "Count := BOOL_TO_INT(Flag);"),
        ("Count INT, Flag BOOL", "Count := 16#10;"),
        ("Count INT, Flag BOOL", "D0 := 40000;"),
    ] {
        assert!(read(own, st).unwrap_err().contains("未対応です"), "{st}");
    }
}
