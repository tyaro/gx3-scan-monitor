use super::{steps, variables};
use crate::plcopen::{lower::Lower, parse_project, structs::parse_pous_for_gx3, xml};
use gx3sim_ir::plcopen::{Binary, Step, Type, Value};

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
        ("Mark := Mark + (1 + 2);", Type::Word),
        ("Mark := (40000 + D0) / Mark;", Type::Word),
        ("Mark := NOT 16#FFF0;", Type::Word),
        ("Long := 100000 + 2 * 3;", Type::Dint),
        ("Count := WORD_TO_INT(16#FFFF AND 16#00FF);", Type::Int),
        ("Flag := 40000 + 1 < Mark;", Type::Bool),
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
        ("Mark := Mark + (1 - 70000);", "WORD の範囲"),
        ("Count := 1 + 40000;", "INT の範囲"),
        ("Mark := 16#0FF0 AND (16#FFFF - 16#00FF);", "数字だけの四則"),
        ("Mark := (1 + 2 * 3) XOR Mark;", "数字だけの四則"),
        ("Mark := NOT (1 + 2);", "数字だけの四則"),
        ("Long := Long + (D0 + 1);", "オペランド型"),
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
fn a_minus_before_a_name_or_parentheses_subtracts_an_int_from_zero() {
    for st in ["Count := -Count;", "Count := -(Count);", "Count := -D0;", "Count := -WORD_TO_INT(Mark);"] {
        let Value::Binary(Binary::Subtract, zero, _) = value(st) else { panic!("{st}") };
        assert!(matches!(*zero, Value::Int(0)), "{st}");
    }
    // A sign belongs to the operand: (-Count) + 1. A number keeps taking the type it is used with.
    let Value::Binary(Binary::Add, left, _) = value("Count := -Count + 1;") else { panic!() };
    assert!(matches!(*left, Value::Binary(Binary::Subtract, ..)));
    assert!(matches!(value("Long := -5;"), Value::Dint(-5)));
    assert!(matches!(value("Count := Count-Count;"), Value::Binary(Binary::Subtract, left, _) if matches!(*left, Value::Read(_))));
    for (st, part) in [
        ("Long := -Long;", "INT の値だけ"),
        ("Mark := -Mark;", "INT の値だけ"),
        ("Rate := -Rate;", "INT の値だけ"),
        ("Flag := -Flag;", "INT の値だけ"),
        ("Count := -Count.0;", "INT の値だけ"),
        ("Mark := -D0;", "型が一致しません"),
        ("Count := -(1 + 2);", "数字だけの式"),
        ("Count := -(-(5));", "数字だけの式"),
        ("Count := --Count;", "不正な整数の定数"),
        ("Count := -NOT Count;", "-NOT"),
        ("FOR Count := 3 TO 0 BY -Count DO Flag := TRUE; END_FOR;", "BY"),
        ("CASE Count OF -Count: Flag := TRUE; END_CASE;", "整数定数"),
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
fn the_clock_goes_to_the_first_seven_words_of_an_array() {
    let vars = "Now ARRAY[1..8] OF WORD, Few ARRAY[0..5] OF INT, Longs ARRAY[0..7] OF DINT, Spots ARRAY[0..7] OF Spot, Flag BOOL, Count INT";
    let found = steps(TYPES, vars, "DATERD(Flag, Now);").unwrap();
    let [Step::ReadClock { condition: Value::Read(_), words }] = found.as_slice() else { panic!("{found:?}") };
    let names: Vec<_> = words.iter().map(|word| word.name.as_str()).collect();
    // Six declarations, then the elements.
    assert_eq!(names, ["_lid/1/7", "_lid/1/8", "_lid/1/9", "_lid/1/10", "_lid/1/11", "_lid/1/12", "_lid/1/13"]);
    assert!(words.iter().all(|word| word.ty == Type::Word));
    for (st, part) in [
        ("DATERD(TRUE, Few);", "7 つ以上"),
        ("DATERD(TRUE, Count);", "7 つ以上"),
        ("DATERD(TRUE, D0);", "7 つ以上"),
        ("DATERD(TRUE, Now[1]);", "7 つ以上"),
        ("DATERD(TRUE, Longs);", "INT か WORD"),
        ("DATERD(TRUE, Spots);", "INT か WORD"),
        ("DATERD(Count, Now);", "BOOL が必要"),
        ("DATERD(Now);", "形で書いて"),
        ("Flag := DATERD(TRUE, Now);", "形で書いて"),
    ] {
        let error = steps(TYPES, vars, st).err().unwrap_or_else(|| panic!("accepted {st}"));
        assert!(error.contains(part), "{st}: {error}");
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
    for st in [
        "Count := -Count;",
        "Count := 1 + (2 * -Count);",
        "Flag := NOT (Count = -(Count + 1));",
        "IF Flag THEN Count := 1; ELSE Count := -Count; END_IF;",
        "Count := Bump(-Count);",
    ] {
        let error = read("Count INT, Flag BOOL", st).unwrap_err();
        assert!(error.contains("名前やかっこに付けた -"), "{st}: {error}");
    }
    for st in [
        "Flag := Count = 1;",
        "Flag := Count <> 1;",
        "Flag := Count <= 1;",
        "Flag := Count >= 1;",
        "IF Flag THEN Count := 1 + Count / 2; END_IF;",
    ] {
        read("Count INT, Flag BOOL", st).unwrap_or_else(|error| panic!("{st}: {error}"));
    }
    for (own, st) in [
        ("Count INT, Mark WORD", "Count := 1;"),
        ("Count INT, Marks ARRAY[0..1] OF WORD", "Count := 1;"),
        ("Count INT, Flag BOOL", "Count := Count MOD 2;"),
        ("Count INT, Flag BOOL", "Flag := Flag XOR Flag;"),
        ("Count INT, Flag BOOL", "Count := BOOL_TO_INT(Flag);"),
        ("Count INT, Flag BOOL", "Count := 16#10;"),
        ("Flag BOOL, Now ARRAY[0..6] OF INT", "DATERD(Flag, Now);"),
        ("Count INT, Flag BOOL", "D0 := 40000;"),
        ("Rate REAL, Flag BOOL", "Rate := 1.5;"),
        ("Rate REAL, Flag BOOL", "Flag := Rate > -0.5;"),
    ] {
        assert!(read(own, st).unwrap_err().contains("未対応です"), "{st}");
    }
}

#[test]
fn a_number_with_a_point_is_a_real() {
    let vars = "Count INT, Rate REAL, Flag BOOL, List ARRAY[0..3] OF INT, Unit Swap";
    let value = |st: &str| {
        let steps = steps(TYPES, vars, st).unwrap_or_else(|error| panic!("{st}: {error}"));
        let [Step::Assign { value: Value::Real(value), .. }] = steps[..] else { panic!("{st}: {steps:?}") };
        value.to_bits()
    };
    for (text, expected) in [
        ("1.5", 1.5f32),
        ("-1.5", -1.5),
        ("- 0.25", -0.25),
        ("0.0", 0.0),
        ("0.0E5", 0.0),
        ("0.1", 0.1),
        ("1.5E3", 1500.0),
        ("1.5e+3", 1500.0),
        ("1.5E-3", 0.0015),
        ("007.50", 7.5),
        ("16777217.0", 16777220.0),
        ("3.4028235E+38", 3.402823E+38),
        ("1.18E-38", 1.18E-38),
    ] {
        assert_eq!(value(&format!("Rate := {text};")), expected.to_bits(), "{text}");
    }
    // The sign is an operator here, and a bit, a range and a step keep their points.
    for st in [
        "Rate := Rate-1.5;",
        "Rate := (Rate + 1.5E-3)*2.0;",
        "Flag := Rate>=1.5;",
        "Flag := Count.3;",
        "Flag := List[1].3;",
        "CASE Count OF 1..5: Flag := TRUE; END_CASE;",
    ] {
        steps(TYPES, vars, st).unwrap_or_else(|error| panic!("{st}: {error}"));
    }
    for (st, part) in [
        ("Rate := 1.5E39;", "REAL の範囲"),
        ("Rate := 1.0E-39;", "REAL の範囲"),
        ("Rate := 1.17549435E-38;", "REAL の範囲"),
        ("Rate := 1.0E-99;", "REAL の範囲"),
        ("Rate := 1.0E-999;", "REAL の範囲"),
        ("Rate := 1.5E;", "不正な実数の定数 1.5E"),
        ("Rate := 1.5E+;", "不正な実数の定数 1.5E"),
        ("Rate := 1.5F;", "不正な実数の定数 1.5F"),
        ("Rate := 1_0.5;", "不正な整数の定数 1_0"),
        ("Rate := 1.;", "必要です"),
        ("Rate := .5;", "識別子"),
        ("Count := 1.5;", "型が一致しません"),
        ("Flag := Count > 1.5;", "型"),
        ("Rate := 1;", "型が一致しません"),
        ("Count := List[1.5];", "整数定数"),
        ("Flag := Count.0.1;", "COUNT"),
        ("CASE Count OF 1.5: Flag := TRUE; END_CASE;", "整数定数"),
        ("FOR Count := 0 TO 1.5 DO Flag := TRUE; END_FOR;", "FOR"),
    ] {
        let error = steps(TYPES, vars, st).err().unwrap_or_else(|| panic!("accepted {st}"));
        assert!(error.contains(part), "{st}: {error}");
    }
}

#[test]
fn a_diagram_does_not_take_a_minus_before_a_name() {
    let compile = |language: &str, group: &str, parts: &str| {
        let source = super::project(TYPES, VARS, ";").replace(
            r#"<BodyContent xsi:type="ST"><ST>;</ST></BodyContent>"#,
            &format!(r#"<BodyContent xsi:type="{language}"><{group} evaluationOrder="1">{parts}</{group}></BodyContent>"#),
        );
        parse_project(&xml(source.as_bytes()).unwrap(), true)
            .and_then(|(pous, globals)| Lower::new(&pous, &globals)?.program(&pous["TRIAL"]).map(|_| ()))
    };
    let out = |id: u32| format!(r#"<ConnectionPointOut connectionPointOutId="{id}"/>"#);
    let link = |id: u32| format!(r#"<ConnectionPointIn><Connection refConnectionPointOutId="{id}"/></ConnectionPointIn>"#);
    let refused = |result: Result<(), String>, wired: &str| {
        let error = result.expect_err(wired);
        assert!(error.contains("LD・FBD の端子では未対応の式です"), "{wired}: {error}");
    };
    for (wired, accepted) in [("Count", true), ("-5", true), ("-Count", false), ("-(Count)", false)] {
        let parts = format!(
            r#"<FbdObject xsi:type="DataSource" identifier="{wired}">{}</FbdObject><FbdObject xsi:type="DataSink" identifier="D9">{}</FbdObject>"#,
            out(1),
            link(1)
        );
        for (language, group) in [("FBD", "Network"), ("LD", "Rung")] {
            let result = compile(language, group, &parts);
            if accepted {
                assert_eq!(result, Ok(()), "{language}: {wired}");
            } else {
                refused(result, wired);
            }
        }
    }
    // The contact of a ladder.
    let rung = |contact: &str| {
        let parts = format!(
            r#"<LdObject xsi:type="LeftPowerRail">{}</LdObject><LdObject xsi:type="Contact" operand="{contact}">{}{}</LdObject><LdObject xsi:type="Coil" operand="M9">{}</LdObject>"#,
            out(1),
            link(1),
            out(2),
            link(2)
        );
        compile("LD", "Rung", &parts)
    };
    assert_eq!(rung("Flag"), Ok(()));
    refused(rung("-Flag"), "-Flag");
}
