use super::{error, project, steps, variables, TYPES, VARS};
use crate::plcopen::{lower::Lower, parse_project, structs::parse_pous_for_gx3, xml};
use gx3sim_ir::plcopen::{Step, Type, Value};

const LISTS: &str = "Lanes ARRAY[-1..1] OF Lane, List ARRAY[0..3] OF INT, More ARRAY[0..3] OF INT, Count INT, Long DINT, Flag BOOL, Unit Swap";

/// Calls of a `Swap` whose VAR_IN_OUT are INT.
fn call(st: &str) -> crate::Result<Vec<Step>> {
    let source = project(TYPES, LISTS, st)
        .replace(&variables("Variable", "One Spot, Two Spot"), &variables("Variable", "One INT, Two INT"))
        .replace("One.PX := Two.PY;", "One := Two;");
    let root = xml(source.as_bytes())?;
    let (pous, globals) = parse_project(&root, true)?;
    Lower::new(&pous, &globals).unwrap().program(&pous["TRIAL"])
}

fn refused(result: crate::Result<Vec<Step>>, part: &str, st: &str) {
    let error = result.err().unwrap_or_else(|| panic!("accepted {st}"));
    assert!(error.contains(part), "{st}: {error}");
}

#[test]
fn a_variable_index_steps_over_the_rows_of_an_element() {
    let steps = steps(TYPES, LISTS, "Lanes[Long].TRACK[Count + 1].PY := Lanes[1].ID;").unwrap();
    let [Step::AssignElement { target, value: Value::Read(_) }] = steps.as_slice() else { panic!("{steps:?}") };
    // Seven declarations, then 9 rows for each Lane. TRACK[1].PY is the seventh row of a Lane.
    assert_eq!((target.table.as_str(), target.first_row, target.ty), ("_lid/1", 14, Type::Int));
    assert_eq!(target.name, "LANES[?].TRACK[?].PY");
    let spans: Vec<_> = target.indexes.iter().map(|i| (i.lower, i.count, i.stride, i.value.ty().unwrap())).collect();
    assert_eq!(spans, [(-1, 3, 9, Type::Dint), (1, 2, 2, Type::Int)]);
}

#[test]
fn case_labels_and_nested_blocks_end_where_they_should() {
    let st = "CASE Count OF 1, -3..-1: IF List[Count] = 1 THEN Count := 2; END_IF; 5: ; ELSE CASE Count OF 9: Count := 1; END_CASE; END_CASE; Count := 3;";
    let steps = steps(TYPES, LISTS, st).unwrap();
    let [Step::Case { arms, otherwise, .. }, Step::Assign { .. }] = steps.as_slice() else { panic!("{steps:?}") };
    let ranges: Vec<_> = arms.iter().map(|(ranges, body)| (ranges.as_slice(), body.len())).collect();
    assert_eq!(ranges, [(&[(1, 1), (-3, -1)][..], 1), (&[(5, 5)][..], 0)]);
    assert!(matches!(otherwise.as_slice(), [Step::Case { .. }]));
}

#[test]
fn an_exit_can_stand_in_any_block_of_a_loop() {
    let st = "FOR Count := 0 TO 3 DO CASE Count OF 1: exit; ELSE IF Flag THEN EXIT; END_IF; END_CASE; END_FOR;";
    let steps = steps(TYPES, LISTS, st).unwrap();
    let [Step::For { body, .. }] = steps.as_slice() else { panic!("{steps:?}") };
    let [Step::Case { arms, otherwise, .. }] = body.as_slice() else { panic!("{body:?}") };
    assert!(matches!(arms[0].1.as_slice(), [Step::Exit]));
    let [Step::If { yes, .. }] = otherwise.as_slice() else { panic!("{otherwise:?}") };
    assert!(matches!(yes.as_slice(), [Step::Exit]));
}

#[test]
fn unsupported_loops_cases_and_indexes_are_refused() {
    for (st, part) in [
        ("FOR Long := 0 TO 3 DO END_FOR;", "制御変数"),
        ("FOR D0 := 0 TO 3 DO END_FOR;", "制御変数"),
        ("FOR Count := 0 TO Long DO END_FOR;", "範囲には INT"),
        ("FOR Count := 0 TO 3 BY Count + 1 DO END_FOR;", "BY"),
        ("FOR Count := 0 TO 3 BY List[Count] DO END_FOR;", "BY"),
        ("FOR Count := 0 TO 3 BY Lanes[0].ID DO END_FOR;", "BY"),
        ("FOR Count := 0 TO 3 DO Count := 1;", "END_FOR"),
        ("EXIT;", "FOR の中だけ"),
        ("IF Flag THEN EXIT; END_IF;", "FOR の中だけ"),
        ("FOR Count := 0 TO 3 DO END_FOR; EXIT;", "FOR の中だけ"),
        ("CASE Long OF 1: Count := 1; END_CASE;", "INT が必要"),
        ("CASE Count OF 3..1: Count := 1; END_CASE;", "逆"),
        ("CASE Count OF Count: Count := 1; END_CASE;", "整数定数"),
        ("CASE Count OF ELSE Count := 1; END_CASE;", "値がありません"),
        ("CASE Count OF 1: Count := 1; ELSE Count := 1; 2: Count := 2; END_CASE;", "END_CASE"),
        ("List[Flag] := 1;", "INT・WORD・DINT"),
        ("List[Count] := Flag;", "型が一致しません"),
        ("Count[Count] := 1;", "未宣言の配列"),
        ("Lanes[Count] := List[Count];", "型・添字範囲"),
        ("Count := Lanes[Count].SPOT;", "型・添字範囲"),
        ("Count := Lanes[Count].SPOT + 1;", "全体はここでは使えません"),
        ("Unit(One := Lanes[Count].SPOT, Two := Lanes[0].SPOT);", "整数定数が必要"),
    ] {
        refused(steps(TYPES, LISTS, st), part, st);
    }
    assert!(error("Lanes[Count].NONE := 1;").contains("メンバー"));
}

#[test]
fn elements_written_back_by_an_fb_must_stay_clear() {
    for st in [
        "Unit(One := List[Count], Two := More[Count]);",
        "Unit(One := List[Count + 1], Two := Count);",
        "Unit(One := List[Count], Two := Long);",
    ] {
        let result = call(st);
        assert_eq!(result.is_ok(), !st.contains("Long"), "{st}: {:?}", result.err());
    }
    for (st, part) in [
        ("Unit(One := List[Count], Two := List[0]);", "重なっています"),
        ("Unit(One := List[Count], Two := List[Count + 1]);", "重なっています"),
        ("Unit(One := List[Count], Two := Count);", "書き換えられません"),
        ("Unit(One := List[More[0]], Two := Count);", "だけを書いてください"),
        ("Unit(One := List[More[Count] + 1], Two := Count);", "だけを書いてください"),
    ] {
        refused(call(st), part, st);
    }
}

#[test]
fn the_gx3_side_refuses_what_only_the_trial_reads() {
    let refuse = |st: &str| {
        let source = project(TYPES, VARS, st);
        let types = source.find("<DataTypeDecl").unwrap()..source.rfind("</DataTypeDecl>").unwrap() + 15;
        let source = source
            .replace(&source[types], "")
            .replace(&variables("Variable", VARS), &variables("Variable", "List ARRAY[0..3] OF INT, Count INT"))
            .replace(&variables("Variable", "One Spot, Two Spot"), &variables("Variable", "One INT, Two INT"))
            .replace("One.PX := Two.PY;", "One := Two;");
        parse_pous_for_gx3(&xml(source.as_bytes()).unwrap(), true).map(|_| ())
    };
    refuse("Count := List[1];").unwrap();
    for st in [
        "FOR Count := 0 TO 3 DO END_FOR;",
        "FOR Count := 0 TO 3 DO EXIT; END_FOR;",
        "CASE Count OF 1: Count := 2; END_CASE;",
        "List[Count] := 1;",
        "IF Count = 1 THEN Count := 1 + List[Count]; END_IF;",
    ] {
        assert!(refuse(st).unwrap_err().contains("未対応です"), "{st}");
    }
}
