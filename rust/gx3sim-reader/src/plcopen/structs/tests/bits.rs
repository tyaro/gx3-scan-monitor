use super::steps;
use crate::plcopen::{lower::Lower, parse_project, structs::parse_pous_for_gx3, xml};
use gx3sim_ir::plcopen::{Step, Type, Value};

const TYPES: &str = "Spot: PX INT, PY INT; Part: F INT, SEEN BOOL, SLOT ARRAY[0..2] OF WORD";
const VARS: &str =
    "Count INT, Mark WORD, Long DINT, Flag BOOL, Parts ARRAY[0..3] OF Part, Lone Part, Marks ARRAY[0..3] OF WORD, Unit Swap";

/// The word and the bit that `Flag := <operand>;` reads, and `<operand> := Flag;` writes.
fn bit(operand: &str) -> (Value, u8) {
    let run = |st: String| steps(TYPES, VARS, &st).unwrap_or_else(|error| panic!("{st}: {error}")).pop();
    let Some(Step::Assign { value: read @ Value::Bit(..), .. }) = run(format!("Flag := {operand};")) else {
        panic!("{operand}: not a bit")
    };
    let Some(Step::AssignBit { target, value: Value::Read(_) }) = run(format!("{operand} := Flag;")) else {
        panic!("{operand}: no write")
    };
    assert_eq!(format!("{read:?}"), format!("{target:?}"));
    assert_eq!(read.ty().unwrap(), Type::Bool);
    let Value::Bit(word, bit) = read else { unreachable!() };
    (*word, bit)
}

#[test]
fn a_hexadecimal_digit_after_a_word_is_its_bit() {
    for (operand, name, number) in [
        ("Count.0", "_lid/1/1", 0),
        ("mark.f", "_lid/1/2", 15),
        ("Marks[2].A", "_lid/1/36", 10),
        ("Lone.F.9", "_lid/1/29", 9),
        ("Lone.SLOT[1].3", "_lid/1/32", 3),
        ("D10.F", "D10", 15),
        ("W1F.C", "W1F", 12),
    ] {
        let (word, bit) = bit(operand);
        let Value::Read(place) = word else { panic!("{operand}: {word:?}") };
        assert_eq!((place.name.as_str(), bit), (name, number), "{operand}");
    }
    let (word, number) = bit("Parts[Count].SLOT[Count + 1].E");
    let Value::Element(element) = word else { panic!("{word:?}") };
    assert_eq!((element.name.as_str(), element.indexes.len(), number), ("PARTS[?].SLOT[?]", 2, 14));
}

#[test]
fn a_member_keeps_its_name() {
    let found = steps(TYPES, VARS, "Count := Lone.F; Lone.F := Parts[Count].F;").unwrap();
    assert!(matches!(&found[0], Step::Assign { value: Value::Read(place), .. } if place.ty == Type::Int), "{found:?}");
    assert!(matches!(&found[1], Step::Assign { value: Value::Element(_), .. }), "{found:?}");
}

#[test]
fn other_bits_are_refused() {
    for (st, part) in [
        ("Flag := Long.3;", "INT・WORD"),
        ("Flag := Flag.0;", "INT・WORD"),
        ("Flag := M0.0;", "INT・WORD"),
        ("Flag := Z0.0;", "INT・WORD"),
        ("Long.3 := TRUE;", "INT・WORD"),
        ("Parts[Count].SEEN.1 := TRUE;", "INT・WORD"),
        ("Flag := Count.10;", "識別子"),
        ("Flag := Count.G;", "COUNT"),
        ("Flag := Count.0.1;", "COUNT"),
        ("Flag := Marks.1;", "MARKS"),
        ("Flag := Missing.1;", "MISSING"),
        ("Count.0 := 1;", "型が一致しません"),
        ("Count := Mark.0;", "型が一致しません"),
        ("Marks[Count].0 := Count;", "型が一致しません"),
        ("Marks[Mark.0] := 1;", "添字には"),
        ("Unit(One := Lone.F.0, Two := Lone);", "ビット"),
        ("Unit(One := Marks[Count].0, Two := Lone);", "MARKS[?].0"),
        ("Lone := Marks[Count].0;", "型・添字範囲"),
    ] {
        let error = steps(TYPES, VARS, st).err().unwrap_or_else(|| panic!("accepted {st}"));
        assert!(error.contains(part), "{st}: {error}");
    }
}

#[test]
fn an_output_does_not_go_to_a_bit() {
    let vars = "Count INT, Marks ARRAY[0..3] OF WORD, Unit Give";
    let block = r#"<FunctionBlock name="Give"><Parameters><OutputVars><Variable name="Out" orderWithinParamSet="1"><Type><TypeName>BOOL</TypeName></Type></Variable></OutputVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>Out := TRUE;</ST></BodyContent></MainBody></FunctionBlock><FunctionBlock name="Swap">"#;
    for operand in ["Count.0", "Marks[Count].0"] {
        let source = super::project(TYPES, vars, &format!("Unit(Out => {operand});")).replace(r#"<FunctionBlock name="Swap">"#, block);
        let (pous, globals) = parse_project(&xml(source.as_bytes()).unwrap(), true).unwrap();
        let error = Lower::new(&pous, &globals).unwrap().program(&pous["TRIAL"]).unwrap_err();
        assert!(error.contains("ワードのビット"), "{error}");
    }
}

fn ladder(contact: &str, coil: &str) -> String {
    format!(
        r#"<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><Types><GlobalNamespace><Program name="Trial"><Vars><Variable name="Count"><Type><TypeName>INT</TypeName></Type></Variable></Vars><MainBody><BodyContent xsi:type="LD"><Rung evaluationOrder="1"><LdObject xsi:type="LeftPowerRail"><ConnectionPointOut connectionPointOutId="1" /></LdObject><LdObject xsi:type="Contact" operand="{contact}"><ConnectionPointIn><Connection refConnectionPointOutId="1" /></ConnectionPointIn><ConnectionPointOut connectionPointOutId="2" /></LdObject><LdObject xsi:type="Coil" operand="{coil}"><ConnectionPointIn><Connection refConnectionPointOutId="2" /></ConnectionPointIn><ConnectionPointOut connectionPointOutId="3" /></LdObject></Rung></BodyContent></MainBody></Program></GlobalNamespace></Types></Project>"#
    )
}

#[test]
fn a_contact_and_a_coil_take_a_bit() {
    let root = xml(ladder("Count.3", "D10.F").as_bytes()).unwrap();
    let (pous, globals) = parse_project(&root, true).unwrap();
    let found = format!("{:?}", Lower::new(&pous, &globals).unwrap().program(&pous["TRIAL"]).unwrap());
    assert!(found.contains(r#"Bit(Read(Place { name: "_lid/1/1", ty: Int }), 3)"#), "{found}");
    assert!(found.contains(r#"AssignBit { target: Bit(Read(Place { name: "D10", ty: Int }), 15)"#), "{found}");
}

#[test]
fn the_gx3_side_refuses_bits() {
    let refused = |source: &str| match parse_pous_for_gx3(&xml(source.as_bytes()).unwrap(), true) {
        Ok(_) => false,
        Err(error) => error.contains("ワードのビット"),
    };
    assert!(refused(&ladder("Count.3", "M0")) && refused(&ladder("Count.A", "M0")) && refused(&ladder("M0", "D10.F")));
    assert!(!refused(&ladder("M1", "M0")));
}
