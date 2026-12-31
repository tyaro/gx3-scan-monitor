use super::{project, xml, Step};
use crate::plcopen::{lower::Lower, parse_project};
use gx3sim_ir::plcopen::Value;

const TYPES: &str = "Spot: PX INT, PY INT";
const VARS: &str = "Count INT, Other INT, Flag BOOL, List ARRAY[0..3] OF INT, Own Spot, Unit Feed";
/// It writes D100, D200 and M100, and calls nothing else.
const BUMP: &str = r#"<Function name="Bump"><ResultType><TypeName>INT</TypeName></ResultType><Parameters><InputVars><Variable name="By" orderWithinParamSet="0"><Type><TypeName>INT</TypeName></Type></Variable></InputVars><OutputVars><Variable name="Left" orderWithinParamSet="1"><Type><TypeName>INT</TypeName></Type></Variable></OutputVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>D100 := D100 + By; IF D100 = 5 THEN D200.3 := TRUE; M100 := TRUE; END_IF; Left := By; Bump := D100;</ST></BodyContent></MainBody></Function><FunctionBlock name="Feed"><Parameters><InputVars><Variable name="A" orderWithinParamSet="0"><Type><TypeName>INT</TypeName></Type></Variable><Variable name="B" orderWithinParamSet="1"><Type><TypeName>INT</TypeName></Type></Variable></InputVars></Parameters><Vars><Variable name="Sum"><Type><TypeName>INT</TypeName></Type></Variable></Vars><MainBody><BodyContent xsi:type="ST"><ST>Sum := A + B;</ST></BodyContent></MainBody></FunctionBlock>"#;

fn steps(st: &str) -> crate::Result<Vec<Step>> {
    let source = project(TYPES, VARS, st).replacen("<FunctionBlock ", &format!("{BUMP}<FunctionBlock "), 1);
    let (pous, globals) = parse_project(&xml(source.as_bytes())?, true)?;
    Lower::new(&pous, &globals)?.program(&pous["TRIAL"])
}

#[test]
fn an_operand_alone_is_read_after_the_call_and_a_calculated_one_before_it() {
    let last = |st: &str| match steps(st).unwrap_or_else(|error| panic!("{st}: {error}")).pop() {
        Some(Step::Assign { value: Value::Binary(_, left, _), .. }) => *left,
        other => panic!("{st}: {other:?}"),
    };
    let device = |value: Value| matches!(value, Value::Read(place) if place.name == "D100");
    assert!(device(last("Count := D100 + Bump(1);")));
    assert!(!device(last("Count := (D100 + 1) + Bump(1);")));
}

/// D100 may be no index of `List` until the call has changed it.
#[test]
fn an_input_that_is_read_after_the_call_is_not_read_before_it() {
    let found = steps("Unit(A := List[D100], B := Bump(1));").unwrap();
    let at = |wanted: &dyn Fn(&Step) -> bool| {
        found.iter().enumerate().filter(|(_, step)| wanted(step)).map(|(at, _)| at).collect::<Vec<_>>()
    };
    let read = at(&|step| matches!(step, Step::Assign { value: Value::Element(_), .. }));
    let written = at(&|step| matches!(step, Step::Assign { target, .. } if target.name == "D100"));
    let ([read], [written]) = (read.as_slice(), written.as_slice()) else { panic!("{read:?} {written:?}") };
    assert!(read > written);
    // The later input is still the one that it was.
    let found = steps("Unit(A := List[D100], B := Bump(1) + D101);").unwrap();
    assert!(found.iter().any(|step| matches!(step, Step::Assign { value: Value::Binary(_, _, right), .. }
        if matches!(&**right, Value::Read(place) if place.name == "D101"))));
}

#[test]
fn an_order_that_was_not_compared_is_refused_only_if_the_call_changes_the_operand() {
    for st in [
        // A condition: what is mixed, or joined in another way.
        "Flag := (M100 AND Flag) OR (Bump(1) = 11);",
        "Flag := ((M100 OR Flag) AND (D100 = 10)) AND (Bump(1) = 11);",
        "Flag := (NOT M100 AND Flag) AND (Bump(1) = 11);",
        "Flag := (D100 = D100 + 1) AND (Bump(1) = 11);",
        "Flag := ((D100 + 1 = 11) AND Flag) AND (Bump(1) = 11);",
        "Flag := (D100 = 10) AND (Bump(1) = Count);",
        "Flag := (D100 = 10) AND (Bump(1) * Count = 11);",
        "Flag := (D90Z1 = 10) XOR (Bump(1) = 11);",
        "Flag := M100 XOR (D90Z1 = Bump(1));",
        "Flag := (D90Z1 + 1) = Bump(1);",
        // With a function that has outputs.
        "Flag := D200.3 AND (Bump(By := 1, Left => Other) = 11);",
        "Flag := (D90Z1 = 10) AND (Bump(By := 1, Left => Other) = 11);",
        "Flag := (W90Z1 = 10) AND (Bump(By := 1, Left => Z1) = 11);",
        "Flag := (M100 AND Flag) AND (Bump(By := 1, Left => Other) = 11);",
        "Flag := (D100 = 10) AND (Bump(By := 1, Left => Other) + 1 = 12);",
        "Count := D90Z1 + Bump(By := 1, Left => Other);",
        "Count := -D100 + Bump(By := 1, Left => Other);",
        "Count := (W90Z1 + 1) + Bump(By := 1, Left => Z1);",
        "Count := (List[0] + 1) + Bump(By := 1, Left => List[0]);",
        "Count := (Own.PX + 1) + Bump(By := 1, Left => Own.PX);",
        "Count := List[0] + Bump(By := 1, Left => List[0]);",
        "Count := List[Count] + Bump(By := 1, Left => List[2]);",
        "Count := List[Other] + Bump(By := 1, Left => Other);",
        "Count := Own.PX + Bump(By := 1, Left => Own.PX);",
        "Unit(A := D100, B := Bump(By := 1, Left => Other));",
        // The inputs of a standard function.
        "Count := ADD(D90Z1 + 1, Bump(1));",
        "Count := ADD(D100, Bump(1));",
    ] {
        let error = steps(st).err().unwrap_or_else(|| panic!("accepted {st}"));
        assert!(error.contains("未比較です"), "{st}: {error}");
    }
    // The values of these are compared in tools/check_iec_call_order.mjs.
    for st in [
        "Flag := (D100 = 10) OR (Bump(1) = 11);",
        "Flag := (D100 + 1 = 10) AND (Bump(1) = 11);",
        "Flag := (D100 = 10) AND (Bump(1) + 1 = 11);",
        "Flag := (M100 AND Flag) AND (Bump(1) = 11);",
        "Flag := (M100 OR Flag) AND (Bump(1) = 11);",
        "Flag := NOT M100 AND (Bump(1) = 11);",
        "Flag := D200.3 AND (Bump(1) = 11);",
        "Flag := (D90Z1 = 10) AND (Bump(1) = 11);",
        "Count := D90Z1 + Bump(1);",
        "Count := -D100 + Bump(1);",
        "Count := (D90Z1 + 1) + Bump(1);",
        "Count := (-D100 + 1) + Bump(1);",
        "Unit(A := D100, B := Bump(1));",
        "Unit(A := D100 + 1, B := Bump(1));",
    ] {
        steps(st).unwrap_or_else(|error| panic!("{st}: {error}"));
    }
    // The same forms with what the function leaves as it is.
    for st in [
        "Flag := (D101 = 10) OR (Bump(1) = 11);",
        "Flag := (D101 + 1 = 10) AND (Bump(1) = 11);",
        "Flag := (M101 AND Flag) AND (Bump(1) = 11);",
        "Flag := NOT M101 AND (Bump(1) = 11);",
        "Flag := D200.4 AND (Bump(1) = 11);",
        "Count := W90Z1 + Bump(1);",
        "Count := -D101 + Bump(1);",
        "Flag := (W90Z1 = 10) AND (Bump(1) = 11);",
        "Flag := (W90Z1 = 10) AND (Bump(By := 1, Left => Z2) = 11);",
        "Count := (W90Z1 + D100) + Bump(1);",
        "Count := (List[0] + 1) + Bump(By := 1, Left => List[1]);",
        "Count := -Bump(1) + D100;",
        "Count := List[0] + Bump(By := 1, Left => List[1]);",
        "Count := List[Other + 1] + Bump(By := 1, Left => Other);",
        "Count := Own.PX + Bump(By := 1, Left => Own.PY);",
        "Unit(A := D101, B := Bump(1));",
        "Unit(A := Bump(1), B := D100);",
        "Count := ADD(D101, Bump(1));",
        "Count := Bump(1) + List[0] + D100;",
    ] {
        steps(st).unwrap_or_else(|error| panic!("{st}: {error}"));
    }
}
