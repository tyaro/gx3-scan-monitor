use super::*;
use crate::cause_table::tests::program;
use gx3sim_ir::Sheet;

/// Circuits as `program／block: rungs`, each rung with its own sheet.
fn circuits(blocks: &[(&str, &str, &str)]) -> TrialIr {
    let source: Vec<_> = blocks.iter().map(|(_, _, rungs)| *rungs).collect();
    let mut ir = program(&source.join(";"));
    let mut names = blocks
        .iter()
        .flat_map(|(program, block, rungs)| rungs.split(';').map(move |_| (program, block)));
    ir.plan.sheets = ir
        .rows
        .iter()
        .enumerate()
        .map(|(at, row)| {
            let (program, block) = names.next().unwrap();
            Sheet {
                program_position: 1,
                program_name: Some((*program).into()),
                block_position: at as _,
                block_name: Some((*block).into()),
                key: row.key.clone(),
                language: "LD".into(),
            }
        })
        .collect();
    ir
}

fn comments(list: &[(&str, &str)]) -> Comments {
    let mut found = DeviceComments::default();
    for (name, text) in list {
        let (word, bit) = name
            .split_once('.')
            .map_or((*name, None), |(w, b)| (w, Some(b)));
        let device = device::parse(word).unwrap();
        let key = (device.area.to_owned(), device.address);
        match bit {
            Some(bit) => {
                let bit = u8::from_str_radix(bit, 16).unwrap();
                found.bits.insert((key.0, key.1, bit), (*text).to_owned());
            }
            None => {
                found.devices.insert(key, (*text).to_owned());
            }
        }
    }
    Comments(found)
}

fn report(blocks: &[(&str, &str, &str)], list: &[(&str, &str)]) -> Value {
    let ir = circuits(blocks);
    check(
        &ir,
        &json!({}),
        comments(list),
        &unit_compare::Labels::new(),
    )
}

/// The devices of the findings of one category, joined by `/`.
fn found(report: &Value, category: &str) -> Vec<String> {
    let list = report["findings"].as_array().unwrap().iter();
    list.filter(|finding| finding["category"] == category)
        .map(|finding| {
            let devices = finding["devices"].as_array().unwrap();
            let names: Vec<_> = devices.iter().map(|name| name.as_str().unwrap()).collect();
            names.join("/")
        })
        .collect()
}

#[test]
fn comments_read_without_writer_or_comment() {
    let report = report(
        &[(
            "MAIN",
            "B",
            "LD M1, OUT M2; LD M2, OUT Y0; LD M3, OUT Y1; LD X5, OUT Y2; LD SM400, MOV D10 D11",
        )],
        &[("M3", "画面のスイッチ")],
    );
    assert_eq!(found(&report, "no_source"), ["D10", "M1"]);
    // An input unit fills X5, which the circuits cannot show.
    assert_eq!(found(&report, "no_source_external"), ["X5"]);
    assert_eq!(report["described_without_writer"], json!(["M3"]));
}

#[test]
fn comments_count_every_word_of_a_value_and_a_block() {
    let report = report(
        &[(
            "MAIN",
            "B",
            "LD SM400, DMOV D20 D30; LD SM400, MOV D31 D40; LD SM400, BMOV D50 D60 K3; LD SM400, MOV D62 D41; LD SM400, MOV D63 D42",
        )],
        &[("D21", "32 ビットの下の番地だけに付けた説明")],
    );
    // D31 and D62 are written as part of a longer value; D20 is described by
    // its second word.
    assert_eq!(found(&report, "no_source"), ["D50", "D51", "D52", "D63"]);
}

#[test]
fn comments_unknown_instruction_may_write_anything_it_names() {
    let quiet = report(&[("MAIN", "B", "LD M1, OUT Y0; LD SM400, PSCAN A M1")], &[]);
    assert!(found(&quiet, "no_source").is_empty(), "{quiet}");
    // Devices named in parts that are not read in detail, such as ST.
    let ir = circuits(&[("MAIN", "B", "LD M1, OUT Y0")]);
    let raw = json!({"st": [{"body": {"devices": [[0, 2, "M1"]]}}]});
    let seen = check(&ir, &raw, comments(&[]), &unit_compare::Labels::new());
    assert!(found(&seen, "no_source").is_empty(), "{seen}");
}

#[test]
fn comments_reserved_devices_in_use() {
    let report = report(
        &[("MAIN", "B", "LD M1, OUT M2; LD M3, OUT M4; LD D5.3, OUT M6")],
        &[
            ("M1", "予備ポンプ 運転"),
            ("M2", "1号予備19"),
            ("M3", "使用禁止I/O"),
            ("M4", "運転"),
            ("D5.3", "予約"),
        ],
    );
    assert_eq!(found(&report, "reserved_used"), ["D5.3", "M2", "M3"]);
}

#[test]
fn comments_unit_of_the_comment_and_of_the_circuit() {
    let report = report(
        &[
            ("SEQ2号", "RUN", "LD M1, OUT M2; LD M3, OUT M4"),
            ("COMMON", "ALARM2", "LD M1, OUT M5"),
            ("SEQ", "FAN_2", "LD M6, OUT M2"),
        ],
        &[
            ("M1", "１号 投入要求"),
            ("M2", "2号 運転"),
            ("M3", "No.1号ポンプ 運転"),
            ("M4", "1号+2号 完了"),
            ("M6", "11号 受入"),
        ],
    );
    assert_eq!(found(&report, "unit_mismatch"), ["M1"]);
    let places = report["findings"][0]["places"].as_array().unwrap();
    assert_eq!(places.len(), 1, "ALARM2 is not the circuit of unit 2");
}

/// Two units that read three settings each, with the same circuit.
fn pair(list: &[(&str, &str)]) -> Value {
    let one = "LD M10, OUT M11, MOV D100 D150, MOV D101 D151, MOV D102 D152, MOV D103 D153";
    let two = "LD M20, OUT M21, MOV D200 D250, MOV D201 D251, MOV D202 D252, MOV D203 D253";
    report(&[("SEQ1号", "RUN", one), ("SEQ2号", "RUN", two)], list)
}

#[test]
fn comments_of_corresponding_devices_differ() {
    let report = pair(&[
        ("D100", "1号 風量"),
        ("D200", "■2号温度"),
        ("D101", "1号 上限"),
        ("D201", "□2号 上限"),
    ]);
    assert_eq!(found(&report, "pair_comments_differ"), ["D100/D200"]);
}

#[test]
fn comments_habitual_prefix_is_not_a_difference() {
    let usual = pair(&[
        ("D100", "運転SW"),
        ("D200", "画面2号運転SW"),
        ("D101", "停止SW"),
        ("D201", "画面2号停止SW"),
        ("D102", "解除SW"),
        ("D202", "画面2号解除SW"),
        ("D103", "温度上限 AH"),
        ("D203", "画面2号温度上限 AL"),
    ]);
    // The ends differ for D103, which no habit explains.
    assert_eq!(found(&usual, "pair_comments_differ"), ["D103/D203"]);
    assert_eq!(usual["pairs_worded_differently"], 3);
}

#[test]
fn comments_only_one_unit_is_written() {
    let one = "LD M10, OUT M11, MOV D100 D150, MOV D101 D151";
    let two = "LD M20, OUT M21, MOV D200 D250, MOV D201 D251";
    let report = report(
        &[
            ("SEQ1号", "RUN", one),
            ("SEQ2号", "RUN", two),
            ("COMMON", "SET", "LD SM400, MOV K5 D200"),
        ],
        &[
            ("D100", "1号上限"),
            ("D200", "2号上限"),
            ("D101", "1号下限"),
            ("D201", "2号下限"),
        ],
    );
    // Nothing writes D101 and D201: both come from a screen.
    assert_eq!(found(&report, "one_unit_unwritten"), ["D100/D200"]);
}

#[test]
fn comments_neighbours_share_a_printed_line() {
    let rung = "LD SM400, MOV D10 D90, MOV D11 D91, MOV D12 D92, MOV D20 D93";
    let text = render(&report(&[("MAIN", "B", rung)], &[]));
    assert!(
        text.contains("- D10 〜 D12（3 点。下は最初の 1 点）\n"),
        "{text}"
    );
    assert!(text.contains("- D20\n"), "{text}");
}

#[test]
fn comments_another_bit_of_the_word_does_not_hide_a_bit() {
    let rungs = "LD D100.0, OUT Y0; LD D100.1, OUT Y1";
    let write = |rung: &str| format!("{rungs}; LD SM400, {rung}");
    let of = |rungs: &str, list: &[(&str, &str)]| {
        found(&report(&[("MAIN", "B", rungs)], list), "no_source")
    };
    assert_eq!(of(rungs, &[]), ["D100.0", "D100.1"]);
    assert_eq!(of(&write("OUT D100.0"), &[]), ["D100.1"]);
    assert_eq!(of(rungs, &[("D100.0", "運転")]), ["D100.1"]);
    // A writer or a comment of the whole word covers every bit.
    assert!(of(&write("MOV K0 D100"), &[]).is_empty());
    assert!(of(rungs, &[("D100", "状態")]).is_empty());
    // One written bit is enough for reading the whole word.
    assert!(of("LD SM400, OUT D7.3, MOV D7 D8", &[]).is_empty());
}

#[test]
fn comments_product_covers_what_its_saved_type_says() {
    let of = |operation: &str, code: &str| {
        let reads = "LD SM400, MOV D100 D0, MOV D101 D1, MOV D102 D2, MOV D103 D3, MOV D104 D4";
        let mut ir = circuits(&[("MAIN", "B", &format!("LD SM400, TO K1 K2 D100; {reads}"))]);
        let step = &mut ir.rows[0].instructions[1];
        step.operation = operation.into();
        step.operands[2].type_code = code.into();
        let names = unit_compare::Labels::new();
        found(&check(&ir, &json!({}), comments(&[]), &names), "no_source")
    };
    assert_eq!(of("MulOpe", "A32s"), ["D102", "D103", "D104"]);
    assert_eq!(of("MulOpe", "A32sa"), ["D104"]);
    assert_eq!(of("DivOpe", "A16sa"), ["D102", "D103", "D104"]);
    assert_eq!(of("DivOpe", "Ar32"), ["D102", "D103", "D104"]);
}

#[test]
fn comments_device_in_inline_st_may_be_written() {
    let ir = circuits(&[("MAIN", "A", "LD SM400, MOV D10 D11")]);
    let index = |raw: &Value| Index::build(&ir, raw, &Default::default()).written("D", 10, None);
    assert!(!index(&json!({"fbd": {"sheets": [{"binding": {}}]}})));
    let action = json!({"source": "1", "body": {"devices": [[0, 3, "D10"]]}});
    let binding = json!({"inline_actions": {"3": action}});
    assert!(index(&json!({"fbd": {"sheets": [{"binding": binding}]}})));
}
