use super::steps;
use crate::plcopen::{structs::parse_pous_for_gx3, syntax::{folded, ident}, xml};

const TYPES: &str = "Spot: PX INT, PY INT; 部品データ: 番号 INT, 履歴 ARRAY[0..2] OF INT";
const VARS: &str = "部品 ARRAY[0..1] OF 部品データ, i番目 INT, ﾊﾝｶｸ INT, ラベルＡ INT";

#[test]
fn japanese_names_are_labels_members_and_types() {
    let run = |st: &str| format!("{:?}", steps(TYPES, VARS, st).unwrap_or_else(|error| panic!("{st}: {error}")));
    assert!(run("部品[1].履歴[2] := i番目+ﾊﾝｶｸ;(*注記*)").contains("Add"));
    assert_eq!(run("I番目 := ラベルＡ;"), run("i番目 := ラベルａ;"));
    // Another width is another name.
    assert!(steps(TYPES, VARS, "i番目 := ラベルA;").is_err());
}

#[test]
fn names_are_compared_as_gx_works3_does() {
    // Imported as two labels of one table: the second of each of these was skipped as a duplicate.
    for (one, two) in [("全ｃ", "全Ｃ"), ("ω値", "Ω値"), ("я値", "Я値")] {
        assert_eq!(folded(one), folded(two));
    }
    // And these were taken as two labels.
    for (one, two) in [("幅Ｂ", "幅B"), ("ﾊﾝ幅", "ハン幅"), ("かな", "カナ"), ("数１", "数1")] {
        assert_ne!(folded(one), folded(two));
    }
    assert_eq!(folded("ıſß_x"), "ıſß_X");
}

#[test]
fn marks_and_leading_digits_are_not_names() {
    for name in ["", "3軸", "３軸", "①番", "部品-1", "部品 1", "「部品」"] {
        assert!(ident(name).is_err(), "{name}");
    }
    assert_eq!(ident("_軸3_x").unwrap(), "_軸3_X");
    for st in ["i番目 := 3軸;", "i番目 := 「部品」;", "i番目 := 1 ＋ 2;"] {
        assert!(steps(TYPES, VARS, st).is_err(), "{st}");
    }
}

#[test]
fn the_gx3_side_refuses_japanese_names() {
    let refused = |label: &str| {
        let source = format!(
            r#"<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><Types><GlobalNamespace><Program name="Trial"><Vars><Variable name="{label}"><Type><TypeName>INT</TypeName></Type></Variable></Vars><MainBody><BodyContent xsi:type="ST"><ST>D0 := {label};</ST></BodyContent></MainBody></Program></GlobalNamespace></Types></Project>"#
        );
        match parse_pous_for_gx3(&xml(source.as_bytes()).unwrap(), true) {
            Ok(_) => false,
            Err(error) => error.contains("英数字以外の名前"),
        }
    };
    assert!(refused("合計") && !refused("Total"));
}
