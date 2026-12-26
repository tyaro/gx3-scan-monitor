use super::{project, steps};
use crate::plcopen::{lower::Lower, parse_project, xml};
use gx3sim_ir::plcopen::{Step, Type, Value};

const TYPES: &str = "Spot: PX INT, PY INT";
const VARS: &str = "Count INT, Mark WORD, Long DINT, Flag BOOL, D5Z5 INT, List ARRAY[0..3] OF INT, One Spot, Two Spot, Unit Swap";

fn refused(source: &str, part: &str) {
    let error = xml(source.as_bytes())
        .and_then(|root| {
            let (pous, globals) = parse_project(&root, true)?;
            Lower::new(&pous, &globals)?.program(&pous["TRIAL"])
        })
        .err()
        .unwrap_or_else(|| panic!("accepted, expected {part}"));
    assert!(error.contains(part), "{part}: {error}");
}

#[test]
fn a_device_moves_with_its_index_register() {
    let run = |st: &str| steps(TYPES, VARS, st).unwrap_or_else(|error| panic!("{st}: {error}")).pop();
    for (operand, area, address, register) in
        [("D10Z2", "D", 10, 2), ("w0e00z0", "W", 0xE00, 0), ("ZR7Z12", "ZR", 7, 12), ("W0Z0", "W", 0, 0)]
    {
        let name = format!("M{{b=d{{s={area}:a={address}:vt=nn}}:m=d{{s=Zs:a={register}:vt=nn}}}}");
        let Some(Step::Assign { value: Value::Read(from), .. }) = run(&format!("Count := {operand};")) else { panic!("{operand}") };
        assert_eq!((from.name.as_str(), from.ty), (name.as_str(), Type::Int));
        let Some(Step::Assign { target, .. }) = run(&format!("{operand} := Mark;")) else { panic!("{operand}") };
        assert_eq!((target.name.as_str(), target.ty), (name.as_str(), Type::Word));
    }
    let Some(Step::Assign { target, .. }) = run("M3Z1 := Flag;") else { panic!() };
    assert_eq!(target.ty, Type::Bool);
    for st in ["Mark := D0Z1 AND 16#FF;", "D0Z1 := 40000;", "Mark := D0Z1;", "List[D0Z1] := D0Z1 + 1;", "IF D0Z1 < 0 THEN Count := 1; END_IF;"] {
        run(st);
    }
    // A label keeps its name.
    let Some(Step::Assign { value: Value::Read(from), .. }) = run("Count := D5Z5;") else { panic!() };
    assert!(from.name.starts_with("_lid/"), "{}", from.name);
}

#[test]
fn what_was_not_compared_is_refused() {
    for (st, part) in [
        ("Count := Z0Z1;", "未宣言"),
        ("Count := D0LZ1;", "未宣言"),
        ("Count := D0Z;", "未宣言"),
        ("Flag := DX0Z1;", "未宣言"),
        ("Flag := D0Z1.3;", "Z で修飾したデバイスのビット"),
        ("Long := D0Z1;", "型が一致しません"),
        ("Flag := D0Z1;", "型が一致しません"),
        ("FOR Count := 0 TO D0Z1 DO ; END_FOR;", "FOR の終わりの値"),
        ("FOR Count := 0 TO 3 BY D0Z1 DO ; END_FOR;", "FOR の終わりの値"),
    ] {
        refused(&project(TYPES, VARS, st), part);
    }
    // An FB writes back to where the register points before the call or after it: not compared.
    let ports = |port: &str, body: &str, st: &str| {
        let source = project(TYPES, VARS, st);
        let (start, end) = (source.find("<InoutVars>").unwrap(), source.find("</InoutVars>").unwrap() + 12);
        source
            .replace(&source[start..end], &format!(r#"<{port}><Variable name="Io" orderWithinParamSet="1"><Type><TypeName>INT</TypeName></Type></Variable></{port}>"#))
            .replace("One.PX := Two.PY;", body)
    };
    refused(&ports("InoutVars", "Io := 1;", "Unit(Io := D0Z1);"), "VAR_IN_OUT IO");
    refused(&ports("OutputVars", "Io := 1;", "Unit(Io => D0Z1);"), "出力ピン IO");
    // The body can reach the device, or change the register, that it also gets as a VAR_IN_OUT.
    for (body, st) in [("Io := D0Z1;", "Unit(Io := D9);"), ("D0Z1 := 1;", "Unit(Io := D9);"), ("Io := D0Z1;", "Unit(Io := Z1);")] {
        refused(&ports("InoutVars", body, st), "FBの本文でも");
    }
    let source = ports("InoutVars", "Io := D0Z1;", "Unit(Io := W9);");
    let (pous, globals) = parse_project(&xml(source.as_bytes()).unwrap(), true).unwrap();
    Lower::new(&pous, &globals).unwrap().program(&pous["TRIAL"]).unwrap();
}

#[test]
fn a_diagram_does_not_take_an_index_register() {
    let source = project(TYPES, VARS, ";").replace(
        r#"<BodyContent xsi:type="ST"><ST>;</ST></BodyContent>"#,
        r#"<BodyContent xsi:type="FBD"><Network evaluationOrder="1"><FbdObject xsi:type="DataSource" identifier="D0Z1"><ConnectionPointOut connectionPointOutId="1"/></FbdObject><FbdObject xsi:type="DataSink" identifier="D9"><ConnectionPointIn><Connection refConnectionPointOutId="1"/></ConnectionPointIn></FbdObject></Network></BodyContent>"#,
    );
    refused(&source, "ST の中だけ");
}
