use super::*;
use gx3sim_reader::SymbolName;

/// `MOV X0, M1` with devices, labels (`EQ1.PUMP.RUN`) or `#5`; `@IN1` is local.
fn step(line: &str) -> Step {
    let (operation, rest) = line.split_once(' ').unwrap_or((line, ""));
    // `A@o/p` is an OR contact on the rising edge.
    let (operation, form) = operation.split_once('@').unwrap_or((operation, "a/a"));
    let (logic, condition) = form.split_once('/').unwrap();
    let operands = rest
        .split(", ")
        .filter(|text| !text.is_empty())
        .map(|text| {
            let parsed = operand::parse(text, &operand::Names::new());
            let atom = match (&parsed.atoms[0], text.strip_prefix('@')) {
                (_, Some(local)) => Atom::Local(local.into()),
                (Atom::Other(_), _) if text.starts_with('#') => Atom::Constant(text[1..].into()),
                (Atom::Other(_), _) => Atom::Label(text.into()),
                (device, _) => device.clone(),
            };
            Operand {
                text: text.into(),
                atoms: vec![atom],
            }
        })
        .collect();
    Step {
        operation: operation.into(),
        form: Form {
            logic: logic.into(),
            condition: condition.into(),
            types: Vec::new(),
        },
        operands,
        place: "0".into(),
    }
}

fn block(program: &str, block: &str, lines: &[&str]) -> Block {
    Block {
        name: name(program, block),
        steps: lines.iter().map(|line| step(line)).collect(),
    }
}

fn name(program: &str, block: &str) -> BlockName {
    BlockName {
        program: program.into(),
        block: block.into(),
    }
}

fn check(blocks: &[Block], settings: &Settings) -> Value {
    compare(blocks, settings).unwrap()
}

/// (category, reason, message) of every finding.
fn found(report: &Value) -> Vec<(String, String, String)> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                text(&item["category"]),
                text(&item["reason"]),
                text(&item["message"]),
            )
        })
        .collect()
}

const ONE: &[&str] = &[
    "LD EQ1.PUMP.ST.RUN",
    "AND EQ1.FAN.ST.RUN",
    "OUT EQ1.VALVE.CMD.OPEN",
    "LD B100",
    "AND B101",
    "AND B102",
    "AND B103",
    "OUT B104",
    "MOV @IN1, @W1",
    "LD SM400",
    "OUT EQ1.LAMP.CMD.ON",
];
const TWO: &[&str] = &[
    "LD EQ2.PUMP.ST.RUN",
    "AND EQ2.FAN.ST.RUN",
    "OUT EQ2.VALVE.CMD.OPEN",
    "LD B180",
    "AND B181",
    "AND B182",
    "AND B183",
    "OUT B184",
    "MOV @IN1, @W1",
    "LD SM400",
    "OUT EQ2.LAMP.CMD.ON",
];

fn changed(lines: &[&'static str], at: usize, line: &'static str) -> Vec<&'static str> {
    let mut lines = lines.to_vec();
    lines[at] = line;
    lines
}

fn units(one: &[&str], two: &[&str]) -> Vec<Block> {
    vec![block("SEQ_1", "START", one), block("SEQ_2", "START_2", two)]
}

#[test]
fn correct_copies_have_no_findings() {
    let report = check(&units(ONE, TWO), &Settings::default());
    assert_eq!(report["pairs"].as_array().unwrap().len(), 1);
    assert_eq!(found(&report), []);
    assert_eq!(report["unpaired"], json!([]));
}

#[test]
fn a_label_of_the_other_unit_is_a_mixup_on_either_side() {
    let report = check(
        &units(ONE, &changed(TWO, 1, "AND EQ1.FAN.ST.RUN")),
        &Settings::default(),
    );
    let all = found(&report);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(
        (all[0].0.as_str(), all[0].1.as_str()),
        ("mixup", "same_signal")
    );
    assert!(all[0].2.starts_with("2号の回路が1号の信号 EQ1.FAN.ST.RUN"));
    assert!(all[0].2.contains("EQ2.FAN.ST.RUN のはず"));

    let report = check(
        &units(&changed(ONE, 1, "AND EQ2.FAN.ST.RUN"), TWO),
        &Settings::default(),
    );
    assert!(found(&report)[0].2.starts_with("1号の回路が2号の信号"));
}

#[test]
fn a_device_of_the_other_unit_is_a_mixup_with_its_hexadecimal_counterpart() {
    let report = check(
        &units(ONE, &changed(TWO, 5, "AND B102")),
        &Settings::default(),
    );
    let all = found(&report);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].0, "mixup");
    assert!(all[0].2.contains("B182"), "{}", all[0].2);
}

#[test]
fn a_device_out_of_order_is_kept_apart_from_mixups() {
    let report = check(
        &units(ONE, &changed(TWO, 5, "AND B18A")),
        &Settings::default(),
    );
    let all = found(&report);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].0, "order");
}

#[test]
fn a_shared_device_is_a_mixup_when_it_has_a_counterpart_elsewhere() {
    let mut blocks = units(
        &[
            "LD EQ1.PUMP.ST.RUN",
            "AND EQ1.FAN.ST.RUN",
            "OUT EQ1.V.C.ON",
            "LD M500",
        ],
        &[
            "LD EQ2.PUMP.ST.RUN",
            "AND EQ2.FAN.ST.RUN",
            "OUT EQ2.V.C.ON",
            "LD M500",
        ],
    );
    assert_eq!(found(&check(&blocks, &Settings::default())), []);
    blocks.push(block("SEQ_1", "STOP", &["LDI M500", "OUT EQ1.V.C.OFF"]));
    blocks.push(block("SEQ_2", "STOP", &["LDI M508", "OUT EQ2.V.C.OFF"]));
    let all = found(&check(&blocks, &Settings::default()));
    assert!(
        all.iter()
            .any(|item| item.0 == "mixup" && item.1 == "differs_elsewhere"),
        "{all:?}"
    );
}

#[test]
fn numbers_that_do_not_mean_a_unit_are_learned_from_the_circuits() {
    let extra = [
        "LD STEP1.A.X",
        "AND STEP1.A.Y",
        "AND STEP1.A.Z",
        "OUT STEP2.A.X",
    ];
    let report = check(
        &units(&[ONE, &extra].concat(), &[TWO, &extra].concat()),
        &Settings::default(),
    );
    assert_eq!(found(&report), []);
}

#[test]
fn circuits_that_watch_both_units_are_not_mixups() {
    let both = ["LD EQ1.MILL.ST.RUN", "OR EQ2.MILL.ST.RUN"];
    let report = check(
        &units(&[ONE, &both].concat(), &[TWO, &both].concat()),
        &Settings::default(),
    );
    assert_eq!(found(&report), []);
}

#[test]
fn equipment_of_one_unit_is_not_a_mixup() {
    let extra = [ONE, &["LD EQ1.CRANE.ST.RUN", "OUT EQ1.CRANE.CMD.GO"]].concat();
    let blocks = units(&extra, TWO);
    let all = found(&check(&blocks, &Settings::default()));
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].0, "one_unit");

    let known = Settings {
        one_unit_only: vec!["CRANE".into()],
        ..Settings::default()
    };
    assert_eq!(found(&check(&blocks, &known)), []);
}

#[test]
fn a_step_missing_for_equipment_that_both_units_have_is_a_candidate() {
    let mut two = TWO.to_vec();
    two.remove(1);
    let mut blocks = units(ONE, &two);
    blocks.push(block("OTHER", "COMMON", &["LD EQ2.FAN.ST.STOP"]));
    let all = found(&check(&blocks, &Settings::default()));
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(
        (all[0].0.as_str(), all[0].1.as_str()),
        ("missing", "counterpart_exists")
    );
}

#[test]
fn answers_in_the_settings_remove_findings() {
    let blocks = units(ONE, &changed(TWO, 5, "AND B102"));
    let report = check(&blocks, &Settings::default());
    let id = report["findings"][0]["id"].as_str().unwrap().to_owned();
    let accepted = Settings {
        accepted: BTreeSet::from([id]),
        ..Settings::default()
    };
    assert_eq!(found(&check(&blocks, &accepted)), []);
    let shared = Settings {
        shared: vec!["B102..B103".into()],
        ..Settings::default()
    };
    assert_eq!(found(&check(&blocks, &shared)), []);
    let wrong = Settings {
        shared: vec!["B103..B102".into()],
        ..Settings::default()
    };
    assert!(compare(&blocks, &wrong).is_err());
}

#[test]
fn an_accepted_finding_returns_when_its_circuit_changes() {
    let wrong = changed(TWO, 5, "AND B102");
    let accept = |one: &[&str], two: &[&str]| {
        let report = check(&units(one, two), &Settings::default());
        let ids = report["findings"].as_array().unwrap().iter();
        Settings {
            accepted: ids
                .map(|item| item["id"].as_str().unwrap().to_owned())
                .collect(),
            ..Settings::default()
        }
    };
    let settings = accept(ONE, &wrong);
    // An unrelated step does not matter, but one more place does.
    let other = ["SET EQ1.LAMP.CMD.ON"];
    let other_two = ["SET EQ2.LAMP.CMD.ON"];
    let blocks = units(&[&other, ONE].concat(), &[&other_two[..], &wrong].concat());
    assert_eq!(found(&check(&blocks, &settings)), []);
    let more = ["SET B102"];
    let blocks = units(&[ONE, &more].concat(), &[&wrong[..], &more].concat());
    let report = check(&blocks, &settings);
    assert_eq!(found(&report).len(), 1);
    assert_eq!(
        report["findings"][0]["one"]["steps"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Another instruction for the same signals is another finding.
    let blocks = units(&changed(ONE, 5, "ANI B102"), &changed(TWO, 5, "ANI B102"));
    assert_eq!(found(&check(&blocks, &settings)).len(), 1);

    // The same missing step at a second place is not hidden by the first.
    let mut two = TWO.to_vec();
    two.remove(1);
    let settings = accept(ONE, &two);
    assert_eq!(found(&check(&units(ONE, &two), &settings)), []);
    let again = [ONE, &["AND EQ1.FAN.ST.RUN"]].concat();
    assert_eq!(found(&check(&units(&again, &two), &settings)).len(), 1);
}

#[test]
fn contacts_that_join_or_trigger_differently_are_reported() {
    for line in ["LD@o/a B182", "AND@o/a B182", "AND@a/p B182", "ANI B182"] {
        let all = found(&check(
            &units(ONE, &changed(TWO, 5, line)),
            &Settings::default(),
        ));
        assert_eq!(all.len(), 1, "{line}: {all:?}");
        assert_eq!(all[0].1, "different_instruction", "{line}");
    }
    let all = found(&check(
        &units(
            &[ONE, &["LD M500"]].concat(),
            &[TWO, &["LDI M500"]].concat(),
        ),
        &Settings::default(),
    ));
    assert_eq!(all.len(), 1, "{all:?}");
}

#[test]
fn writes_in_another_order_are_reported() {
    let one = [ONE, &["SET M500", "RST M500"]].concat();
    let two = [TWO, &["RST M500", "SET M500"]].concat();
    let all = found(&check(&units(&one, &two), &Settings::default()));
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(
        (all[0].0.as_str(), all[0].1.as_str()),
        ("sequence", "different_order")
    );

    // Both steps that changed places are part of the finding, so a change of
    // either one needs a new answer.
    let swapped = |a: &'static str, b: &'static str| {
        check(
            &units(&[ONE, &[a, b]].concat(), &[TWO, &[b, a]].concat()),
            &Settings::default(),
        )
    };
    let report = swapped("SET M500", "SET M600");
    let finding = &report["findings"][0];
    assert_eq!(finding["one"]["steps"][0]["text"], "SET M500");
    assert_eq!(finding["one"]["steps"][1]["text"], "SET M600");
    assert_eq!(finding["two"]["steps"][0]["text"], "SET M600");
    assert_eq!(finding["two"]["steps"][1]["text"], "SET M500");
    for (a, b) in [
        ("SET M500", "SET M700"),
        ("SET M700", "SET M600"),
        ("SET M600", "SET M500"),
    ] {
        let other = swapped(a, b);
        assert_eq!(found(&other).len(), 1, "{a}, {b}");
        assert_ne!(other["findings"][0]["id"], finding["id"], "{a}, {b}");
    }
}

#[test]
fn logic_condition_and_types_are_read_from_the_project() {
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
    let (_, ir) = gx3sim_reader::convert(&sample, &Options::default()).unwrap();
    let steps = &blocks(&ir, &operand::Names::new())[0].steps;
    let source = &ir.rows[0].instructions[0];
    assert_eq!(steps[0].operation, source.operation);
    assert_eq!(steps[0].form.logic, source.logic_type);
    assert_eq!(steps[0].form.condition, source.condition);
    assert_eq!(steps[0].form.types.len(), source.operands.len());
}

#[test]
fn names_decide_the_pairs_and_people_decide_the_rest() {
    let other = ["MOV D1, D2", "MOV D3, D4", "MOV D5, D6"];
    let blocks = [
        block("SEQ_1", "HEAT_1", ONE),
        block("SEQ_2", "HEAT_1_2", TWO),
        block("SEQ_1", "SAME", ONE),
        block("SEQ_2", "SAME_2", &other),
        block("SEQ_1", "ALONE", ONE),
        block("COMMON", "MAIN", ONE),
    ];
    let report = check(&blocks, &Settings::default());
    assert_eq!(report["pairs"].as_array().unwrap().len(), 1);
    assert_eq!(report["pairs"][0]["two"]["block"], "HEAT_1_2");
    let unpaired = report["unpaired"].as_array().unwrap();
    let reasons: Vec<_> = unpaired
        .iter()
        .map(|item| item["reason"].as_str().unwrap())
        .collect();
    assert_eq!(reasons, ["no_counterpart", "different_circuits"]);

    let settings = Settings {
        separate: vec![name("SEQ_1", "ALONE"), name("SEQ_2", "SAME_2")],
        pairs: vec![(name("SEQ_1", "SAME"), name("COMMON", "MAIN"))],
        ..Settings::default()
    };
    let report = check(&blocks, &settings);
    assert_eq!(report["pairs"].as_array().unwrap().len(), 2);
    assert_eq!(report["unpaired"], json!([]));

    let absent = Settings {
        separate: vec![name("SEQ_9", "NONE")],
        ..Settings::default()
    };
    assert!(compare(&blocks, &absent).is_err());
}

#[test]
fn the_unit_number_in_the_program_wins_over_a_number_in_the_block() {
    assert_eq!(unit_of(&name("1号", "FEED_2")).1, Some('1'));
    assert_eq!(unit_of(&name("2号", "FEED_2")).1, Some('2'));
    assert_eq!(unit_of(&name("FEED", "FEED_12")).1, None);
}

#[test]
fn only_digits_that_can_be_a_unit_are_marked() {
    let families = |text: &str| -> Vec<String> {
        votes::marks(text)
            .into_iter()
            .map(|mark| mark.family)
            .collect()
    };
    assert_eq!(families("AU1_RUN"), ["AU#"]);
    assert_eq!(families("RUN_2"), ["RUN_#"]);
    assert_eq!(families("TIC_0201_FB"), ["0#01"]);
    assert_eq!(families("Hu_01"), ["0#"]);
    assert!(families("P12_A21_B100").is_empty());
}

#[test]
fn operands_of_the_project_become_names_and_device_numbers() {
    let label = |name: &str, local| SymbolName {
        name: name.into(),
        local,
    };
    let names = operand::Names::from([
        ("_lid/1/1".to_owned(), label("EQ1", false)),
        ("_lid/2/1".to_owned(), label("RUN", false)),
        ("_lid/3/1".to_owned(), label("IN1", true)),
    ]);
    let parse = |raw: &str| operand::parse(raw, &names);
    assert_eq!(
        parse("I{b=l{id=_lid/1/1}:m=pl{id=_lid/2/1}}").atoms,
        [Atom::Label("EQ1.RUN".into())]
    );
    assert_eq!(parse("_lid/3/1").atoms, [Atom::Local("IN1".into())]);
    let bit = parse("M{b=d{s=D:a=100:vt=nn}:m=c{s=Dots:v=10}}");
    assert_eq!(bit.text, "D100.A");
    assert_eq!(bit.atoms, [Atom::Device("D".into(), 100, ".A".into())]);
    assert_eq!(parse("d{s=B:a=2748:vt=nn}").text, "BABC");
    assert_eq!(
        parse("B1F0").atoms,
        [Atom::Device("B".into(), 0x1F0, String::new())]
    );
    assert_eq!(
        parse("T12").atoms,
        [Atom::Device("T".into(), 12, String::new())]
    );
    assert_eq!(parse("tl{id=_iid/4}").atoms, [Atom::Temporary]);
    assert_eq!(
        parse("c{s=K_1:v=5:si=s}").atoms,
        [Atom::Constant("5".into())]
    );
}

#[test]
fn a_saved_project_is_read_and_reported() {
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
    let (_, ir) = gx3sim_reader::convert(&sample, &Options::default()).unwrap();
    let names = gx3sim_reader::symbol_names(&sample).unwrap();
    let blocks = blocks(&ir, &names);
    assert!(blocks[0].steps.iter().any(|step| step.operation == "OUT"));
    let report = check(&blocks, &Settings::default());
    assert!(render(&report).starts_with("対にした回路 0\n"));
}
