use crate::plcopen::{lower::Lower, parse_project, structs::parse_pous_for_gx3, xml};
use gx3sim_ir::plcopen::{Place, Step, Type, Value};

mod bits;
mod control;
mod indexed;
mod names;
mod order;
mod word;

const TYPES: &str = "Spot: PX INT, PY INT; Lane: ID INT, READY BOOL, TOTAL DINT, SPOT Spot, TRACK ARRAY[1..2] OF Spot; Other: PX INT, PY INT";

fn variables(tag: &str, list: &str) -> String {
    list.split(", ")
        .enumerate()
        .map(|(i, own)| {
            let (name, ty) = own.split_once(' ').unwrap();
            format!(r#"<{tag} name="{name}" orderWithinParamSet="{i}"><Type><TypeName>{ty}</TypeName></Type></{tag}>"#)
        })
        .collect()
}

fn project(types: &str, vars: &str, st: &str) -> String {
    let types: String = types
        .split("; ")
        .map(|own| {
            let (name, members) = own.split_once(": ").unwrap();
            format!(
                r#"<DataTypeDecl name="{name}"><UserDefinedTypeSpec xsi:type="StructTypeSpec">{}</UserDefinedTypeSpec></DataTypeDecl>"#,
                variables("Member", members)
            )
        })
        .collect();
    let body = |st: &str| {
        let st = st.replace('<', "&lt;").replace('>', "&gt;");
        format!(r#"<MainBody><BodyContent xsi:type="ST"><ST>{st}</ST></BodyContent></MainBody>"#)
    };
    format!(
        r#"<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><Types><GlobalNamespace>{types}<FunctionBlock name="Swap"><Parameters><InoutVars>{}</InoutVars></Parameters>{}</FunctionBlock><Program name="Trial"><Vars>{}</Vars>{}</Program></GlobalNamespace></Types></Project>"#,
        variables("Variable", "One Spot, Two Spot"),
        body("One.PX := Two.PY;"),
        variables("Variable", vars),
        body(st)
    )
}

fn steps(types: &str, vars: &str, st: &str) -> crate::Result<Vec<Step>> {
    let root = xml(project(types, vars, st).as_bytes())?;
    let (pous, globals) = parse_project(&root, true)?;
    Lower::new(&pous, &globals).unwrap().program(&pous["TRIAL"])
}

const VARS: &str = "Lanes ARRAY[-1..1] OF Lane, Lone Lane, Alike Other, Count INT, Unit Swap";

fn error(st: &str) -> String {
    match steps(TYPES, VARS, st) {
        Ok(_) => panic!("accepted {st}"),
        Err(error) => error,
    }
}

fn rows(steps: &[Step]) -> Vec<(String, String, Type)> {
    steps
        .iter()
        .map(|step| match step {
            Step::Assign { target, value: Value::Read(Place { name, ty }) } => {
                assert_eq!(target.ty, *ty);
                (target.name.clone(), name.clone(), *ty)
            }
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn members_take_consecutive_rows_in_declaration_order() {
    // Five declarations, then 9 rows for each Lane: Lanes from row 6, Lone from row 33.
    let one = |st: &str| rows(&steps(TYPES, VARS, st).unwrap()).remove(0);
    let row = |n: i32| format!("_lid/1/{n}");
    assert_eq!(one("Lone.ID := Lanes[-1].ID;"), (row(33), row(6), Type::Int));
    assert_eq!(one("Lanes[1].TRACK[2].PY := Lone.SPOT.PX;"), (row(32), row(36), Type::Int));
    assert_eq!(one("lone.total := lanes[0].Total;"), (row(35), row(17), Type::Dint));
}

#[test]
fn a_whole_part_is_copied_member_by_member() {
    use Type::{Bool, Dint, Int};
    let copied = rows(&steps(TYPES, VARS, "Lone := Lanes[0];").unwrap());
    let expected = [Int, Bool, Dint, Int, Int, Int, Int, Int, Int];
    assert_eq!(copied.len(), expected.len());
    for (i, ((target, source, ty), expected)) in copied.into_iter().zip(expected).enumerate() {
        assert_eq!((target, source, ty), (format!("_lid/1/{}", 33 + i), format!("_lid/1/{}", 15 + i), expected));
    }
    assert_eq!(rows(&steps(TYPES, VARS, "Lone.TRACK := Lanes[1].TRACK;").unwrap()).len(), 4);
}

#[test]
fn wrong_members_indexes_and_types_are_refused() {
    for (st, part) in [
        ("Lone.NONE := 1;", "メンバー NONE がありません"),
        ("Lanes[2].ID := 1;", "宣言範囲外"),
        ("Lone.TRACK[0].PX := 1;", "宣言範囲外"),
        ("Lone[0].ID := 1;", "配列でない所"),
        ("Lanes.ID := 1;", "構造体でない所"),
        ("Count.ID := 1;", "未宣言の配列または構造体 COUNT"),
        ("Unit.One := 1;", "外から書くことは未対応"),
        ("Count := Unit.One;", "読めるのは出力だけ"),
        ("Count := Lone;", "型・添字範囲が一致しません"),
        ("Lone := 1;", "全体はここでは使えません"),
        // The members are alike, the type names are not.
        ("Lone.SPOT := Alike;", "型・添字範囲が一致しません"),
        ("Lone.TOTAL := Lone.ID;", "型が一致しません"),
        ("M0 := M1.A;", "ビットを指定できるのは"),
        ("Unit(One := Lone.SPOT, Two := Alike);", "一致しません"),
        ("Unit(One := Lone.SPOT, Two := Lone.SPOT);", "重なっています"),
        ("Unit(One := Lone.SPOT, Two := Lone);", "重なっています"),
        ("Unit(One := Lone.SPOT, Two := Lanes[0]);", "一致しません"),
    ] {
        let error = error(st);
        assert!(error.contains(part), "{st}: {error}");
    }
    assert!(steps(TYPES, VARS, "Unit(One := Lone.SPOT, Two := Lanes[0].TRACK[1]);").is_ok());
}

#[test]
fn unusable_types_are_refused_only_when_a_label_uses_them() {
    for (types, part) in [
        ("Spot: PX INT, PY INT; Lane: AGAIN Lane", "自分を含む"),
        ("Spot: PX INT, PY INT; Lane: NEXT Back; Back: PRIOR Lane", "自分を含む"),
        ("Spot: PX INT, PY INT; Lane: TEXT WSTRING", "TEXT の型は未対応"),
        ("Spot: PX INT, PY INT; Lane: ID INT, id INT", "ID が重複"),
        ("Spot: PX INT, PY INT; Lane: ID INT; lane: ID INT", "定義が重複"),
        ("Spot: PX INT, PY INT; Lane: BIG ARRAY[0..2147483646] OF Wide; Wide: A1 INT, A2 INT, A3 INT", "表現できる範囲"),
    ] {
        let error = steps(types, "Lone Lane", "").err().unwrap_or_else(|| panic!("accepted {types}"));
        assert!(error.contains(part), "{types}: {error}");
    }
    assert!(steps("Spot: PX INT, PY INT; Lane: TEXT WSTRING", "Count INT", "Count := 1;").is_ok());
}

#[test]
fn a_large_structure_stops_before_the_plan_grows() {
    let types = "Spot: PX INT, PY INT; Lane: BIG ARRAY[0..400000000] OF Spot";
    let error = steps(types, "Lone Lane, Next Lane", "Lone := Next;").err().unwrap();
    assert!(error.contains("実行計画が大きすぎます"), "{error}");
}

#[test]
fn the_gx3_side_refuses_structures() {
    let root = xml(project(TYPES, VARS, "").as_bytes()).unwrap();
    let error = parse_pous_for_gx3(&root, true).err().unwrap();
    assert!(error.contains("構造体を含む"), "{error}");
}

#[test]
fn a_diagram_reads_the_outputs_of_an_instance_and_does_not_write_them() {
    let compile_as = |macro_type: bool, language: &str, parts: &str| {
        let group = if language == "LD" { "Rung" } else { "Network" };
        let list = |own: &str| variables("Variable", own);
        let fb = format!(
            r#"<FunctionBlock name="Gives"><Parameters><InputVars>{}</InputVars><OutputVars>{}</OutputVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>On := Given = 1;</ST></BodyContent></MainBody></FunctionBlock><FunctionBlock name="Takes"><Parameters><InputVars>{}</InputVars><InoutVars>{}</InoutVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>;</ST></BodyContent></MainBody></FunctionBlock><FunctionBlock name="Mixes"><Parameters><OutputVars>{}</OutputVars><InoutVars>{}</InoutVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>;</ST></BodyContent></MainBody></FunctionBlock><Program name="Boxes"><Vars>{}</Vars><MainBody><BodyContent xsi:type="{language}"><{group} evaluationOrder="1">{parts}</{group}></BodyContent></MainBody></Program></GlobalNamespace>"#,
            list("Given INT"),
            list("On BOOL, Num INT, Dest Spot, Nums ARRAY[0..2] OF INT").replace("ParamSet=\"", "ParamSet=\"1"),
            list("See INT, SeeSpot Spot, SeeRow ARRAY[0..2] OF INT"),
            list("Num INT, Dest Spot, Row ARRAY[0..2] OF INT").replace("ParamSet=\"", "ParamSet=\"1"),
            list("Num INT, Big DINT, Nums ARRAY[0..2] OF INT, Level REAL"),
            list("Keep INT, Wide DINT, Row ARRAY[0..2] OF INT").replace("ParamSet=\"", "ParamSet=\"1"),
            list("Unit Gives, Taker Takes, Mixer Mixes, Near ARRAY[0..2] OF INT, Into Spot, Row ARRAY[0..2] OF INT, Total INT, No INT, Flag BOOL"),
        );
        let text = project(TYPES, VARS, "").replacen("</GlobalNamespace>", &fb, 1);
        let (mut pous, globals) = parse_project(&xml(text.as_bytes()).unwrap(), true)?;
        for name in ["GIVES", "MIXES"] {
            pous.get_mut(name).unwrap().macro_type = macro_type;
        }
        Lower::new(&pous, &globals)?.program(&pous["BOXES"])
    };
    let compile = |language: &str, parts: &str| compile_as(false, language, parts);
    let link = |id: u32| format!(r#"<ConnectionPointIn><Connection refConnectionPointOutId="{id}"/></ConnectionPointIn>"#);
    let source = |name: &str| format!(r#"<FbdObject xsi:type="DataSource" identifier="{name}"><ConnectionPointOut connectionPointOutId="1"/></FbdObject>"#);
    let sink = |name: &str| format!(r#"<FbdObject xsi:type="DataSink" identifier="{name}">{}</FbdObject>"#, link(1));
    let rail = r#"<LdObject xsi:type="LeftPowerRail"><ConnectionPointOut connectionPointOutId="1"/></LdObject>"#;
    let ladder = |contact: &str, coil: &str| {
        format!(
            r#"{rail}<LdObject xsi:type="Contact" operand="{contact}">{}<ConnectionPointOut connectionPointOutId="2"/></LdObject><LdObject xsi:type="Coil" operand="{coil}">{}</LdObject>"#,
            link(1),
            link(2)
        )
    };
    for name in ["Unit.On", "Unit.Num.3", "Unit.Nums[1].F"] {
        assert!(compile("LD", &ladder(name, "Flag")).is_ok(), "{name}");
    }
    for name in ["Unit.Num", "Unit.Dest.PY", "Unit.Nums[2]"] {
        assert_eq!(compile("FBD", &(source(name) + &sink("Total"))).unwrap().len(), 2, "{name}");
    }
    // The instance of a macro type FB keeps what it had when a ladder wires a number to one variable.
    let wired = |pin: &str, after: &str| {
        format!(
            r#"{}<FbdObject xsi:type="Block" typeName="Gives" instanceName="Unit"><InputVariables><InputVariable parameterName="Given">{}</InputVariable></InputVariables><OutputVariables><OutputVariable parameterName="{pin}"><ConnectionPointOut connectionPointOutId="5"/></OutputVariable></OutputVariables></FbdObject>{after}"#,
            source("No"), link(1)
        )
    };
    let to = |id: u32, name: &str| format!(r#"<FbdObject xsi:type="DataSink" identifier="{name}">{}</FbdObject>"#, link(id));
    let from = |id: u32, name: &str| format!(r#"<FbdObject xsi:type="DataSource" identifier="{name}"><ConnectionPointOut connectionPointOutId="{id}"/></FbdObject>"#);
    let read_after = |name: &str| from(7, name) + &to(7, "Total");
    for own in [false, true] {
        let steps = compile_as(own, "LD", &wired("Num", &(to(5, "D9") + &read_after("Unit.Num")))).unwrap();
        // The subroutine type goes through the wire. The macro type writes D9 in the body, which here does not write it.
        let reads_itself = steps.iter().any(|step| matches!(step, Step::Assign { target, value: Value::Read(from) } if target.name == "D9" && from.name == "D9"));
        assert_eq!(reads_itself, own, "{steps:?}");
    }
    for (language, pin, after) in [
        ("FBD", "Num", to(5, "D9") + &read_after("Unit.Num")),
        ("LD", "Num", to(5, "D9") + &to(5, "D8") + &read_after("Unit.Num")),
        ("LD", "On", to(5, "M9") + &from(7, "Unit.On") + &to(7, "Flag")),
        ("LD", "Dest", to(5, "Into") + &read_after("Unit.Dest.PX")),
        ("LD", "Nums", to(5, "Row") + &read_after("Unit.Nums[1]")),
    ] {
        compile_as(false, language, &wired(pin, &after)).unwrap();
        let error = compile_as(true, language, &wired(pin, &after)).err().unwrap_or_else(|| panic!("accepted {language} {pin} {after}"));
        assert!(error.contains("端子にも結んだ"), "{pin}: {error}");
    }
    // Another output of the same call can be read, and so can one whose wire leads nowhere.
    compile_as(true, "LD", &wired("Num", &read_after("Unit.Num"))).unwrap();
    compile_as(true, "FBD", &wired("Num", &(to(5, "D9") + &read_after("Unit.Dest.PX")))).unwrap();
    // What is copied after the body must not reach the variable that the body writes at the end of a wire.
    let mixed = |outputs: [&str; 3], inouts: [&str; 3]| {
        let (mut text, mut pins, mut wires, mut sinks) = (String::new(), String::new(), String::new(), String::new());
        for (at, (pin, name)) in ["Keep", "Wide", "Row"].into_iter().zip(inouts).enumerate() {
            text += &from(at as u32 + 11, name);
            pins += &format!(r#"<InOutVariable parameterName="{pin}">{}</InOutVariable>"#, link(at as u32 + 11));
        }
        for (at, (pin, name)) in ["Num", "Big", "Nums"].into_iter().zip(outputs).enumerate() {
            let id = at as u32 + 21;
            wires += &format!(r#"<OutputVariable parameterName="{pin}"><ConnectionPointOut connectionPointOutId="{id}"/></OutputVariable>"#);
            sinks += &to(id, name);
        }
        format!(r#"{text}<FbdObject xsi:type="Block" typeName="Mixes" instanceName="Mixer"><InOutVariables>{pins}</InOutVariables><OutputVariables>{wires}</OutputVariables></FbdObject>{sinks}"#)
    };
    for (outputs, inouts, apart) in [
        (["D9", "D30", "Row"], ["D8", "D10", "Near"], true),
        (["D9", "D30", "Row"], ["D9", "D10", "Near"], false),
        (["D11", "D30", "Row"], ["D8", "D10", "Near"], false),
        (["D9", "D30", "Row"], ["D31", "D10", "Near"], false),
        (["Near[1]", "D30", "Row"], ["D8", "D10", "Near"], false),
        (["Near[2]", "D30", "Near"], ["D8", "D10", "Row"], false),
        (["Into.PX", "D30", "Near"], ["D8", "D10", "Row"], true),
        // The body writes both of these.
        (["D30", "D30", "Row"], ["D8", "D10", "Near"], true),
    ] {
        let parts = mixed(outputs, inouts);
        compile_as(false, "LD", &parts).unwrap();
        compile_as(true, "FBD", &parts).unwrap();
        let own = compile_as(true, "LD", &parts);
        assert!(own.as_ref().err().map_or(apart, |error| !apart && error.contains("出力を結んだ変数が")), "{outputs:?} {inouts:?}: {own:?}");
    }
    // A number that is wired twice is copied, a DINT and a REAL to both words of the device.
    for pin in ["Big", "Level"] {
        for (num, apart) in [("D29", true), ("D30", false), ("D31", false), ("D32", true), ("D41", false), ("D42", true)] {
            let parts = mixed([num, "D30", "Row"], ["D8", "D10", "Near"]).replace("\"Big\"", &format!("\"{pin}\"")) + &to(22, "D40");
            compile_as(false, "LD", &parts).unwrap();
            let own = compile_as(true, "LD", &parts);
            assert!(own.as_ref().err().map_or(apart, |error| !apart && error.contains("出力を結んだ変数が")), "{pin} {num}: {own:?}");
        }
    }
    // Every pin of the other FB is given, so one name at a time is what is refused.
    let taker = |see: [&str; 3], change: [&str; 3]| {
        let (mut sources, mut pins) = (String::new(), [String::new(), String::new()]);
        let named = ["See", "SeeSpot", "SeeRow", "Num", "Dest", "Row"];
        for (at, (pin, name)) in named.into_iter().zip(see.into_iter().chain(change)).enumerate() {
            let id = at as u32 + 11;
            sources += &format!(r#"<FbdObject xsi:type="DataSource" identifier="{name}"><ConnectionPointOut connectionPointOutId="{id}"/></FbdObject>"#);
            let tag = if at < 3 { "InputVariable" } else { "InOutVariable" };
            pins[at / 3] += &format!(r#"<{tag} parameterName="{pin}">{}</{tag}>"#, link(id));
        }
        let [inputs, inouts] = pins;
        format!(r#"{sources}<FbdObject xsi:type="Block" typeName="Takes" instanceName="Taker"><InOutVariables>{inouts}</InOutVariables><InputVariables>{inputs}</InputVariables></FbdObject>"#)
    };
    let read = ["Unit.Num", "Unit.Dest", "Unit.Nums"];
    for language in ["LD", "FBD"] {
        compile(language, &taker(read, ["Total", "Into", "Row"])).unwrap();
        for change in [
            ["Unit.Num", "Into", "Row"],
            ["Unit.Dest.PX", "Into", "Row"],
            ["Unit.Nums[1]", "Into", "Row"],
            ["Total", "Unit.Dest", "Row"],
            ["Total", "Into", "Unit.Nums"],
        ] {
            let error = compile(language, &taker(read, change)).err().unwrap_or_else(|| panic!("accepted {change:?}"));
            assert!(error.contains("外から書く"), "{change:?}: {error}");
        }
    }
    for (language, parts, reason) in [
        ("LD", ladder("Unit.Given", "Flag"), "出力だけ"),
        ("FBD", source("Unit.Nums[No]") + &sink("Total"), "添字は整数定数だけ"),
        ("LD", ladder("Flag", "Unit.On"), "外から書く"),
        ("FBD", source("Unit.Given") + &sink("Total"), "出力だけ"),
        ("FBD", source("Unit.On") + &sink("Total"), "型が一致しません"),
        ("FBD", source("Unit.Dest") + &sink("Into"), "直に結ぶ形は未対応"),
        ("FBD", source("Total") + &sink("Unit.Num"), "外から書く"),
        ("FBD", source("Flag") + &sink("Unit.Num.3"), "外から書く"),
        ("FBD", source("Total") + &sink("Unit.Dest.PX"), "外から書く"),
        ("FBD", source("Total") + &sink("Unit.Nums[1]"), "外から書く"),
        ("FBD", source("Total") + &sink("Unit.Given"), "外から書く"),
    ] {
        let error = compile(language, &parts).err().unwrap_or_else(|| panic!("accepted, expected {reason}: {parts}"));
        assert!(error.contains(reason), "{reason}: {error}");
    }
}

#[test]
fn a_block_of_a_diagram_takes_and_gives_whole_arrays_and_structures() {
    let link = |id: u32| format!(r#"<ConnectionPointIn><Connection refConnectionPointOutId="{id}"/></ConnectionPointIn>"#);
    let out = |id: u32| format!(r#"<ConnectionPointOut connectionPointOutId="{id}"/>"#);
    let source = |name: &str, id: u32| format!(r#"<FbdObject xsi:type="DataSource" identifier="{name}">{}</FbdObject>"#, out(id));
    let sink = |name: &str, id: u32| format!(r#"<FbdObject xsi:type="DataSink" identifier="{name}">{}</FbdObject>"#, link(id));
    let block = |ins: &[(&str, u32)], outs: &[(&str, u32)]| {
        let ins: String = ins.iter().map(|(name, id)| format!(r#"<InputVariable parameterName="{name}">{}</InputVariable>"#, link(*id))).collect();
        let outs: String = outs.iter().map(|(name, id)| format!(r#"<OutputVariable parameterName="{name}">{}</OutputVariable>"#, out(*id))).collect();
        format!(r#"<FbdObject xsi:type="Block" typeName="Rows" instanceName="Unit"><InputVariables>{ins}</InputVariables><OutputVariables>{outs}</OutputVariables></FbdObject>"#)
    };
    let list = |own: &[(&str, &str)]| -> String {
        own.iter().enumerate().map(|(i, (name, ty))| format!(r#"<Variable name="{name}" orderWithinParamSet="{i}"><Type><TypeName>{ty}</TypeName></Type></Variable>"#)).collect()
    };
    let compile = |macro_type: bool, body: String| {
        let row = "ARRAY[0..2] OF INT";
        let fb = format!(
            r#"<FunctionBlock name="Rows"><Parameters><InputVars>{}</InputVars><OutputVars>{}</OutputVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>Dest[1] := Src[2]; Copy := One;</ST></BodyContent></MainBody></FunctionBlock><Program name="Boxes"><Vars>{}</Vars><MainBody><BodyContent xsi:type="FBD"><Network evaluationOrder="1">{body}</Network></BodyContent></MainBody></Program></GlobalNamespace>"#,
            list(&[("Src", row), ("One", "Spot")]),
            list(&[("Dest", row), ("Copy", "Spot")]).replace("ParamSet=\"", "ParamSet=\"1"),
            list(&[("From", row), ("Into", row), ("Short", "ARRAY[0..1] OF INT"), ("Lone", "Lane"), ("Num", "INT"), ("Unit", "Rows")]),
        );
        let text = project(TYPES, VARS, "").replacen("</GlobalNamespace>", &fb, 1);
        let (mut pous, globals) = parse_project(&xml(text.as_bytes()).unwrap(), true)?;
        pous.values_mut().filter(|pou| pou.name.eq_ignore_ascii_case("Rows")).for_each(|pou| pou.macro_type = macro_type);
        Lower::new(&pous, &globals)?.program(&pous["BOXES"])
    };
    let sources = source("From", 1) + &source("Lone.SPOT", 2);
    let all: &[(&str, u32)] = &[("Src", 1), ("One", 2)];
    let whole = sources.clone() + &block(all, &[("Dest", 3), ("Copy", 4)]) + &sink("Into", 3) + &sink("Lone.SPOT", 4);
    for macro_type in [false, true] {
        // Three elements and two members: to the wires, the FB, its body, the wires, and the labels.
        assert_eq!(compile(macro_type, whole.clone()).unwrap().len(), 5 + 5 + 3 + 5 + 5);
        // Nothing takes the outputs, and one output feeds the next call.
        assert_eq!(compile(macro_type, sources.clone() + &block(all, &[])).unwrap().len(), 5 + 5 + 3);
        let twice = sources.clone() + &block(all, &[("Dest", 3)]) + &block(&[("Src", 3), ("One", 2)], &[("Dest", 5)]) + &sink("Into", 5);
        assert_eq!(compile(macro_type, twice).unwrap().len(), 5 + (5 + 3 + 3) * 2 + 3);
    }
    for (body, reason) in [
        (sources.clone() + &block(&[("Src", 1)], &[]), "接続されていない"),
        (source("Short", 1) + &source("Lone.SPOT", 2) + &block(all, &[]), "型が一致しません"),
        (source("Num", 1) + &source("Lone.SPOT", 2) + &block(all, &[]), "型が一致しません"),
        (sources.clone() + &block(all, &[("Dest", 3)]) + &sink("Short", 3), "一致しません"),
        (sources.clone() + &block(all, &[("Dest", 3)]) + &sink("Num", 3), "一致しません"),
        (source("Lone.SPOT", 2) + &sink("Lone.SPOT", 2), "直に結ぶ形は未対応"),
    ] {
        let error = compile(false, body).err().unwrap_or_else(|| panic!("accepted, expected {reason}"));
        assert!(error.contains(reason), "{reason}: {error}");
    }
}

#[test]
fn diagram_terminals_take_members_and_whole_structures() {
    let source = |identifier: &str, id: u32| format!(r#"<FbdObject xsi:type="DataSource" identifier="{identifier}"><ConnectionPointOut connectionPointOutId="{id}"/></FbdObject>"#);
    let link = |id: u32| format!(r#"<ConnectionPointIn><Connection refConnectionPointOutId="{id}"/></ConnectionPointIn>"#);
    let pin = |name: &str, id: u32| format!(r#"<InOutVariable parameterName="{name}">{}</InOutVariable>"#, link(id));
    let body = format!(
        r#"<BodyContent xsi:type="LD"><Rung evaluationOrder="1"><LdObject xsi:type="LeftPowerRail"><ConnectionPointOut connectionPointOutId="1"/></LdObject><LdObject xsi:type="Contact" operand="Lone.READY">{}<ConnectionPointOut connectionPointOutId="2"/></LdObject><LdObject xsi:type="Coil" operand="Lanes[1].READY">{}</LdObject></Rung><Rung evaluationOrder="2">{}<FbdObject xsi:type="DataSink" identifier="Lanes[0].TOTAL">{}</FbdObject>{}{}<FbdObject xsi:type="Block" typeName="Swap" instanceName="Unit"><InOutVariables>{}{}</InOutVariables></FbdObject></Rung></BodyContent>"#,
        link(1),
        link(2),
        source("Lone.TOTAL", 3),
        link(3),
        source("Lone.SPOT", 4),
        source("Lanes[0].TRACK[1]", 5),
        pin("One", 4),
        pin("Two", 5),
    );
    let text = project(TYPES, VARS, "").replace(r#"<BodyContent xsi:type="ST"><ST></ST></BodyContent>"#, &body);
    let root = xml(text.as_bytes()).unwrap();
    let (pous, globals) = parse_project(&root, true).unwrap();
    let steps = Lower::new(&pous, &globals).unwrap().program(&pous["TRIAL"]).unwrap();
    let written: Vec<_> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Assign { target, .. } if target.name.starts_with("_lid/1/") => Some((target.name.as_str(), target.ty)),
            _ => None,
        })
        .collect();
    // The coil, the sink, then both structures the block may have changed.
    assert_eq!(written, [
        ("_lid/1/25", Type::Bool),
        ("_lid/1/17", Type::Dint),
        ("_lid/1/36", Type::Int),
        ("_lid/1/37", Type::Int),
        ("_lid/1/20", Type::Int),
        ("_lid/1/21", Type::Int),
    ]);
    // An INT member next to another one is not a 32-bit device.
    let error = text.replace("Lone.TOTAL", "Lone.ID");
    let (pous, globals) = parse_project(&xml(error.as_bytes()).unwrap(), true).unwrap();
    assert!(Lower::new(&pous, &globals).unwrap().program(&pous["TRIAL"]).err().unwrap().contains("型が一致しません"));
}
