use crate::plcopen::{drop_unused_programs, executions, lower::Lower, parse_project, schedule, Execution, structs::parse_pous_for_gx3, xml, Node};
use gx3sim_ir::plcopen::{Step, Type, Value};

const GLOBALS: &str = "Total INT, Wide DINT, List ARRAY[0..3] OF INT, Lone Spot, Pair ARRAY[0..1] OF Spot";
const CONSTANTS: &str = "LAST INT 3, BIG DINT 70000, RATE REAL 1.5, READY BOOL true, LOW INT -1";

fn variables(list: &str) -> String {
    list.split(", ")
        .filter(|own| !own.is_empty())
        .enumerate()
        .map(|(i, own)| {
            let (name, ty) = own.split_once(' ').unwrap();
            format!(r#"<Variable name="{name}" orderWithinParamSet="{i}"><Type><TypeName>{ty}</TypeName></Type></Variable>"#)
        })
        .collect()
}

fn constants(list: &str) -> String {
    list.split(", ")
        .filter(|own| !own.is_empty())
        .map(|own| {
            let [name, ty, value] = own.split(' ').collect::<Vec<_>>()[..] else { panic!("{own}") };
            format!(r#"<Variable name="{name}"><Type><TypeName>{ty}</TypeName></Type><InitialValue><SimpleValue value="{value}"/></InitialValue></Variable>"#)
        })
        .collect()
}

fn project(globals: &str, body: &str) -> String {
    format!(
        r#"<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><Types><GlobalNamespace><DataTypeDecl name="Spot"><UserDefinedTypeSpec xsi:type="StructTypeSpec">{}</UserDefinedTypeSpec></DataTypeDecl><FunctionBlock name="Swap"><Parameters><InoutVars>{}</InoutVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>One.PX := Two.PY; Total := Total + 1;</ST></BodyContent></MainBody></FunctionBlock><FunctionBlock name="Outer"><Parameters><InoutVars><Variable name="Io" orderWithinParamSet="0"><Type><TypeName>INT</TypeName></Type></Variable></InoutVars></Parameters><Vars><Variable name="Inner"><Type><TypeName>Swap</TypeName></Type></Variable></Vars><MainBody><BodyContent xsi:type="ST"><ST>Io := Io + 1;</ST></BodyContent></MainBody></FunctionBlock><Program name="Trial"><Vars>{}</Vars><Vars constant="true">{}</Vars><MainBody>{body}</MainBody></Program></GlobalNamespace></Types><Instances><Configuration name="C"><Resource name="MAIN"><AddData><Data name="http://www.mitsubishielectric.com/xml/ResourceExecutionType"><ResourceExecutionType type="scan"/></Data></AddData><ProgramInstance name="Trial" typeName="pou" evaluationOrder="1"/></Resource>{globals}</Configuration></Instances></Project>"#,
        variables("PX INT, PY INT").replace("<Variable", "<Member").replace("</Variable", "</Member"),
        variables("One Spot, Two Spot"),
        variables("Count INT, Real REAL, Long DINT, Flag BOOL, Own Spot, Pads ARRAY[0..3] OF INT, Unit Swap, Nest Outer"),
        constants("STEP INT 2"),
    )
}

fn st(text: &str) -> String {
    let text = text.replace('<', "&lt;").replace('>', "&gt;");
    let globals = format!(
        r#"<GlobalVars constant="false">{}</GlobalVars><GlobalVars constant="true">{}</GlobalVars>"#,
        variables(GLOBALS),
        constants(CONSTANTS)
    );
    project(&globals, &format!(r#"<BodyContent xsi:type="ST"><ST>{text}</ST></BodyContent>"#))
}

fn lowered(source: &str) -> crate::Result<Vec<Step>> {
    let root: Node = xml(source.as_bytes())?;
    assert_eq!(schedule(&root)?.len(), 1);
    let (pous, globals) = parse_project(&root, true)?;
    Lower::new(&pous, &globals)?.program(&pous["TRIAL"])
}

fn refused(source: &str, part: &str) {
    let error = lowered(source).err().unwrap_or_else(|| panic!("accepted, expected {part}"));
    assert!(error.contains(part), "{part}: {error}");
}

#[test]
fn global_labels_have_one_table_for_every_pou() {
    // Five declarations in scope 1, then List from row 6, Lone from row 10 and Pair from row 12.
    let steps = lowered(&st("Count := lone.py; Unit(One := Pair[1], Two := Own); Total := List[LAST];")).unwrap();
    let written: Vec<_> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Assign { target, value: Value::Read(from) } => Some((target.name.as_str(), from.name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(written[0], ("_lid/2/1", "_lid/1/11"));
    // Pair[1] goes into the VAR_IN_OUT of the FB, whose scope is 3, and back.
    assert_eq!(written[1], ("_lid/3/3", "_lid/1/14"));
    assert!(written.contains(&("_lid/1/14", "_lid/3/3")));
    assert_eq!(*written.last().unwrap(), ("_lid/1/1", "_lid/1/9"));
    // The FB counts in the global label, not in one of its own.
    assert!(steps.iter().any(|step| matches!(step, Step::Assign { target, value: Value::Binary(..) } if target.name == "_lid/1/1")));
}

#[test]
fn constants_become_literals_wherever_a_literal_can_stand() {
    let one = |text: &str| lowered(&st(text)).unwrap().remove(0);
    let assigned = |text: &str| match one(text) {
        Step::Assign { value, .. } => value,
        other => panic!("{other:?}"),
    };
    assert!(matches!(assigned("Count := last;"), Value::Int(3)));
    assert!(matches!(assigned("Count := STEP;"), Value::Int(2)));
    assert!(matches!(assigned("Long := BIG;"), Value::Dint(70_000)));
    assert!(matches!(assigned("Real := RATE;"), Value::Real(value) if value == 1.5));
    assert!(matches!(assigned("Flag := READY;"), Value::Bool(true)));
    let Step::Case { arms, .. } = one("CASE Count OF LOW..0, LAST: Count := 1; STEP: ; END_CASE;") else { panic!() };
    let ranges: Vec<_> = arms.iter().map(|(ranges, _)| ranges.as_slice()).collect();
    assert_eq!(ranges, [&[(-1, 0), (3, 3)][..], &[(2, 2)][..]]);
    let Step::For { first, last, step, .. } = one("FOR Total := LOW TO LAST BY STEP DO END_FOR;") else { panic!() };
    assert!(matches!((first, last, step), (Value::Int(-1), Value::Int(3), Value::Int(2))));
    // A calculation with a constant is still a variable index.
    assert!(matches!(one("List[LAST - 1] := 1;"), Step::AssignElement { .. }));
}

#[test]
fn a_diagram_reads_constants_and_global_labels() {
    let body = |target: &str| {
        format!(r#"<BodyContent xsi:type="FBD"><Network evaluationOrder="1"><FbdObject xsi:type="DataSource" identifier="LAST"><ConnectionPointOut connectionPointOutId="1"/></FbdObject><FbdObject xsi:type="DataSink" identifier="{target}"><ConnectionPointIn><Connection refConnectionPointOutId="1"/></ConnectionPointIn></FbdObject></Network></BodyContent>"#)
    };
    let source = |target: &str| {
        let globals = format!(
            r#"<GlobalVars>{}</GlobalVars><GlobalVars constant="true">{}</GlobalVars>"#,
            variables(GLOBALS),
            constants(CONSTANTS)
        );
        project(&globals, &body(target))
    };
    refused(&source("Pair[STEP].PX"), "宣言範囲外");
    let steps = lowered(&source("List[STEP]")).unwrap();
    assert!(matches!(&steps[0], Step::Assign { value: Value::Int(3), .. }), "{steps:?}");
    assert!(matches!(&steps[1], Step::Assign { target, .. } if target.name == "_lid/1/8" && target.ty == Type::Int));
    refused(&source("LAST"), "定数 LAST には書けません");
}

#[test]
fn what_cannot_be_written_or_shared_is_refused() {
    for (text, part) in [
        ("LAST := 1;", "定数 LAST には書けません"),
        ("STEP := 1;", "定数 STEP には書けません"),
        ("FOR LAST := 0 TO 3 DO END_FOR;", "定数 LAST には書けません"),
        ("Unit(One := Lone, Two := Lone);", "重なっています"),
        ("Unit(One := Pair[0], Two := LAST);", "書込み可能な変数"),
        ("Unit(One := Own, Two := Lone); Nest(Io := Total);", "TOTAL を、FBの本文でも TOTAL として直に使う"),
        ("List[RATE] := 1;", "整数定数"),
        ("List[BIG] := 1;", "宣言範囲外"),
        ("Count := BIG;", "型が一致しません"),
        ("CASE Count OF BIG: Count := 1; END_CASE;", "整数定数"),
        ("CASE Count OF Total: Count := 1; END_CASE;", "整数定数"),
    ] {
        refused(&st(text), part);
    }
    lowered(&st("Nest(Io := Count);")).unwrap();
    // The rows of a label of the program and those of a global one are not the same rows.
    lowered(&st("Unit(One := Own, Two := Lone);")).unwrap();
}

#[test]
fn a_function_sees_no_global_label() {
    let with = |body: &str| {
        let function = format!(
            r#"<Function name="Scale"><ResultType><TypeName>INT</TypeName></ResultType><Parameters><InputVars><Variable name="No" orderWithinParamSet="0"><Type><TypeName>INT</TypeName></Type></Variable></InputVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>{body}</ST></BodyContent></MainBody></Function><Program"#
        );
        st("Count := Scale(LAST);").replacen("<Program", &function, 1)
    };
    lowered(&with("Scale := No + 1;")).unwrap();
    for (body, name) in [
        ("Scale := No * LAST;", "LAST"),
        ("IF No = 1 THEN Scale := List[No]; END_IF;", "LIST"),
        ("Total := No;", "TOTAL"),
    ] {
        refused(&with(body), &format!("グローバルラベル {name} は使えません"));
    }
}

#[test]
fn unsupported_declarations_are_refused() {
    let globals = |text: &str| project(text, r#"<BodyContent xsi:type="ST"><ST>;</ST></BodyContent>"#);
    let fixed = |own: &str| globals(&format!(r#"<GlobalVars constant="true">{}</GlobalVars>"#, constants(own)));
    let plain = |own: &str| globals(&format!("<GlobalVars>{}</GlobalVars>", variables(own)));
    lowered(&globals("")).unwrap();
    lowered(&plain("Total INT")).unwrap();
    // The name of the program itself.
    lowered(&plain("Trial INT")).unwrap();
    for (source, part) in [
        (fixed("LAST INT 1").replace("constant=\"true\"><Variable name=\"LAST\"", "constant=\"true\" retain=\"true\"><Variable name=\"LAST\""), "定数に停電保持"),
        (plain("Other Swap").replace("<GlobalVars>", r#"<GlobalVars retain="true">"#), "未対応です"),
        (
            plain("Total INT").replace("<GlobalVars>", r#"<GlobalVars retain="true">"#).replace("</Variable></GlobalVars>", r#"<Address address="SD10"/></Variable></GlobalVars>"#),
            "停電保持のラベルの番地 SD10",
        ),
        (plain("Total INT").replace("</Type></Variable></GlobalVars>", r#"</Type><InitialValue/></Variable></GlobalVars>"#), "InitialValue"),
        (plain("Total INT, total DINT"), "重複"),
        (plain("Other Swap"), "未対応です"),
        (plain("Count INT"), "グローバルラベルと同じ名前のラベル COUNT"),
        (fixed("STEP INT 1"), "グローバルラベルと同じ名前のラベル STEP"),
        (plain("Swap INT"), "同じ名前のFB"),
        (fixed("LAST INT 40000"), "読めません"),
        (fixed("LAST REAL inf"), "読めません"),
        (fixed("LAST REAL 1.0E-99"), "読めません"),
        (fixed("LAST REAL 1.0E-999"), "読めません"),
        (fixed("LAST BOOL 2"), "読めません"),
        (fixed("LAST Spot 1"), "未対応です"),
        (globals(&format!(r#"<GlobalVars constant="true">{}</GlobalVars>"#, variables("LAST INT"))), "初期値がありません"),
        (globals("<AccessVars/>"), "未対応の要素 AccessVars"),
    ] {
        let error = xml(source.as_bytes())
            .and_then(|root| {
                schedule(&root)?;
                let (pous, globals) = parse_project(&root, true)?;
                Lower::new(&pous, &globals)?.program(&pous["TRIAL"])
            })
            .err()
            .unwrap_or_else(|| panic!("accepted, expected {part}"));
        assert!(error.to_uppercase().contains(&part.to_uppercase()), "{part}: {error}");
    }
}

/// One retained and one plain declaration of each kind. `Unit` is called twice, `Idle` never.
fn retained_project() -> String {
    let source = project(
        &format!(r#"<GlobalVars>{}</GlobalVars><GlobalVars retain="true">{}</GlobalVars>"#, variables("Total INT"), variables("Kept DINT, Row ARRAY[1..2] OF Spot")),
        r#"<BodyContent xsi:type="ST"><ST>Unit(); Again(); Unit();</ST></BodyContent>"#,
    );
    let swap = source.find(r#"<FunctionBlock name="Swap">"#).unwrap()..source.find(r#"<Program name="Trial">"#).unwrap();
    let block = format!(
        r#"<FunctionBlock name="Swap"><Parameters><OutputVars retain="true">{}</OutputVars></Parameters><Vars>{}</Vars><Vars retain="true">{}</Vars><MainBody><BodyContent xsi:type="ST"><ST>;</ST></BodyContent></MainBody></FunctionBlock>"#,
        variables("Out INT"),
        variables("Lost INT"),
        variables("Pads ARRAY[0..1] OF INT"),
    );
    source.replace(&source[swap], &block).replace(
        &variables("Count INT, Real REAL, Long DINT, Flag BOOL, Own Spot, Pads ARRAY[0..3] OF INT, Unit Swap, Nest Outer"),
        &variables("Unit Swap, Again Swap, Idle Swap"),
    )
}

fn retained(source: &str) -> crate::Result<Vec<(String, i64)>> {
    let root = xml(source.as_bytes())?;
    let (pous, globals) = parse_project(&root, true)?;
    let mut lower = Lower::new(&pous, &globals)?;
    lower.program(&pous["TRIAL"])?;
    Ok(lower.retained)
}

#[test]
fn retained_variables_are_listed_once_for_each_instance() {
    let rows = |scope: &str, rows: &[i64]| rows.iter().map(|row| (scope.to_owned(), *row)).collect::<Vec<_>>();
    // Scope 1 is global: Kept is row 2, and Row has two structures of two from row 4.
    // Scope 2 is the program. In each called instance Out is row 1 and Pads has rows 4 and 5.
    let expected = [rows("1", &[2, 4, 5, 6, 7]), rows("3", &[1, 4, 5]), rows("4", &[1, 4, 5])].concat();
    assert_eq!(retained(&retained_project()).unwrap(), expected);
}

#[test]
fn retention_is_refused_where_gx_works3_has_no_class_for_it() {
    let source = retained_project();
    let vars = r#"<Vars retain="true">"#;
    for (changed, part) in [
        (source.replace(r#"<OutputVars retain="true">"#, r#"<InputVars retain="true">"#).replace("</OutputVars>", "</InputVars>"), "InputVars の停電保持"),
        (source.replace(vars, r#"<TempVars retain="true">"#).replace("</Vars><MainBody><BodyContent xsi:type=\"ST\"><ST>;", "</TempVars><MainBody><BodyContent xsi:type=\"ST\"><ST>;"), "TempVars"),
        (source.replace(vars, r#"<Vars retain="true" constant="true">"#), "定数"),
        (source.replace(r#"<Program name="Trial"><Vars>"#, r#"<Program name="Trial"><Vars retain="true">"#), "FBのインスタンス UNIT"),
        (source.replace("ARRAY[0..1] OF INT", "ARRAY[0..2000000] OF INT"), "大きすぎます"),
    ] {
        assert_ne!(changed, source);
        let error = retained(&changed).err().unwrap_or_else(|| panic!("accepted, expected {part}"));
        assert!(error.contains(part), "{part}: {error}");
    }
}

#[test]
fn execution_types_are_told_apart_and_the_gx3_side_takes_scan_only() {
    let body = r#"<BodyContent xsi:type="ST"><ST>;</ST></BodyContent>"#;
    let scan = project("", body);
    let file = |kind: &str| {
        let own = scan[scan.find("<Resource ").unwrap()..scan.find("</Resource>").unwrap() + 11]
            .replace(r#"type="scan""#, &format!(r#"type="{kind}""#))
            .replace(r#"name="MAIN""#, r#"name="OTHER""#);
        xml(scan.replace("</Resource>", &format!("</Resource>{own}")).as_bytes()).unwrap()
    };
    for (kind, expected) in [
        ("initial", Execution::Initial),
        ("scan", Execution::Scan),
        ("standby", Execution::Standby),
        ("noExecution", Execution::None),
        ("fixedScan", Execution::FixedScan),
        ("event", Execution::Event),
    ] {
        let root = file(kind);
        let read = executions(&root).unwrap();
        assert!(read.len() == 2 && read[0].execution == Execution::Scan && read[1].execution == expected, "{kind}");
        assert_eq!(read[1].file, "OTHER");
        assert_eq!(schedule(&root).is_ok(), kind == "scan", "{kind}");
    }
    assert!(executions(&file("other")).err().unwrap().contains("実行種別 other"));
    let only_initial = xml(scan.replace(r#"type="scan""#, r#"type="initial""#).as_bytes()).unwrap();
    assert!(executions(&only_initial).err().unwrap().contains("スキャン実行する ProgramInstance がありません"));
}

#[test]
fn ei_and_di_are_told_apart_from_functions() {
    let steps = lowered(&st("EI(Flag); IF Flag THEN DI(EN := TRUE); END_IF;")).unwrap();
    assert!(matches!(steps[0], Step::Interrupts { condition: Value::Read(_), enable: true }));
    assert!(Step::enables_interrupts(&steps) && !Step::enables_interrupts(&steps[1..]));
    for text in ["EI();", "EI(Count);", "EI(Flag, Flag);", "DI(IN := Flag);", "Flag := EI(Flag);"] {
        assert!(lowered(&st(text)).is_err(), "{text}");
    }
}

#[test]
fn a_program_that_never_runs_does_not_have_to_be_readable() {
    let source = project("", r#"<BodyContent xsi:type="ST"><ST>;</ST></BodyContent>"#);
    let spare = r#"<Program name="Spare"><MainBody><BodyContent xsi:type="ST"><ST>WHILE TRUE DO ; END_WHILE;</ST></BodyContent></MainBody></Program></GlobalNamespace>"#;
    let own = source[source.find("<Resource ").unwrap()..source.find("</Resource>").unwrap() + 11]
        .replace(r#"name="MAIN""#, r#"name="SPARE""#)
        .replace(r#"name="Trial""#, r#"name="Spare""#);
    let with = |kind: &str, spare: &str| {
        let own = own.replace(r#"type="scan""#, &format!(r#"type="{kind}""#));
        let source = source.replace("</GlobalNamespace>", spare).replace("</Resource>", &format!("</Resource>{own}"));
        let mut root = xml(source.as_bytes()).unwrap();
        drop_unused_programs(&mut root)?;
        parse_project(&root, true).map(|(pous, _)| pous.contains_key("SPARE"))
    };
    for kind in ["standby", "noExecution"] {
        assert!(!with(kind, spare).unwrap(), "{kind}");
        assert!(with(kind, "</GlobalNamespace>").unwrap_err().contains("プログラム SPARE がありません"), "{kind}");
    }
    for kind in ["scan", "initial"] {
        assert!(with(kind, spare).unwrap_err().starts_with("Spare: "), "{kind}");
    }
}

#[test]
fn the_gx3_side_refuses_globals_and_constants() {
    let own_types = |source: String| {
        let types = source.find("<DataTypeDecl").unwrap()..source.find("</DataTypeDecl>").unwrap() + 15;
        source.replace(&source[types], "").replace("Spot</TypeName>", "INT</TypeName>").replace("One.PX := Two.PY; Total := Total + 1;", "One := Two;")
    };
    let body = r#"<BodyContent xsi:type="ST"><ST>;</ST></BodyContent>"#;
    let refuse = |source: &str| parse_pous_for_gx3(&xml(source.as_bytes()).unwrap(), true).map(|_| ());
    let local = own_types(project("", body));
    assert!(refuse(&local).unwrap_err().contains("定数"));
    let without = local.replace(&constants("STEP INT 2"), "");
    refuse(&without).unwrap();
    let retained = without.replace(r#"<Program name="Trial"><Vars>"#, &format!(r#"<Program name="Trial"><Vars retain="true">{}</Vars><Vars>"#, variables("Kept INT")));
    assert!(refuse(&retained).unwrap_err().contains("停電保持"));
    let global = without.replace("</Configuration>", &format!("<GlobalVars>{}</GlobalVars></Configuration>", variables("Total INT")));
    assert!(refuse(&global).unwrap_err().contains("グローバルラベル"));
}

/// `Label TYPE @D10` in the global labels.
fn with_addresses(labels: &str, text: &str) -> String {
    let labels: String = labels
        .split(", ")
        .map(|own| {
            let (own, address) = own.split_once(" @").unwrap_or((own, ""));
            let var = variables(own);
            if address.is_empty() { var } else { var.replace("</Variable>", &format!(r#"<Address address="{address}"/></Variable>"#)) }
        })
        .collect();
    let globals = format!(r#"<GlobalVars>{labels}</GlobalVars>"#);
    project(&globals, &format!(r#"<BodyContent xsi:type="ST"><ST>{text}</ST></BodyContent>"#))
}

const ADDRESSED: &str = "Total INT, Word INT @D10, List ARRAY[2..4] OF INT @d20, Longs ARRAY[0..2] OF DINT @D30, Link ARRAY[0..3] OF INT @W1E, Mark BOOL @M5, Across ARRAY[0..3] OF INT @D21, Near ARRAY[2..4] OF INT @D22, Same ARRAY[2..4] OF INT @D20";

#[test]
fn addressed_labels_are_their_devices() {
    let one = |text: &str| lowered(&with_addresses(ADDRESSED, text)).unwrap().remove(0);
    let copied = |text: &str| match one(text) {
        Step::Assign { target, value: Value::Read(from) } => (target.name, target.ty, from.name),
        other => panic!("{other:?}"),
    };
    assert_eq!(copied("Word := List[4];"), ("D10".into(), Type::Int, "D22".into()));
    assert_eq!(copied("Longs[2] := Longs[1];"), ("D34".into(), Type::Dint, "D32".into()));
    // W1E, W1F, W20
    assert_eq!(copied("Link[2] := Total;"), ("W20".into(), Type::Int, "_lid/1/1".into()));
    assert_eq!(copied("Mark := Flag;").0, "M5");
    let Step::AssignElement { target, .. } = one("Longs[Count] := Long;") else { panic!() };
    assert_eq!((target.table.as_str(), target.first_row, target.indexes[0].stride), ("D", 30, 2));
    assert_eq!(gx3sim_ir::plcopen::row_name("W", 32), "W20");
    // The same place twice is a copy to itself; one shifted by a word is not.
    lowered(&with_addresses(ADDRESSED, "Same := List;")).unwrap();
    // An array that lies across the other is read as a whole first: three reads, then three writes.
    let steps = lowered(&with_addresses(ADDRESSED, "Near := List;")).unwrap();
    let written: Vec<_> = steps
        .iter()
        .map(|step| match step {
            Step::Assign { target, .. } => target.name.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert!(written[..3].iter().all(|name| name.starts_with('_')), "{written:?}");
    assert_eq!(written[3..], ["D22", "D23", "D24"]);
    refused(&with_addresses("Total INT, LowA ARRAY[0..2] OF REAL @D10, HighA ARRAY[0..2] OF REAL @D12", "HighA := LowA;"), "番地が一部重なる");
}

/// The global labels Lone and Twin (Spot), Nested (Outside, which has a Spot and an array) and List,
/// with `members` as the addresses of `label`.
fn with_members(assigned: &[(&str, &str)], text: &str) -> String {
    let labels: String = ["Lone Spot", "Twin Spot", "Nested Outside", "Pair ARRAY[0..1] OF Spot", "Total INT"]
        .iter()
        .map(|own| {
            let name = own.split(' ').next().unwrap();
            let var = variables(own);
            match assigned.iter().find(|(label, _)| *label == name) {
                Some((_, members)) => var.replace("<Type>", &format!(
                    r#"<AddData><Data name="http://www.mitsubishielectric.com/xml/VariableStructDeviceAssignment"><VariableStructDeviceAssignment>{members}</VariableStructDeviceAssignment></Data></AddData><Type>"#
                )),
                None => var,
            }
        })
        .collect();
    let outside = variables("Go BOOL, In Spot, Row ARRAY[1..3] OF DINT, Next Spot, Only ARRAY[0..0] OF BOOL").replace("<Variable", "<Member").replace("</Variable", "</Member");
    project(&format!("<GlobalVars>{labels}</GlobalVars>"), &format!(r#"<BodyContent xsi:type="ST"><ST>{text}</ST></BodyContent>"#)).replace(
        r#"<FunctionBlock name="Swap">"#,
        &format!(r#"<DataTypeDecl name="Outside"><UserDefinedTypeSpec xsi:type="StructTypeSpec">{outside}</UserDefinedTypeSpec></DataTypeDecl><FunctionBlock name="Swap">"#),
    )
}

const LONE: (&str, &str) = ("Lone", r#"<Member name="PX" address="D50"/><Member name="py" address="W1F"/>"#);
const NESTED: (&str, &str) = ("Nested", r#"<Member name="Go" address="M7"/><Member name="In"><Struct><Member name="PX" address="D60"/><Member name="PY" address="D70"/></Struct></Member><Member name="Row" address="D80"/>"#);

#[test]
fn members_with_addresses_are_their_devices() {
    let steps = |text: &str| lowered(&with_members(&[LONE, NESTED], text)).unwrap();
    let copied = |text: &str| {
        let own = steps(text).into_iter().map(|step| match step {
            Step::Assign { target, value: Value::Read(from) } => format!("{}={}", target.name, from.name),
            other => panic!("{other:?}"),
        });
        own.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(copied("Lone.PX := Lone.PY;"), "D50=W1F");
    assert_eq!(copied("Nested.Go := Flag;").split('=').next(), Some("M7"));
    assert_eq!(copied("Nested.Row[3] := Nested.Row[1];"), "D84=D80");
    // The whole of one, and the part of one.
    assert_eq!(copied("Nested.In := Lone;"), "D60=D50 D70=W1F");
    let twin = copied("Twin := Nested.In;");
    assert!(twin.starts_with("_lid/1/") && twin.contains("=D60 ") && twin.ends_with("=D70"), "{twin}");
    let Step::AssignElement { target, .. } = steps("Nested.Row[Count] := Long;").remove(0) else { panic!() };
    assert_eq!((target.table.as_str(), target.first_row, target.indexes[0].stride), ("D", 80, 2));
}

#[test]
fn an_fb_does_not_get_a_member_it_also_reaches_another_way() {
    let nest = |body: &str, text: &str| {
        with_members(&[LONE, NESTED], text).replace("<ST>Io := Io + 1;</ST>", &format!("<ST>{body}</ST>"))
    };
    for (body, text) in [
        ("Io := D70;", "Nest(Io := Nested.In.PY);"),
        ("Io := Nested.In.PY;", "Nest(Io := D70);"),
        ("Io := W1F;", "Nest(Io := Lone.PY);"),
    ] {
        refused(&nest(body, text), "として直に使う呼出しは未対応です");
    }
    // Between the members, not in them.
    lowered(&nest("Io := D65;", "Nest(Io := D71);")).unwrap();
    // Two labels that share one device of two.
    let twin = ("Twin", r#"<Member name="PX" address="W1F"/><Member name="PY" address="D90"/>"#);
    assert_eq!(lowered(&with_members(&[LONE, twin], "Lone := Twin;")).unwrap().len(), 2);
    lowered(&with_members(&[LONE, ("Twin", LONE.1)], "Lone := Twin;")).unwrap();
}

/// `Lots` is an array of `Mixed`, whose devices `array` gives.
fn with_array(array: &str, text: &str) -> String {
    let members = |list: &str| variables(list).replace("<Variable", "<Member").replace("</Variable", "</Member");
    let types = [
        ("Mixed", "A1 INT, B1 BOOL, B2 BOOL, L1 DINT, Bs ARRAY[0..2] OF BOOL, In Spot, W1 WORD"),
        ("Edge", "A1 INT, B1 BOOL, In Lamp"),
        ("Lamp", "On BOOL, A1 INT"),
        ("Long", "Bs ARRAY[0..16] OF BOOL, B1 BOOL"),
        ("Flags", "B1 BOOL, B2 BOOL"),
        ("Front", "B1 BOOL, In Flags"),
        ("Back", "In Flags, B1 BOOL"),
        ("Row", "Ins ARRAY[0..1] OF Flags"),
        ("Both", "In Flags, Ins ARRAY[0..1] OF Flags"),
        ("Apart", "In Flags, A1 INT, Ins ARRAY[0..0] OF Flags"),
        ("Plain", "A1 INT"),
    ]
    .map(|(name, list)| {
        format!(r#"<DataTypeDecl name="{name}"><UserDefinedTypeSpec xsi:type="StructTypeSpec">{}</UserDefinedTypeSpec></DataTypeDecl>"#, members(list))
    })
    .concat();
    let (ty, array) = array.split_once(": ").unwrap();
    let data = format!(
        r#"<AddData><Data name="http://www.mitsubishielectric.com/xml/VariableStructDeviceAssignment"><VariableStructDeviceAssignment><Array {array}/></VariableStructDeviceAssignment></Data></AddData><Type>"#
    );
    let label = variables(&format!("Lots ARRAY[1..3] OF {ty}")).replace("<Type>", &data);
    let other = variables(&format!("Other ARRAY[1..3] OF {ty}"));
    project(&format!("<GlobalVars>{label}{other}</GlobalVars>"), &format!(r#"<BodyContent xsi:type="ST"><ST>{text}</ST></BodyContent>"#))
        .replacen(r#"<FunctionBlock name="Swap">"#, &format!(r#"{types}<FunctionBlock name="Swap">"#), 1)
}

#[test]
fn an_array_of_structures_has_one_start_and_one_distance() {
    let names = |array: &str, text: &str| -> Vec<String> {
        let place = |step: Step| match step {
            Step::Assign { target, .. } => target.name,
            Step::AssignElement { target, .. } => {
                let first = if target.bits { format!("{}.{:X}", target.first_row / 16, target.first_row % 16) } else { target.first_row.to_string() };
                format!("{}{first}+{}", target.table, target.indexes.iter().map(|index| index.stride.to_string()).collect::<Vec<_>>().join("+"))
            }
            other => panic!("{other:?}"),
        };
        lowered(&with_array(array, text)).unwrap().into_iter().map(place).collect()
    };
    let word = |word: u32, bit: u8| format!("M{{b=d{{s=D:a={word}:vt=nn}}:m=c{{s=Dots:v={bit}}}}}");
    let plain = r#"Mixed: wordAddress="D100" wordOffset="10" bitAddress="M50" bitOffset="8""#;
    let text = "Lots[1].A1 := 1; Lots[2].L1 := 1; Lots[3].In.PY := 1; Lots[3].W1 := 1; Lots[2].B2 := TRUE; Lots[3].Bs[2] := TRUE; \
                Lots[Count].L1 := 1; Lots[Count].Bs[1] := TRUE; Lots[1].Bs[Count] := TRUE; Lots[Count].Bs[Count] := TRUE;";
    assert_eq!(names(plain, text), ["D100", "D111", "D124", "D125", "M59", "M70", "D101+10", "M53+8", "M52+1", "M52+8+1"]);
    let in_words = r#"Mixed: isBitDesignation="true" wordAddress="D100" wordOffset="10" bitAddress="M50" bitOffset="8""#;
    let text = "Lots[1].A1 := 1; Lots[2].B1 := TRUE; Lots[2].B2 := TRUE; Lots[1].L1 := 1; Lots[3].Bs[2] := TRUE; Lots[1].In.PX := 1; Lots[1].W1 := 1; \
                Lots[Count].B2 := TRUE; Lots[Count].Bs[2] := TRUE; Lots[Count].W1 := 1; \
                Lots[2].Bs[Count] := TRUE; Lots[Count].Bs[Count] := TRUE;";
    let expected = [
        "D100".into(), word(111, 0), word(111, 1), "D102".into(), word(124, 2), "D105".into(), "D107".into(),
        "D101.1+160".into(), "D104.2+160".into(), "D107+10".into(),
        "D114.0+1".into(), "D104.0+160+1".into(),
    ];
    assert_eq!(names(in_words, text), expected);
    // Only one side: the others stay label cells.
    let bits = names(r#"Mixed: bitAddress="M50" bitOffset="8""#, "Lots[1].A1 := 1; Lots[2].B1 := TRUE;");
    assert!(bits[0].starts_with("_lid/1/") && bits[1] == "M58", "{bits:?}");
    // A whole element, after its index, and the whole array.
    let copied = names(in_words, "Lots[Count] := Lots[1];");
    assert_eq!((copied.len(), copied[2].as_str(), copied[9].as_str()), (11, "D101.0+160", "D106+10"));
    assert_eq!(lowered(&with_array(in_words, "Other := Lots; Lots := Other;")).unwrap().len(), 60);
    let read = |text: &str| format!("{:?}", lowered(&with_array(in_words, text)).unwrap());
    assert!(read("M0 := Lots[Count].B2;").contains("bits: true"), "{}", read("M0 := Lots[Count].B2;"));
    // More than 16 BOOLs, and BOOLs before and after the start of a structure.
    let long = r#"Long: isBitDesignation="1" wordAddress="D100" wordOffset="8""#;
    let text = "Lots[2].Bs[15] := TRUE; Lots[2].Bs[16] := TRUE; Lots[2].B1 := TRUE; Lots[2].Bs[Count] := TRUE;";
    assert_eq!(names(long, text), [word(108, 15), word(109, 0), word(109, 1), "D108.0+1".into()]);
    let edge = r#"Edge: isBitDesignation="1" wordAddress="D100" wordOffset="8""#;
    assert_eq!(names(edge, "Lots[2].B1 := TRUE; Lots[2].In.On := TRUE; Lots[2].In.A1 := 1;"), [word(109, 0), word(109, 1), "D110".into()]);
    // Structures of BOOLs alone.
    for (ty, text, place) in [
        ("Front", "Lots[1].In.B2 := TRUE;", word(100, 2)),
        ("Back", "Lots[2].B1 := TRUE;", word(109, 0)),
        ("Row", "Lots[2].Ins[1].B2 := TRUE;", word(109, 1)),
    ] {
        assert_eq!(names(&format!(r#"{ty}: isBitDesignation="1" wordAddress="D100" wordOffset="8""#), text), [place], "{ty}");
    }
    let apart = r#"Apart: isBitDesignation="1" wordAddress="D100" wordOffset="8""#;
    assert_eq!(names(apart, "Lots[1].In.B2 := TRUE; Lots[1].Ins[0].B1 := TRUE;"), [word(100, 1), word(102, 0)]);
}

#[test]
fn array_addresses_that_do_not_fit_are_refused() {
    let fine = r#"Mixed: isBitDesignation="1" wordAddress="D100" wordOffset="8""#;
    lowered(&with_array(fine, "Count := Lots[1].A1;")).unwrap();
    for (array, text, part) in [
        (r#"Mixed: wordAddress="D100" wordOffset="5""#, "", "1 要素の点数 6"),
        (r#"Mixed: isBitDesignation="1" wordAddress="D100" wordOffset="7""#, "", "1 要素の点数 8"),
        (r#"Mixed: bitAddress="M0" bitOffset="4""#, "", "1 要素の点数 5"),
        (r#"Mixed: wordAddress="D100""#, "", "wordOffset"),
        (r#"Mixed: wordAddress="M100" wordOffset="8""#, "", "ワードデバイス"),
        (r#"Mixed: bitAddress="D100.0" bitOffset="8""#, "", "bitAddress D100.0"),
        (r#"Mixed: isBitDesignation="1" bitAddress="M0" bitOffset="8""#, "", "wordAddress が必要"),
        (r#"Mixed: wordAddress="D4294967290" wordOffset="8""#, "", "表現できる範囲"),
        (r#"Mixed: wordAddress="D1" wordOffset="18446744073709551615""#, "", "wordOffset"),
        (r#"Plain: wordAddress="D1" wordOffset="1" bitAddress="M0" bitOffset="1""#, "", "使うメンバーがありません"),
        (r#"Both: isBitDesignation="1" wordAddress="D100" wordOffset="8""#, "", "BOOL だけの構造体"),
        (fine, "Lots[1].In[1].PX := 1;", "配列でない所"),
    ] {
        refused(&with_array(array, text), part);
    }
}

#[test]
fn member_addresses_that_do_not_fit_are_refused() {
    for (label, members, part) in [
        ("Lone", r#"<Member name="PX" address="M0"/><Member name="PY" address="D1"/>"#, "PX: Int の番地 M0 にはワードデバイス"),
        ("Lone", r#"<Member name="PX" address="D1"/><Member name="PX" address="D2"/>"#, "番地が重複"),
        ("Lone", r#"<Member name="PZ" address="D1"/>"#, "メンバー PZ がありません"),
        ("Nested", r#"<Member name="In" address="D1"/>"#, "In: 構造体の番地は、メンバーごとに"),
        ("Nested", r#"<Member name="Go"><Struct><Member name="PX" address="D1"/></Struct></Member>"#, "Go"),
        ("Pair", r#"<Member name="PX" address="D1"/>"#, "構造体の配列"),
        ("Total", r#"<Member name="PX" address="D1"/>"#, "構造体でないラベル"),
    ] {
        refused(&with_members(&[(label, members)], "Count := 1;"), part);
    }
    // Members without an address stay label cells, also next to one with an address.
    let part = |text: &str| lowered(&with_members(&[("Nested", r#"<Member name="In"><Struct><Member name="PY" address="D70"/></Struct></Member>"#)], text)).unwrap().remove(0);
    let name = |text: &str| match part(text) {
        Step::Assign { target, .. } => target.name,
        other => panic!("{other:?}"),
    };
    assert_eq!(name("Nested.In.PY := 1;"), "D70");
    let cell = |text: &str| name(text).strip_prefix("_lid/1/").unwrap().parse::<i64>().unwrap();
    let first = cell("Nested.Go := TRUE;");
    assert_eq!(cell("Nested.In.PX := 1;"), first + 1);
    assert_eq!(cell("Nested.Row[3] := 1;"), first + 5);
    let Step::AssignElement { target, .. } = part("Nested.Row[Count] := 1;") else { panic!() };
    assert_eq!((target.table.as_str(), target.first_row, target.indexes[0].stride), ("_lid/1", first + 3, 1));
    let none = with_members(&[("Lone", r#"<Member name="PX"/><Member name="PY" address=""/>"#)], "Lone.PX := 1;");
    let Step::Assign { target, .. } = lowered(&none).unwrap().remove(0) else { panic!() };
    assert!(target.name.starts_with("_lid/1/"), "{}", target.name);
}

#[test]
fn labels_on_bits_of_a_word() {
    let labels = "Mark BOOL @w1f.a, Next BOOL @W1F.B, Word INT @W1F, Far INT @W20";
    let steps = lowered(&with_addresses(&format!("Total INT, {labels}"), "Mark := Next;")).unwrap();
    let [Step::Assign { target, value: Value::Read(from) }] = steps.as_slice() else { panic!("{steps:?}") };
    assert_eq!((target.name.as_str(), target.ty, from.name.as_str()), ("M{b=d{s=W:a=31:vt=nn}:m=c{s=Dots:v=10}}", Type::Bool, "M{b=d{s=W:a=31:vt=nn}:m=c{s=Dots:v=11}}"));

    // An FB that has one bit cannot reach it, or its word, another way. The next bit is apart.
    let nest = |body: &str| {
        with_addresses(&format!("Total INT, {labels}"), "Nest(Io := Mark);")
            .replace(r#"<Variable name="Io" orderWithinParamSet="0"><Type><TypeName>INT"#, r#"<Variable name="Io" orderWithinParamSet="0"><Type><TypeName>BOOL"#)
            .replace("<ST>Io := Io + 1;</ST>", &format!("<ST>{body}</ST>"))
    };
    for body in ["Io := Mark;", "Word := 1;", "W1F := 1;"] {
        refused(&nest(body), "として直に使う呼出しは未対応です");
    }
    for body in ["Io := Next;", "Far := 1;"] {
        lowered(&nest(body)).unwrap();
    }
    let retained = with_addresses("Total INT, Mark BOOL @D10.5", ";").replace("<GlobalVars", r#"<GlobalVars retain="true""#);
    refused(&retained, "停電保持のラベルの番地 D10.5 は未対応");
}

#[test]
fn members_on_one_device_are_copied_in_their_order() {
    let twin = ("Twin", r#"<Member name="PX" address="D1"/><Member name="PY" address="D1"/>"#);
    let steps = lowered(&with_members(&[LONE, twin], "Twin := Lone;")).unwrap();
    let written: Vec<_> = steps
        .iter()
        .map(|step| match step {
            Step::Assign { target, .. } => target.name.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(written, ["D1", "D1"]);
    lowered(&with_members(&[LONE, twin], "Unit(One := Twin, Two := Lone);")).unwrap();
}

fn with_again(members: &str) -> String {
    variables("Again Outside").replace("<Type>", &format!(
        r#"<AddData><Data name="http://www.mitsubishielectric.com/xml/VariableStructDeviceAssignment"><VariableStructDeviceAssignment>{members}</VariableStructDeviceAssignment></Data></AddData><Type>"#
    ))
}

#[test]
fn a_macro_type_fb_works_on_the_structure_itself() {
    let source = with_members(&[LONE, NESTED], "Unit(One := Nested.In, Two := Pair[1]);");
    let steps = |macro_type: bool| {
        let (mut pous, globals) = parse_project(&xml(source.as_bytes()).unwrap(), true).unwrap();
        pous.values_mut().filter(|pou| pou.name.eq_ignore_ascii_case("Swap")).for_each(|pou| pou.macro_type = macro_type);
        format!("{:?}", Lower::new(&pous, &globals).unwrap().program(&pous["TRIAL"]).unwrap())
    };
    let (copied, itself) = (steps(false), steps(true));
    // The body writes One.PX only, and nothing copies PY at D70.
    assert!(copied.contains("D70"), "{copied}");
    assert!(itself.contains("target: Place { name: \"D60\"") && !itself.contains("D70"), "{itself}");
}

#[test]
fn a_structure_is_given_to_an_input_and_an_output() {
    let compile = |macro_type: bool, language: &'static str, st: &str| {
        let ports = |section: &str, name: &str, ty: &str| {
            format!(r#"<{section}><Variable name="{name}" orderWithinParamSet="{}"><Type><TypeName>{ty}</TypeName></Type></Variable></{section}>"#, name.len())
        };
        let block = format!(
            r#"<FunctionBlock name="Ports"><Parameters>{}{}</Parameters><MainBody><BodyContent xsi:type="ST"><ST>Dest.PX := Src.PY;</ST></BodyContent></MainBody></FunctionBlock><Program "#,
            ports("InputVars", "Src", "Spot"), ports("OutputVars", "Dest", "Spot")
        );
        let source = with_members(&[LONE, NESTED], st)
            .replacen("<Program ", &block, 1)
            .replace("<TypeName>Swap</TypeName>", "<TypeName>Ports</TypeName>");
        let (mut pous, globals) = parse_project(&xml(source.as_bytes()).unwrap(), true)?;
        pous.values_mut().filter(|pou| pou.name.eq_ignore_ascii_case("Ports")).for_each(|pou| (pou.macro_type, pou.language) = (macro_type, language));
        Lower::new(&pous, &globals).unwrap().program(&pous["TRIAL"])
    };
    let lowered = |macro_type: bool, st: &str| compile(macro_type, "ST", st);
    let call = "Unit(Src := Pair[1], Dest => Nested.In);";
    // Two members in, the body, two members out. The macro type has the body only.
    assert_eq!([false, true].map(|own| lowered(own, call).unwrap().len()), [5, 1]);
    for own in [false, true] {
        let steps = |st: &str| format!("{:?}", lowered(own, st).unwrap());
        assert_eq!(steps(call), steps("Unit(Pair[1], Dest => Nested.In);"));
        assert_eq!(steps(call), steps("Unit(Pair[1], Nested.In);"));
        // The output of the instance, one member and as a whole. The body of the macro type did not write it.
        let read = steps("Unit(Src := Pair[1], Dest => Nested.In); D0 := Unit.Dest.PX; Pair[0] := Unit.Dest;");
        assert_eq!(read.matches("value: Read(Place { name: \"_lid/3/5\"").count(), if own { 2 } else { 3 }, "{read}");
    }
    let itself = format!("{:?}", lowered(true, call).unwrap());
    assert!(itself.contains("target: Place { name: \"D60\""), "{itself}");
    for macro_type in [false, true] {
        // From ST, a macro type FB with a body in LD has the structures itself, too. One in FBD is not compared.
        assert_eq!(compile(macro_type, "LD", call).unwrap().len(), if macro_type { 1 } else { 5 });
        let network = compile(macro_type, "FBD", call);
        assert!(if macro_type { network.err().unwrap().contains("本文がFBD") } else { network.unwrap().len() == 5 });
        for (st, reason) in [
            ("Unit(Dest => Nested.In);", "接続されていない"),
            ("Unit(Src := Pair[1], Src := Pair[0], Dest => Nested.In);", "重複"),
            ("Unit(Pair[1], Src := Pair[0], Dest => Nested.In);", "重複"),
            ("Unit(Src := Nested, Dest => Nested.In);", "型が一致しません"),
            ("Unit(Src := Pair[1], Dest => D0);", "型が一致しません"),
            ("Unit(Src := 1, Dest => Nested.In);", "構造体のラベルが必要です"),
            ("Unit(Src := Pair[Count], Dest => Nested.In);", "構造体のラベルが必要です"),
            ("Unit(Pair[1]);", "引数の数が一致しません"),
            ("Unit(Pair[1], 1);", "変数が必要です"),
            ("Nested.In := Unit.Src;", "出力だけ"),
            ("Unit.Dest := Pair[1];", "外から書く"),
            ("Unit.Dest.PX := 1;", "外から書く"),
            ("Unit(Src := Pair[1], Dest => Unit.Dest);", "外から書く"),
        ] {
            let error = lowered(macro_type, st).err().unwrap_or_else(|| panic!("accepted {macro_type} {st}"));
            assert!(error.contains(reason), "{macro_type} {st}: {error}");
        }
    }
}

#[test]
fn a_whole_array_is_given_to_an_input_and_an_output() {
    let compile_as = |macro_type: bool, language: &'static str, retained: &str, body: &str, st: &str| {
        let block = format!(
            r#"<FunctionBlock name="Rows"><Parameters><InputVars>{}</InputVars><OutputVars>{}</OutputVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>{body}</ST></BodyContent></MainBody></FunctionBlock><Program "#,
            variables("Src ARRAY[0..3] OF INT, Two ARRAY[0..1] OF Spot, Add INT, More ARRAY[0..3] OF INT, One Spot, Bit BOOL"),
            variables("Dest ARRAY[0..3] OF INT, Sum INT").replace("ParamSet=\"", "ParamSet=\"1"),
        );
        let labels = "From ARRAY[0..3] OF INT @D10, Into ARRAY[0..3] OF INT @D20, Late ARRAY[0..3] OF INT @D22, Short ARRAY[0..2] OF INT @D30, Moved ARRAY[1..4] OF INT @D40, Word INT @D11, Spots ARRAY[0..1] OF Spot, Total INT, Rest ARRAY[0..3] OF INT @D50, Near ARRAY[0..3] OF INT @D13, After ARRAY[0..3] OF INT @D14, Lone Spot, Idx INT";
        let source = with_addresses(labels, st)
            .replacen("<Program ", &block, 1)
            .replace("<TypeName>Swap</TypeName>", "<TypeName>Rows</TypeName>");
        let (mut pous, globals) = parse_project(&xml(source.as_bytes()).unwrap(), true)?;
        pous.values_mut().filter(|pou| pou.name.eq_ignore_ascii_case("Rows")).for_each(|pou| {
            (pou.macro_type, pou.language) = (macro_type, language);
            pou.declarations.iter_mut().filter(|decl| decl.name == retained).for_each(|decl| decl.retain = true);
        });
        Lower::new(&pous, &globals)?.program(&pous["TRIAL"])
    };
    let compile = |macro_type: bool, language: &'static str, body: &str, st: &str| compile_as(macro_type, language, "", body, st);
    let body = "Dest[1] := Src[2] + Add; Sum := Two[1].PX;";
    let call = |src: &str, dest: &str, sum: &str| format!("Unit(Src := {src}, Two := Spots, Add := 5, More := Rest, One := Lone, Bit := FALSE, Dest => {dest}, Sum => {sum});");
    for macro_type in [false, true] {
        let steps = compile(macro_type, "ST", body, &call("From", "Into", "Total")).unwrap();
        let pairs: Vec<_> = steps
            .iter()
            .filter_map(|step| match step {
                Step::Assign { target, value: Value::Read(from) } => Some((target.name.as_str(), from.name.as_str())),
                _ => None,
            })
            .collect();
        // The subroutine type copies every element in, and out after the body. The macro type has the arrays themselves.
        for at in (0..4).filter(|_| !macro_type) {
            let (own, given) = (format!("D{}", 10 + at), format!("D{}", 20 + at));
            let input = pairs.iter().position(|(_, from)| *from == own).unwrap();
            let output = pairs.iter().position(|(to, _)| *to == given).unwrap();
            assert!(input < output, "{pairs:?}");
        }
        assert_eq!(pairs.iter().filter(|(to, _)| to.starts_with("D2")).count(), if macro_type { 0 } else { 4 }, "{pairs:?}");
        let written = steps.iter().filter(|step| matches!(step, Step::Assign { target, .. } if target.name.starts_with("D2"))).count();
        assert_eq!(written, if macro_type { 1 } else { 4 }, "{steps:?}");
        compile(macro_type, "ST", body, "Unit(From, Spots, 5, Rest, Lone, FALSE, Into, Total);").unwrap();
        compile(macro_type, "LD", body, &call("From", "Into", "Total")).unwrap();
        let network = compile(macro_type, "FBD", body, &call("From", "Into", "Total"));
        assert!(if macro_type { network.err().unwrap().contains("本文がFBD") } else { network.is_ok() });
        for (src, dest, sum, reason) in [
            ("Short", "Into", "Total", "型が一致しません"),
            ("Moved", "Into", "Total", "型が一致しません"),
            ("From", "Short", "Total", "型が一致しません"),
            ("From[1]", "Into", "Total", "型が一致しません"),
            ("5", "Into", "Total", "配列か構造体のラベルが必要です"),
            ("From", "Into", "Late[0]", "重なっています"),
        ] {
            let error = compile(macro_type, "ST", body, &call(src, dest, sum)).err().unwrap_or_else(|| panic!("accepted {src} {dest} {sum}"));
            assert!(error.contains(reason), "{src} {dest} {sum}: {error}");
        }
    }
    // The body in ST has every single variable itself, so they can lie on each other and on what it names.
    // A body in LD is compared for whole arrays and structures only, and gets a copy of the others.
    let shown = |body: &str, call: &str, ladder: bool| {
        compile(false, "ST", body, call).unwrap();
        compile(true, "ST", body, call).unwrap_or_else(|error| panic!("{body} {call}: {error}"));
        let own = compile(true, "LD", body, call);
        assert!(own.as_ref().err().map_or(ladder, |error| !ladder && error.contains("写して渡すほかの引数と重なる")), "{body} {call}: {own:?}");
    };
    shown(body, &call("From", "From", "Total"), true);
    shown(body, &call("Late", "Into", "Total"), true);
    shown(body, &call("From", "Into", "Word"), false);
    let given = |src: &str, add: &str, more: &str, one: &str, bit: &str| {
        format!("Unit(Src := {src}, Two := Spots, Add := {add}, More := {more}, One := {one}, Bit := {bit}, Dest => Into, Sum => Total);")
    };
    for (own, ladder) in [
        (given("From", "Into[1]", "Rest", "Lone", "FALSE"), false),
        (given("From", "From[0]", "Rest", "Lone", "FALSE"), false),
        (given("From", "5", "Rest", "Lone", "From[2].3"), false),
        (given("From", "5", "Rest", "Spots[1]", "FALSE"), true),
        (given("From", "5", "From", "Lone", "FALSE"), true),
        (given("From", "5", "Near", "Lone", "FALSE"), true),
        // Next to each other, and a calculated value, which is a copy for both.
        (given("From", "Rest[0] + 1", "After", "Lone", "FALSE"), true),
        (given("From", "From[0] + 1", "Rest", "Lone", "FALSE"), true),
    ] {
        shown(body, &own, ladder);
    }
    // An output with a variable index and a retained one are written back after the body in ST, too.
    for (retained, dest, sum, apart) in [
        ("", "Into", "From[Idx]", false),
        ("", "Into", "Rest[Idx]", false),
        ("", "Into", "Spots[Idx].PX", false),
        ("", "Into", "Short[Idx]", true),
        ("SUM", "Into", "Word", false),
        ("SUM", "Into", "From[1]", false),
        ("SUM", "Into", "Lone.PY", false),
        ("SUM", "Into", "Total", true),
        ("DEST", "From", "Total", false),
        ("DEST", "Near", "Total", false),
        ("DEST", "Into", "Total", true),
        // The body has these itself.
        ("", "Into", "From[1]", true),
        ("", "Into", "Lone.PY", true),
    ] {
        compile_as(false, "ST", retained, body, &call("From", dest, sum)).unwrap();
        let own = compile_as(true, "ST", retained, body, &call("From", dest, sum));
        assert!(own.as_ref().err().map_or(apart, |error| !apart && error.contains("写して渡すほかの引数と重なる")), "{retained} {dest} {sum}: {own:?}");
    }
    // So is a retained array, which the single values that the body has itself must not touch.
    for (add, bit, sum, apart) in [
        ("Into[1]", "FALSE", "Total", false),
        ("Late[0]", "FALSE", "Total", false),
        ("5", "Into[3].2", "Total", false),
        ("Rest[1]", "Rest[2].3", "Total", true),
        ("Into[1] + 1", "FALSE", "Total", true),
    ] {
        let st = format!("Unit(Src := From, Two := Spots, Add := {add}, More := Rest, One := Lone, Bit := {bit}, Dest => Into, Sum => {sum});");
        compile_as(false, "ST", "DEST", body, &st).unwrap();
        compile_as(true, "ST", "", body, &st).unwrap();
        let own = compile_as(true, "ST", "DEST", body, &st);
        assert!(own.as_ref().err().map_or(apart, |error| !apart && error.contains("写して渡すほかの引数と重なる")), "{st}: {own:?}");
    }
    shown("Dest[1] := Src[2]; Word := 7; Sum := Add;", &call("From", "Into", "Total"), true);
    shown("Dest[1] := Src[2]; Sum := D21;", &call("From", "Into", "Total"), true);
}

/// `Make` has the outputs, `Take` the body `take`, and `Pass` gives its own inputs to a `Take`.
fn instance_outputs(macro_type: bool, take: &str, text: &str) -> crate::Result<Vec<Step>> {
    let block = |name: &str, inputs: &str, outputs: &str, vars: &str, body: &str| {
        format!(
            r#"<FunctionBlock name="{name}"><Parameters><InputVars>{}</InputVars><OutputVars>{}</OutputVars></Parameters><Vars>{}</Vars><MainBody><BodyContent xsi:type="ST"><ST>{body}</ST></BodyContent></MainBody></FunctionBlock>"#,
            variables(inputs), variables(outputs).replace("ParamSet=\"", "ParamSet=\"1"), variables(vars)
        )
    };
    let blocks = [
        block("Make", "Go INT", "Num INT, Flag BOOL, Dest Spot, Nums ARRAY[0..2] OF INT", "Idle INT", "Num := Go;"),
        block("Take", "Val INT, Src Spot", "Sum INT", "Idle INT", take),
        block("Pass", "Val INT, Src Spot", "Sum INT", "Own Take", "Own(Val := Val, Src := Src, Sum => Sum);"),
    ];
    let source = with_members(&[], text)
        .replacen("<Program ", &format!("{}<Program ", blocks.concat()), 1)
        .replacen(r#"<Vars constant="true">"#, &format!(r#"<Vars>{}</Vars><Vars constant="true">"#, variables("Made Make, Took Take, Passed Pass")), 1);
    let (mut pous, globals) = parse_project(&xml(source.as_bytes())?, true)?;
    pous.values_mut().filter(|pou| ["TAKE", "PASS"].contains(&pou.name.to_ascii_uppercase().as_str())).for_each(|pou| pou.macro_type = macro_type);
    Lower::new(&pous, &globals)?.program(&pous["TRIAL"])
}

#[test]
fn nothing_outside_writes_an_output_of_an_instance() {
    let reads = "Sum := Val + Src.PX;";
    let refused = |macro_type: bool, take: &str, text: &str| {
        let error = instance_outputs(macro_type, take, text).err().unwrap_or_else(|| panic!("accepted {macro_type} {take} {text}"));
        assert!(error.contains("書くことは未対応"), "{take} {text}: {error}");
    };
    for text in [
        "Made.Num := 1;",
        "Made.Nums[Count] := 1;",
        "Made.Num.3 := TRUE;",
        "MOVE(IN := 99, OUT => Made.Num);",
        "MOVE(IN := 99, OUT => Made.Nums[1]);",
        "MOVE(IN := 99, OUT => Made.Dest.PX);",
        "NOT(IN := Flag, OUT => Made.Flag);",
        "Took(Val := 1, Src := Lone, Sum => Made.Num);",
        "Nest(Io := Made.Num);",
    ] {
        refused(false, reads, text);
        refused(true, reads, text);
    }
    // The macro type has the argument itself, also through another one.
    for call in ["Took", "Passed"] {
        let given = |val: &str, src: &str| format!("{call}(Val := {val}, Src := {src}, Sum => Count);");
        for (take, val, src) in [
            ("Val := 1;", "Made.Num", "Lone"),
            ("Val := 1;", "Made.Nums[1]", "Lone"),
            ("Val := 1;", "Made.Dest.PY", "Lone"),
            ("Val.3 := TRUE;", "Made.Num", "Lone"),
            ("MOVE(IN := 1, OUT => Val);", "Made.Num", "Lone"),
            ("FOR Val := 0 TO 1 BY 1 DO Sum := 1; END_FOR;", "Made.Num", "Lone"),
            ("Src.PX := 1;", "1", "Made.Dest"),
            ("MOVE(IN := 1, OUT => Src.PY);", "1", "Made.Dest"),
        ] {
            refused(true, take, &given(val, src));
            // The others write a copy, a label of the caller, or read only.
            instance_outputs(false, take, &given(val, src)).unwrap();
            instance_outputs(true, take, &given("Total", "Lone")).unwrap();
            instance_outputs(true, reads, &given(val, src)).unwrap();
        }
        // A calculated value is a copy, too.
        instance_outputs(true, "Val := 1;", &given("Made.Num + 1", "Lone")).unwrap();
    }
}

#[test]
fn parts_of_one_label_can_lie_across_each_other() {
    let nested = |first: [&str; 2], second: [&str; 2]| {
        let spot = |name: &str, [px, py]: [&str; 2]| {
            format!(r#"<Member name="{name}"><Struct><Member name="PX" address="{px}"/><Member name="PY" address="{py}"/></Struct></Member>"#)
        };
        with_members(&[("Nested", &(spot("In", first) + &spot("Next", second)))], "Nested.Next := Nested.In;")
    };
    // The write to D11 changes what is read next, as in GX Works3.
    for second in [["D11", "D12"], ["D11", "D10"]] {
        let copied = lowered(&nested(["D10", "D11"], second)).unwrap().into_iter().map(|step| match step {
            Step::Assign { target, value: Value::Read(from) } => format!("{}={}", target.name, from.name),
            other => panic!("{other:?}"),
        });
        assert_eq!(copied.collect::<Vec<_>>(), [format!("{}=D10", second[0]), format!("{}=D11", second[1])]);
    }
    // An array in it is read as a whole, after the members before it are written.
    let row = |at: &str| format!(r#"<Member name="Row" address="{at}"/>"#);
    let text = "Nested := Again;";
    let two = with_members(&[("Nested", &row("D80"))], text)
        .replace("</GlobalVars>", &(with_again(&row("D81")) + "</GlobalVars>"));
    let written: Vec<_> = lowered(&two).unwrap().into_iter().map(|step| match step {
        Step::Assign { target, .. } => target.name,
        other => panic!("{other:?}"),
    }).collect();
    // Three members, the array of three DINT (read, then written) and three more members.
    assert_eq!(written.len(), 12, "{written:?}");
    assert!(written[3..6].iter().all(|name| name.starts_with("_lid/0/")), "{written:?}");
    assert_eq!(written[6..9], ["D80", "D82", "D84"]);
    for (first, second) in [
        (["D10", "D11"], ["D12", "D13"]),
        (["D10", "D11"], ["D10", "D11"]),
        // Each on one device, but apart from the other.
        (["D10", "D10"], ["D12", "D12"]),
    ] {
        assert_eq!(lowered(&nested(first, second)).unwrap().len(), 2, "{first:?} {second:?}");
    }
    let only = ("Nested", r#"<Member name="Only" address="D10.5"/>"#);
    refused(&with_members(&[only], ";"), "配列でない BOOL だけ");
}

#[test]
fn hexadecimal_constants_can_start_with_h() {
    let value = |text: &str| assigned(&with_addresses("Total INT", text));
    assert!(matches!(value("Count := H0f;"), Value::Int(15)));
    assert!(matches!(value("Long := h12345;"), Value::Dint(0x12345)));
    refused(&with_addresses("Total INT", "H1 := 1;"), "定数 H1 には書けません");
    refused(&with_addresses("Total INT", "Count := HFF;"), "未宣言の変数またはデバイス HFF");
    // A label with the name stays a label.
    let Value::Read(from) = assigned(&with_addresses("Total INT, H1 INT @D7", "Count := H1;")) else { panic!() };
    assert_eq!(from.name, "D7");
}

fn assigned(source: &str) -> Value {
    match lowered(source).unwrap().remove(0) {
        Step::Assign { value, .. } => value,
        other => panic!("{other:?}"),
    }
}

#[test]
fn retained_members_have_to_lie_in_the_latch_ranges() {
    let source = with_members(&[LONE], ";").replace("<GlobalVars>", r#"<GlobalVars retain="true">"#);
    let (_, globals) = parse_project(&xml(source.as_bytes()).unwrap(), true).unwrap();
    let range = |area: &str, start, end| gx3sim_ir::LatchRange { area: area.into(), start, end };
    globals.check_latched(&[range("D", 50, 51), range("W", 0, 100)]).unwrap();
    assert!(globals.check_latched(&[range("D", 50, 51)]).unwrap_err().contains("LONE の W1F が"));
    // One member in the latch range, the other in the retained label memory.
    let source = with_members(&[("Lone", r#"<Member name="PX" address="D50"/>"#)], ";").replace("<GlobalVars>", r#"<GlobalVars retain="true">"#);
    let (pous, globals) = parse_project(&xml(source.as_bytes()).unwrap(), true).unwrap();
    globals.check_latched(&[range("D", 50, 51)]).unwrap();
    assert!(globals.check_latched(&[]).unwrap_err().contains("LONE の D50 が"));
    let retained = Lower::new(&pous, &globals).unwrap().retained;
    // Lone.PY, Twin, Nested, Pair and Total.
    assert_eq!(retained.len(), 1 + 2 + 9 + 4 + 1);
}

#[test]
fn latched_labels_have_to_lie_in_the_latch_ranges() {
    let source = with_addresses("Row ARRAY[0..3] OF DINT @D10, Bit BOOL @L5", ";").replace("<GlobalVars>", r#"<GlobalVars retain="true">"#);
    let (pous, globals) = parse_project(&xml(source.as_bytes()).unwrap(), true).unwrap();
    // The ranges keep them, not the table of the retained labels.
    assert!(Lower::new(&pous, &globals).unwrap().retained.is_empty());
    let check = |ranges: &[(&str, u32, u64)]| {
        let range = |&(area, start, end): &(&str, u32, u64)| gx3sim_ir::LatchRange { area: area.into(), start, end };
        globals.check_latched(&ranges.iter().map(range).collect::<Vec<_>>())
    };
    for ranges in [&[("D", 10, 18)][..], &[("D", 14, 30), ("D", 0, 14)], &[("D", 0, 12), ("D", 5, 11), ("D", 12, 18)]] {
        check(ranges).unwrap();
    }
    for (ranges, device) in [
        (&[][..], "D10"),
        (&[("W", 0, 100)], "D10"),
        (&[("D", 11, 30)], "D10"),
        (&[("D", 0, 17)], "D17"),
        (&[("D", 0, 12), ("D", 13, 30)], "D12"),
    ] {
        let error = check(ranges).unwrap_err();
        assert!(error.contains(&format!("ROW の {device} が")), "{device}: {error}");
    }
}

#[test]
fn the_ranges_of_zr_keep_the_labels_at_r_too() {
    let source = with_addresses("Row ARRAY[0..3] OF DINT @R10, Far INT @ZR40000", ";").replace("<GlobalVars>", r#"<GlobalVars retain="true">"#);
    let (_, globals) = parse_project(&xml(source.as_bytes()).unwrap(), true).unwrap();
    let range = |area: &str, start, end| gx3sim_ir::LatchRange { area: area.into(), start, end };
    globals.check_latched(&[range("ZR", 10, 18), range("ZR", 40000, 40001)]).unwrap();
    for (ranges, part) in [
        (&[range("D", 0, 50000)][..], "ROW の R10 が"),
        (&[range("ZR", 10, 17)], "ROW の R17 が"),
        (&[range("ZR", 0, 40000)], "FAR の ZR40000 が"),
    ] {
        let error = globals.check_latched(ranges).unwrap_err();
        assert!(error.contains(part), "{part}: {error}");
    }
}

#[test]
fn an_fb_does_not_get_a_device_it_also_reaches_another_way() {
    let nest = |labels: &str, body: &str, text: &str| {
        with_addresses(labels, text).replace("<ST>Io := Io + 1;</ST>", &format!("<ST>{body}</ST>"))
    };
    let labels = "Total INT, Word INT @D10, Other INT @D10, Longs ARRAY[0..2] OF DINT @D9, Far INT @D50";
    for (body, text) in [
        ("Io := Word;", "Nest(Io := Word);"),
        ("Io := Other;", "Nest(Io := Word);"),
        ("Io := D10;", "Nest(Io := Word);"),
        ("Io := Word;", "Nest(Io := D10);"),
        ("Longs[1] := Longs[0];", "Nest(Io := Word);"),
    ] {
        refused(&nest(labels, body, text), "として直に使う呼出しは未対応です");
        lowered(&nest(labels, body, "Nest(Io := Far);")).unwrap();
        lowered(&nest(labels, body, "Nest(Io := Count);")).unwrap();
    }
    // Two VAR_IN_OUT at one place, under different names.
    let pair = |one: &str, two: &str| {
        let text = format!("Unit(One := {one}, Two := {two});");
        with_addresses(labels, &text)
            .replace(&variables("One Spot, Two Spot"), &variables("One INT, Two INT"))
            .replace("One.PX := Two.PY;", "One := Two;")
    };
    lowered(&pair("Word", "Far")).unwrap();
    for (one, two) in [("Word", "Other"), ("Word", "D10"), ("D10", "Other")] {
        refused(&pair(one, two), "重なっています");
    }
}

#[test]
fn addresses_that_do_not_fit_the_label_are_refused() {
    for (labels, part) in [
        ("Word INT @M10", "ワードデバイス"),
        ("Mark BOOL @D10", "ビットデバイス"),
        ("Mark BOOL @D10.G", "番地 D10.G は未対応"),
        ("Mark BOOL @D10.10", "番地 D10.10 は未対応"),
        ("Mark BOOL @M10.5", "番地 M10.5 は未対応"),
        ("Mark BOOL @Z0.5", "番地 Z0.5 は未対応"),
        ("Word INT @D10.5", "配列でない BOOL だけ"),
        ("Marks ARRAY[0..1] OF BOOL @D10.0", "配列でない BOOL だけ"),
        ("Marks ARRAY[0..0] OF BOOL @D10.0", "配列でない BOOL だけ"),
        ("Word INT @K4M0", "番地 K4M0 は未対応"),
        ("Word INT @%MW0", "番地 %MW0 は未対応"),
        ("Word INT @Z0", "番地 Z0 は未対応"),
        ("Longs ARRAY[0..1] OF DINT @D4294967293", "表現できる範囲"),
        ("Lone Spot @D10", "構造体の番地"),
        ("Pair ARRAY[0..1] OF Spot @D10", "構造体の番地"),
    ] {
        refused(&with_addresses(&format!("Total INT, {labels}"), "Count := 1;"), part);
    }
    // Only global labels take an address.
    let constant = format!(r#"<GlobalVars constant="true">{}</GlobalVars>"#, constants("LAST INT 3"))
        .replace("</Variable>", r#"<Address address="D10"/></Variable>"#);
    refused(&project(&constant, r#"<BodyContent xsi:type="ST"><ST>;</ST></BodyContent>"#), "Address");
    let local = with_addresses("Total INT", ";").replace(
        r#"<Variable name="Long" orderWithinParamSet="2"><Type><TypeName>DINT</TypeName></Type>"#,
        r#"<Variable name="Long" orderWithinParamSet="2"><Type><TypeName>DINT</TypeName></Type><Address address="D10"/>"#,
    );
    refused(&local, "Address");
}

#[test]
fn an_fb_does_not_get_a_device_that_a_function_it_calls_names() {
    let project = |function: &str, body: &str, text: &str| {
        let one = |name: &str, body: &str| {
            format!(
                r#"<Function name="{name}"><ResultType><TypeName>INT</TypeName></ResultType><Parameters><InputVars><Variable name="No" orderWithinParamSet="0"><Type><TypeName>INT</TypeName></Type></Variable></InputVars></Parameters><MainBody><BodyContent xsi:type="ST"><ST>{body}</ST></BodyContent></MainBody></Function>"#
            )
        };
        let functions = one("Deep", function) + &one("Scale", "Scale := Deep(No := No);");
        with_addresses("Total INT, Word INT @D10, Far INT @D50", text)
            .replace("<ST>Io := Io + 1;</ST>", &format!("<ST>{body}</ST>"))
            .replace("<Program ", &(functions + "<Program "))
    };
    let through = "Io := Io + Scale(No := 1);";
    for function in ["D10 := No; Deep := No;", "Deep := D10;"] {
        for actual in ["Word", "D10"] {
            refused(&project(function, through, &format!("Nest(Io := {actual});")), "D10 として直に使う呼出しは未対応です");
        }
        // Another device, or a function the FB does not call.
        lowered(&project(function, through, "Nest(Io := Far);")).unwrap();
        lowered(&project(function, "Io := Io + 1;", "Nest(Io := Word); Count := Scale(No := 1);")).unwrap();
    }
    lowered(&project("D11 := No; Deep := No;", through, "Nest(Io := Word);")).unwrap();
}

#[test]
fn only_marked_labels_are_open_to_external_devices() {
    let access = |value: &str| {
        format!(r#"<AddData><Data name="http://www.mitsubishielectric.com/xml/VariableExternalDeviceAccess"><VariableExternalDeviceAccess isAccess="{value}"/></Data></AddData>"#)
    };
    let label = |name: &str, access: &str, ty: &str, address: &str| {
        format!(r#"<Variable name="{name}">{access}<Type><TypeName>{ty}</TypeName></Type>{address}</Variable>"#)
    };
    let globals = [
        label("Plain", "", "INT", ""),
        label("Shut", &access("false"), "INT", ""),
        label("Own", &access("true"), "Spot", ""),
        label("Pair", &access("true"), "ARRAY[-1..0] OF Spot", ""),
        label("Far", &access("true"), "ARRAY[1..2] OF DINT", r#"<Address address="W1E"/>"#),
        label("Lamp", &access("true"), "BOOL", r#"<Address address="M5"/>"#),
        label("ａ計", &access("true"), "Ｓpot", ""),
    ];
    let wide = r#"<DataTypeDecl name="Ｓpot"><UserDefinedTypeSpec xsi:type="StructTypeSpec"><Member name="ｂ"><Type><TypeName>WORD</TypeName></Type></Member></UserDefinedTypeSpec></DataTypeDecl><FunctionBlock name="Swap">"#;
    let source = project(&format!("<GlobalVars>{}</GlobalVars>", globals.concat()), r#"<BodyContent xsi:type="ST"><ST>Count := 1;</ST></BodyContent>"#)
        .replacen(r#"<FunctionBlock name="Swap">"#, wide, 1);
    let path = std::env::temp_dir().join(format!("gx3sim-external-labels-{}.xml", std::process::id()));
    std::fs::write(&path, source).unwrap();
    let found = crate::plcopen::external_leaves(&path);
    std::fs::remove_file(&path).unwrap();
    let found: Vec<_> = found.unwrap().1.into_iter().map(|(name, operand, code)| format!("{name} {operand} {code}")).collect();
    // Seven declarations, then the rows of Own, Pair, Far (not used) and ａ計. SLMP compares only the case of ASCII letters, so the
    // names have to be as declared.
    assert_eq!(found, [
        "Far[1] W1E A32s", "Far[2] W20 A32s", "Lamp M5 Abl", "Own.PX _lid/1/8 A16s", "Own.PY _lid/1/9 A16s",
        "Pair[-1].PX _lid/1/10 A16s", "Pair[-1].PY _lid/1/11 A16s", "Pair[0].PX _lid/1/12 A16s", "Pair[0].PY _lid/1/13 A16s",
        "ａ計.ｂ _lid/1/16 A16",
    ]);
}
