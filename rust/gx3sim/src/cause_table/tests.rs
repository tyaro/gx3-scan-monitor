use super::*;
use gx3sim_ir::{ModelBinding, Operand, Sheet};

fn operand(text: &str) -> Operand {
    let hex = text
        .strip_prefix('H')
        .and_then(|digits| i64::from_str_radix(digits, 16).ok());
    let (operand, type_code) = match (text.strip_prefix('K'), hex) {
        (Some(value), _) if value.bytes().all(|b| b.is_ascii_digit()) => {
            (format!("c{{s=K_1:v={value}:si=s}}"), "A16s")
        }
        (_, Some(value)) => (format!("c{{s=H_1:v={value}:si=u}}"), "A16"),
        _ => (text.to_owned(), "Abl"),
    };
    Operand {
        operand,
        type_code: type_code.into(),
    }
}

fn step(
    kind: &str,
    category: &str,
    ld: &str,
    operation: &str,
    logic: &str,
    condition: &str,
    operands: &[&str],
) -> Instruction {
    Instruction {
        kind: kind.into(),
        operation: operation.into(),
        cell: "0,0".into(),
        ld_category: category.into(),
        ld_operation: ld.into(),
        logic_type: logic.into(),
        condition: condition.into(),
        operands: operands.iter().map(|text| operand(text)).collect(),
        model: ModelBinding::Stop {
            stop: "test".into(),
        },
    }
}

/// One mnemonic (`LD X0`, `ANI X1`, `OUT T1 K10`, `LD>= D0 K5`) as IR.
fn mnemonic(line: &str) -> Instruction {
    let mut words = line.split_whitespace();
    let name = words.next().unwrap();
    let args: Vec<&str> = words.collect();
    let contact = |logic, ld, operation, condition| {
        step("data", "ct", ld, operation, logic, condition, &args)
    };
    for (prefix, logic) in [("LD", "l"), ("AND", "a"), ("OR", "o")] {
        if let Some(symbol) = name.strip_prefix(prefix) {
            let compare = match symbol {
                "=" => Some("EQ"),
                "<>" => Some("NE"),
                ">" => Some("GT"),
                "<" => Some("LT"),
                ">=" => Some("GE"),
                "<=" => Some("LE"),
                _ => None,
            };
            if let Some(operation) = compare {
                let mut item = contact(logic, symbol, operation, "a");
                for operand in &mut item.operands {
                    operand.type_code = "A16s".into();
                }
                return item;
            }
            match symbol {
                "" => return contact(logic, "a", "A", "a"),
                "I" | "N" | "NI" => return contact(logic, "b", "B", "a"),
                "P" => return contact(logic, "a", "A", "p"),
                "F" => return contact(logic, "a", "A", "f"),
                _ => {}
            }
        }
    }
    match name {
        "ANI" => contact("a", "b", "B", "a"),
        "ANB" | "ORB" | "MPS" | "MRD" | "MPP" => step("branch", "", "", name, "", "", &[]),
        "INV" => step("data", "ct", "INV", "INV", "", "a", &[]),
        "MEP" => step("data", "ct", "ME", "ME", "", "p", &[]),
        "OUT" if args.len() == 2 => step("data", "cl", "OUT__16", "OUT", "", "a", &args),
        "OUT" => step("data", "cl", "c", "OUT", "", "a", &args),
        "SET" | "RST" => step("data", "cl", name, name, "", "a", &args),
        "MOV" | "MOVP" => {
            let condition = if name == "MOVP" { "p" } else { "a" };
            let mut item = step("data", "cl", name, "MOV", "", condition, &args);
            for operand in &mut item.operands {
                operand.type_code = "A16".into();
            }
            item
        }
        "DMOV" | "BMOV" | "TO" | "FROM" => {
            let operation = if name == "DMOV" { "MOV" } else { name };
            let mut item = step("data", "cl", name, operation, "", "a", &args);
            let code = if name == "DMOV" { "A32" } else { "A16" };
            for operand in &mut item.operands {
                operand.type_code = code.into();
            }
            item
        }
        "FMOV" | "DATERD" => {
            let mut item = step("data", "cl", name, name, "", "a", &args);
            for operand in &mut item.operands {
                operand.type_code = if name == "FMOV" { "A16" } else { "A16a" }.into();
            }
            item
        }
        "PSCAN" => {
            let mut item = step("data", "cl", name, name, "", "a", &args);
            item.operands[0] = Operand {
                operand: format!("c{{s=String:v={0}:t=\"{0}\"}}", args[0]),
                type_code: "Asd".into(),
            };
            item
        }
        "MC" | "MCR" | "CJ" | "CALL" | "FEND" | "RET" => {
            step("data", "cl", name, name, "", "a", &args)
        }
        _ => panic!("unknown mnemonic {name}"),
    }
}

/// Rungs separated by `;`, mnemonics by `,`.
pub(crate) fn program(source: &str) -> TrialIr {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
    let (_, mut ir) = gx3sim_reader::convert(&sample, &Options::default()).unwrap();
    let template = ir.rows.remove(0);
    let db = template.key.0.clone();
    ir.rows = source
        .split(';')
        .enumerate()
        .map(|(index, rung)| Row {
            key: (db.clone(), format!("_guid/{index}")),
            stop: None,
            position: Some(index as f64),
            mil_member: template.mil_member.clone(),
            pointers: vec![],
            instructions: rung
                .split(',')
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(mnemonic)
                .collect(),
            call: None,
        })
        .collect();
    ir.plan.sheets = vec![Sheet {
        program_position: 1,
        program_name: Some("MAIN".into()),
        block_position: 0,
        block_name: Some("BLOCK".into()),
        key: ir.rows[0].key.clone(),
        language: "LD".into(),
    }];
    ir
}

fn analyse(source: &str, outputs: &[&str]) -> Value {
    let ir = program(source);
    let outputs: Vec<String> = outputs.iter().map(|name| (*name).to_owned()).collect();
    report(&ir, &outputs).unwrap()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key]["text"].as_str().unwrap_or("-")
}

#[test]
fn cause_series_and_parallel_blocks() {
    let result = analyse(
        "LD X0, AND X1, LD X2, AND X3, ORB, LD X4, OR X5, ANB, OUT Y0",
        &["Y0"],
    );
    let y0 = &result["outputs"][0];
    assert_eq!(y0["mode"], "out");
    assert_eq!(text(y0, "start"), "(X0 & X1 | X2 & X3) & (X4 | X5)");
    assert_eq!(y0["writers"][0]["program"], "MAIN");
    assert_eq!(y0["writers"][0]["block"], "BLOCK");
    assert_eq!(y0["writers"][0]["row"], 1);
    assert_eq!(y0["writers"][0]["instruction"], "OUT");
    assert_eq!(y0["inputs"], json!(["X0", "X1", "X2", "X3", "X4", "X5"]));
}

#[test]
fn cause_branch_stack_reuses_the_saved_condition() {
    let result = analyse(
        "LD X0, MPS, AND X1, OUT Y0, MRD, AND X2, OUT Y1, MPP, ANI X3, OUT Y2",
        &["Y0", "Y1", "Y2"],
    );
    assert_eq!(text(&result["outputs"][0], "start"), "X0 & X1");
    assert_eq!(text(&result["outputs"][1], "start"), "X0 & X2");
    assert_eq!(text(&result["outputs"][2], "start"), "X0 & !X3");
    assert_eq!(result["outputs"][2]["blocking"], json!(["X3"]));
}

#[test]
fn cause_self_hold_splits_start_hold_and_stop() {
    let result = analyse("LD X0, OR M0, ANI X1, OUT M0", &["M0"]);
    let m0 = &result["outputs"][0];
    assert_eq!(m0["mode"], "self_hold");
    assert_eq!(m0["self_hold"], true);
    assert_eq!(m0["self_hold_factored"], true);
    assert_eq!(text(m0, "start"), "X0");
    assert_eq!(text(m0, "hold"), "!X1");
    assert_eq!(text(m0, "reset"), "X1");
    assert_eq!(m0["blocking"], json!(["X1"]));

    // Two start paths sharing a series of hold conditions.
    let result = analyse(
        "LD X10, OUT M3; LD X11, OUT M2; LD X12, OUT M4;\
         LDI X1, AND X2, AND M3, LD X4, AND M2, ORB, OR M0, AND X5, LD X6, ORI M2, ANB, AND M4, OUT M0",
        &["M0"],
    );
    let m0 = &result["outputs"][0];
    assert_eq!(text(m0, "start"), "!X1 & X2 & X10 | X4 & X11");
    assert_eq!(text(m0, "common"), "X5 & (X6 | !X11) & X12");
    assert_eq!(text(m0, "hold"), "X5 & (X6 | !X11) & X12");
    assert_eq!(text(m0, "reset"), "!X5 | !X6 & X11 | !X12");
}

#[test]
fn cause_set_reset_latch() {
    let result = analyse("LD X0, SET M1; LD X1, RST M1", &["M1"]);
    let m1 = &result["outputs"][0];
    assert_eq!(m1["mode"], "set_reset");
    assert_eq!(text(m1, "start"), "X0");
    assert_eq!(text(m1, "reset"), "X1");
    assert_eq!(m1["writers"].as_array().unwrap().len(), 2);
    assert_eq!(m1["writers"][1]["instruction"], "RST");
}

#[test]
fn cause_alarm_latch_is_listed_not_expanded() {
    let result = analyse(
        "LD X21, SET L1; LD X2D, OUT M90; LD M90, RST L1; LD L1, OUT B1B",
        &["B1B"],
    );
    let b1b = &result["outputs"][0];
    assert_eq!(text(b1b, "start"), "L1");
    assert!(b1b["inputs"].as_array().unwrap().is_empty());
    let latch = &b1b["latches"][0];
    assert_eq!(latch["device"], "L1");
    assert_eq!(text(latch, "start"), "X21");
    assert_eq!(text(latch, "reset"), "X2D");
    assert_eq!(latch["expanded"][0]["device"], "M90");
}

#[test]
fn cause_self_hold_intermediate_is_a_latch() {
    let result = analyse("LD X0, OR M0, ANI X1, OUT M0; LD M0, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(text(y0, "start"), "M0");
    assert_eq!(y0["latches"][0]["device"], "M0");
    assert_eq!(text(&y0["latches"][0], "hold"), "!X1");
}

#[test]
fn cause_expands_single_intermediate() {
    let result = analyse("LD X0, ANI X1, OUT M5; LD M5, AND SM400, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(text(y0, "start"), "X0 & !X1");
    assert_eq!(y0["expanded"][0]["device"], "M5");
    assert_eq!(y0["expanded"][0]["condition"]["text"], "X0 & !X1");
    assert_eq!(y0["writers"][0]["condition"]["text"], "M5");
    assert_eq!(y0["blocking"], json!(["X1"]));
}

#[test]
fn cause_timer_contact_reports_coil_and_preset() {
    let result = analyse("LD X0, ANI X1, OUT T41 K10; LD T41, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(text(y0, "start"), "T41");
    let timer = &y0["timers"][0];
    assert_eq!(timer["device"], "T41");
    assert_eq!(timer["preset"], "K10");
    assert_eq!(timer["kind"], "timer");
    assert_eq!(text(timer, "start"), "X0 & !X1");
}

#[test]
fn cause_comparison_and_edge_stay_atoms() {
    let result = analyse(
        "LD= D0 K1, AND X0, OUT Y0; LDP X1, OUT Y1; LD X2, MEP, OUT Y2; LD X3, INV, OUT Y3",
        &["Y0", "Y1", "Y2", "Y3"],
    );
    let y0 = &result["outputs"][0];
    assert_eq!(text(y0, "start"), "[D0 = K1] & X0");
    assert_eq!(
        y0["unresolved"],
        json!([{ "text": "D0 = K1", "reason": "comparison" }])
    );
    let y1 = &result["outputs"][1];
    assert_eq!(text(y1, "start"), "[↑X1]");
    assert_eq!(y1["unresolved"][0]["reason"], "edge");
    assert_eq!(text(&result["outputs"][2], "start"), "[MEP(X2)]");
    assert_eq!(text(&result["outputs"][3], "start"), "!X3");
}

#[test]
fn cause_or_of_several_contacts() {
    let result = analyse(
        "LD X1, OUT M10; LD M10, OR X18, OR X19, OR X1E, OR X14, OUT Y2F",
        &["Y2F"],
    );
    let y = &result["outputs"][0];
    assert_eq!(text(y, "start"), "X1 | X18 | X19 | X1E | X14");
    assert_eq!(
        y["writers"][0]["condition"]["text"],
        "M10 | X18 | X19 | X1E | X14"
    );
}

#[test]
fn cause_word_writer_and_double_coil_are_unresolved() {
    let result = analyse(
        "LD X0, OUT M1; LD X1, OUT M1; LD M1, OUT Y0; LD X2, MOV K1 M2; LD M2, OUT Y1",
        &["Y0", "Y1"],
    );
    assert_eq!(
        result["outputs"][0]["unresolved"][0],
        json!({ "text": "M1", "reason": "multiple_out" })
    );
    assert_eq!(
        result["outputs"][1]["unresolved"][0],
        json!({ "text": "M2", "reason": "written_by_instruction" })
    );
}

#[test]
fn cause_table_renders_for_people() {
    let result = analyse("LD X0, OR M0, ANI X1, OUT M0", &["M0"]);
    let table = render_table(&result);
    assert!(table.contains("M0  自己保持"), "{table}");
    assert!(table.contains("入る: X0"), "{table}");
    assert!(table.contains("止める: X1"), "{table}");
}

#[test]
fn cause_comparison_of_constant_moves_becomes_their_conditions() {
    // The selection word is cleared every scan and set to 1 under a condition.
    let result = analyse(
        "LD SM400, MOV K0 D10, MPS, AND X1, ANI X2, MOV K1 D10, MPP, LD= K1 D10, OUT M20;\
         LD M20, OUT Y0; LD> D11 K0, OUT Y1; LD X3, MOVP K1 D11",
        &["Y0", "Y1"],
    );
    let y0 = &result["outputs"][0];
    assert_eq!(text(y0, "start"), "X1 & !X2");
    assert_eq!(y0["expanded"][0]["device"], "M20");
    assert_eq!(result["resolved_comparisons"][0]["comparison"], "K1 = D10");
    // A pulsed MOV keeps its value between scans: the comparison stays an atom.
    assert_eq!(text(&result["outputs"][1], "start"), "[D11 > K0]");
}

fn analyse_ir(ir: &TrialIr, outputs: &[&str]) -> Value {
    let outputs: Vec<String> = outputs.iter().map(|name| (*name).to_owned()).collect();
    report(ir, &outputs).unwrap()
}

#[test]
fn cause_expands_only_when_the_writer_runs_before_the_reader() {
    // Writer before reader: the same scan's value.
    let result = analyse("LD X0, OUT M0; LD M0, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(text(y0, "start"), "X0");
    assert_eq!(y0["expanded"][0]["device"], "M0");
    assert!(y0["previous_scan"].as_array().unwrap().is_empty());

    // Writer after reader: the previous scan's value stays a leaf.
    let result = analyse("LD M0, OUT Y0; LD X0, OUT M0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(text(y0, "start"), "M0[前回]");
    assert_eq!(
        y0["start"]["tree"],
        json!({ "var": "M0", "previous_scan": true })
    );
    assert!(y0["expanded"].as_array().unwrap().is_empty());
    assert_eq!(y0["previous_scan"][0]["device"], "M0");
    assert_eq!(y0["previous_scan"][0]["reason"], "written_later_in_scan");
    assert_eq!(y0["previous_scan"][0]["writers"][0]["row"], 2);
    assert!(y0["inputs"].as_array().unwrap().is_empty());
    let table = render_table(&result);
    assert!(table.contains("前回スキャンの値: M0"), "{table}");

    // A self-hold keeps its own contact as before.
    let result = analyse("LD X0, OR M0, ANI X1, OUT M0", &["M0"]);
    assert_eq!(text(&result["outputs"][0], "start"), "X0");
}

#[test]
fn cause_label_operand_resolves_through_its_device_alias() {
    let mut ir = program("LD l{id=_lid/9/1}, OUT l{id=_lid/9/2}");
    ir.label_device_aliases
        .insert("_lid/9/1".into(), ("X".into(), 0x20));
    ir.label_device_aliases
        .insert("_lid/9/2".into(), ("Y".into(), 0x30));
    let result = analyse_ir(&ir, &["Y30"]);
    let y = &result["outputs"][0];
    assert_eq!(y["mode"], "out");
    assert_eq!(text(y, "start"), "X20");
    // A label on a bit of a word.
    ir.label_device_aliases.remove("_lid/9/1");
    ir.label_bit_aliases.insert("_lid/9/1".into(), ("D".into(), 10, 15));
    assert_eq!(text(&analyse_ir(&ir, &["Y30"])["outputs"][0], "start"), "D10.F");
    assert_eq!(label_id("l{id=_lid/9/1}"), "_lid/9/1");
    assert_eq!(label_id("_lid/9/1"), "_lid/9/1");
}

#[test]
fn cause_constant_comparison_uses_the_operand_types() {
    // HFFFF in a 16-bit word read as signed is -1, so `D10 < 0` holds.
    let result = analyse(
        "LD SM400, MOV K0 D10, AND X1, MOV HFFFF D10; LD< D10 K0, OUT Y0",
        &["Y0"],
    );
    assert_eq!(text(&result["outputs"][0], "start"), "X1");
}

#[test]
fn cause_master_control_writes_its_bit() {
    let result = analyse(
        "LD X0, MC N0 M100; LD X1, OUT Y0; MCR N0; LD M100, OUT Y1",
        &["Y0", "Y1"],
    );
    assert_eq!(text(&result["outputs"][0], "start"), "X0 & X1");
    let y1 = &result["outputs"][1];
    assert_eq!(text(y1, "start"), "X0");
    assert_eq!(y1["expanded"][0]["device"], "M100");
    assert_eq!(y1["expanded"][0]["writer"]["instruction"], "MC");
}

#[test]
fn cause_flow_instructions_are_reported_incomplete() {
    let result = analyse(
        "LD X0, CJ P10; LD X1, OUT Y0; LD X2, CALL P20, CALL P21; FEND; LD X3, OUT Y1; RET",
        &["Y0"],
    );
    let incomplete = result["incomplete"].as_array().unwrap();
    let kinds: Vec<_> = incomplete
        .iter()
        .map(|item| {
            (
                item["kind"].as_str().unwrap(),
                item["place"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("jump", "MAIN/BLOCK 回路1 CJ"),
            ("subroutine_call", "MAIN/BLOCK 回路3 CALL"),
            ("subroutine_boundary", "MAIN/BLOCK 回路4 FEND"),
            ("subroutine_boundary", "MAIN/BLOCK 回路6 RET"),
        ]
    );
    let table = render_table(&result);
    assert!(table.contains("jump(MAIN/BLOCK 回路1 CJ)"), "{table}");
    assert!(
        table.contains("subroutine_call(MAIN/BLOCK 回路3 CALL ×2)"),
        "{table}"
    );
    assert_eq!(incomplete[1]["count"], 2);
    // Flow alone hides no writer: the contacts stay confirmed inputs.
    assert_eq!(result["outputs"][0]["inputs"], json!(["X1"]));
}

#[test]
fn cause_inputs_are_unconfirmed_when_a_write_is_not_seen() {
    // An indexed write to the M area may reach M5; X0 cannot be written there.
    let result = analyse("LD X1, MOV K1 K4M0Z1; LD M5, AND X0, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["inputs"], json!(["X0"]));
    assert_eq!(y0["unconfirmed_inputs"], json!(["M5"]));
    assert_eq!(result["hidden_writes"][0]["area"], "M");
    let table = render_table(&result);
    assert!(table.contains("入力（未確認"), "{table}");

    // A body that is not analysed may write anything.
    let mut ir = program("LD M5, AND X0, OUT Y0");
    ir.rows[0].stop = None;
    ir.rows.push(Row {
        stop: Some("unsupported".into()),
        ..program("LD X9, OUT M5").rows.remove(0)
    });
    let result = analyse_ir(&ir, &["Y0"]);
    let y0 = &result["outputs"][0];
    assert!(y0["inputs"].as_array().unwrap().is_empty());
    assert_eq!(y0["unconfirmed_inputs"], json!(["M5", "X0"]));

    // A bit of a word that is written is not an input.
    let result = analyse("LD X1, MOV K1 D10; LD D10.3, OUT Y0", &["Y0"]);
    assert_eq!(
        result["outputs"][0]["unresolved"][0],
        json!({ "text": "D10.3", "reason": "word_written" })
    );
}

#[test]
fn cause_multi_word_writes_cover_every_word() {
    // DMOV D10 also writes D11, so a bit of D11 is not an input.
    let result = analyse("LD X1, DMOV K0 D10; LD D11.0, AND X0, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["inputs"], json!(["X0"]));
    assert_eq!(y0["unconfirmed_inputs"], json!([]));
    assert_eq!(y0["unresolved"][0]["text"], "D11.0");
    assert_eq!(y0["unresolved"][0]["reason"], "range_written");
    assert_eq!(result["hidden_writes"], json!([]));

    // K4M0 is the 16 bits M0..M15.
    let result = analyse("LD X1, MOV K1 K4M0; LD M15, AND M16, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["inputs"], json!(["M16"]));
    assert_eq!(y0["unresolved"][0]["text"], "M15");
    assert_eq!(result["hidden_writes"], json!([]));

    // A block transfer of a constant count covers exactly that many words.
    let source = "LD X1, BMOV D0 D100 K3; LD D102.0, AND D103.0, OUT Y0";
    let y0 = &analyse(source, &["Y0"])["outputs"][0];
    assert_eq!(y0["inputs"], json!(["D103.0"]));
    assert_eq!(y0["unresolved"][0]["text"], "D102.0");

    // A count that is not a constant leaves the destination's area open.
    let result = analyse("LD X1, BMOV D0 D100 D5; LD D300.0, AND M0, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["inputs"], json!(["M0"]));
    assert_eq!(y0["unconfirmed_inputs"], json!(["D300.0"]));
    assert_eq!(
        y0["unconfirmed_reasons"],
        json!({ "D300.0": ["width_unknown:D"] })
    );
}

#[test]
fn cause_module_access_writes_only_the_cpu_side() {
    // TO writes the module's buffer, not its source; FROM writes K2 words
    // from D60.
    let source = "LD X1, TO D2000 H10 D50 K1; LD X2, FROM D2000 H20 D60 K2; \
                  LD D50.0, AND D61.0, AND D62.0, OUT Y0";
    let result = analyse(source, &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["inputs"], json!(["D50.0", "D62.0"]));
    assert_eq!(y0["unresolved"][0]["text"], "D61.0");
    assert_eq!(result["hidden_writes"], json!([]));
}

#[test]
fn cause_function_devices_write_the_callers_arguments() {
    // FY0 and FD1 are the first and second arguments of the call; the third
    // is never written.
    let source = "LD X1, CALL P0 M10 D20 M30; LD X0, OUT FY0; LD X0, MOV K1 FD1; \
                  LD M10, AND D20.0, AND M30, AND D21.0, OUT Y0";
    let result = analyse(source, &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["inputs"], json!(["D21.0", "M30"]));
    assert_eq!(y0["unconfirmed_inputs"], json!([]));
    let stopped: Vec<_> = y0["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["text"].as_str().unwrap(),
                item["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert!(
        stopped.contains(&("M10", "subroutine_argument")),
        "{stopped:?}"
    );
    assert!(
        stopped.contains(&("D20.0", "subroutine_argument")),
        "{stopped:?}"
    );
    assert_eq!(result["hidden_writes"], json!([]));

    // A write through an address held in a word may still land anywhere.
    let result = analyse("LD X1, MOV K1 @D0; LD M5, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["unconfirmed_inputs"], json!(["M5"]));
    assert_eq!(y0["unconfirmed_reasons"], json!({ "M5": ["indirect:*"] }));
}

#[test]
fn cause_programs_not_run_hide_writes_only_when_they_can_run() {
    let standby = |source: &str, reason: &str| {
        let mut ir = program(source);
        ir.plan.skipped_programs = vec![(2, Some("SUB".into()), reason.into())];
        ir
    };
    // Nothing starts or calls the standby program: informational only.
    let result = analyse_ir(&standby("LD M5, OUT Y0", "standby"), &["Y0"]);
    assert_eq!(result["outputs"][0]["inputs"], json!(["M5"]));
    assert!(result["incomplete"]
        .as_array()
        .unwrap()
        .contains(&json!({ "kind": "programs_not_run" })));

    // The rows of an initial program are listed, with a note.
    let mut ir = program("LD M5, OUT Y0");
    ir.plan.initial = vec!["FIRST".into()];
    let result = analyse_ir(&ir, &["Y0"]);
    assert_eq!(result["outputs"][0]["inputs"], json!(["M5"]));
    assert!(result["incomplete"]
        .as_array()
        .unwrap()
        .contains(&json!({ "kind": "initial_programs_as_scan" })));

    // So are those of a program that an interval or an event starts.
    let mut ir = program("LD M5, OUT Y0");
    ir.plan.triggers.insert("FAST".into(), gx3sim_ir::Trigger::FixedScan { ms: 10.0 });
    let result = analyse_ir(&ir, &["Y0"]);
    assert_eq!(result["outputs"][0]["inputs"], json!(["M5"]));
    assert!(result["incomplete"]
        .as_array()
        .unwrap()
        .contains(&json!({ "kind": "triggered_programs_as_scan" })));

    // PSCAN may start it, and its body is not in the IR.
    let ir = standby("LD X1, PSCAN SUB; LD M5, OUT Y0", "standby");
    let result = analyse_ir(&ir, &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["unconfirmed_inputs"], json!(["M5"]));
    assert_eq!(
        y0["unconfirmed_reasons"],
        json!({ "M5": ["standby_program_not_analysed"] })
    );
    let table = render_table(&result);
    assert!(
        table.contains("理由 standby_program_not_analysed: M5"),
        "{table}"
    );

    // PSCAN of another program does not reach it.
    let ir = standby("LD X1, PSCAN OTHER; LD M5, OUT Y0", "standby");
    assert_eq!(
        analyse_ir(&ir, &["Y0"])["outputs"][0]["inputs"],
        json!(["M5"])
    );

    // A called standby program whose rows are in the IR is analysed.
    let mut ir = standby("LD X1, PSCAN SUB; LD M5, OUT Y0", "standby");
    ir.subroutines = Some(gx3sim_ir::Subroutines {
        depth: 16,
        limit: 1000,
        targets: vec![gx3sim_ir::SubroutineTarget {
            program: Some("SUB".into()),
            pointer: "P0".into(),
            stop: None,
            row: Some(ir.rows[0].key.clone()),
        }],
    });
    assert_eq!(
        analyse_ir(&ir, &["Y0"])["outputs"][0]["inputs"],
        json!(["M5"])
    );

    // A fixed-scan program runs without being started.
    let result = analyse_ir(&standby("LD M5, OUT Y0", "fixed_scan"), &["Y0"]);
    assert_eq!(
        result["outputs"][0]["unconfirmed_reasons"],
        json!({ "M5": ["programs_not_analysed"] })
    );
}

#[test]
fn cause_direct_out_and_overlapping_word_write_are_not_expanded() {
    // Control: no word write, so D10.3 expands to X1.
    let result = analyse("LD X1, OUT D10.3; LD D10.3, OUT Y0", &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["inputs"], json!(["X1"]));

    // The word write may turn the bit OFF: do not expand, not an input.
    let source = "LD X1, OUT D10.3; LD X2, MOV K0 D10; LD D10.3, OUT Y0";
    let result = analyse(source, &["Y0"]);
    let y0 = &result["outputs"][0];
    assert_eq!(y0["inputs"], json!([]));
    assert_eq!(y0["unconfirmed_inputs"], json!([]));
    assert_eq!(y0["unresolved"][0]["text"], "D10.3");
    assert_eq!(y0["unresolved"][0]["reason"], "overlapping_writes");

    // The other direction: reading the word whose bit is written by OUT.
    let source = "LD X1, OUT D10.3; LD X2, MOV K0 D10; LD D10, OUT Y0";
    let y0 = &analyse(source, &["Y0"])["outputs"][0];
    assert_eq!(y0["inputs"], json!([]));
}

#[test]
fn cause_queried_output_with_overlapping_write_is_not_settled() {
    // Control: only the bit write, so D10.3 is settled with start X1.
    let result = analyse("LD X1, OUT D10.3; LD D10.3, OUT Y0", &["D10.3"]);
    let bit = &result["outputs"][0];
    assert_eq!(bit["settled"], true);
    assert_eq!(bit["overlapping_writes"], json!([]));
    assert_eq!(bit["start"]["text"].as_str().unwrap_or("X1"), "X1");

    // A later word write may overwrite the bit: the exact-address writer
    // stays visible but the entry is not settled.
    let source = "LD X1, OUT D10.3; LD X2, MOV K0 D10; LD D10.3, OUT Y0";
    let result = analyse(source, &["Y0", "D10.3", "D10"]);
    // Y0 reads D10.3, whose value the analysis cannot state.
    let y0 = &result["outputs"][0];
    assert_eq!(y0["settled"], false);
    assert_eq!(y0["unsettled_reasons"], json!(["overlapping_writes"]));
    assert_eq!(y0["unresolved"][0]["reason"], "overlapping_writes");
    let bit = &result["outputs"][1];
    assert_eq!(bit["settled"], false);
    assert_ne!(bit["start"], serde_json::Value::Null);
    assert_eq!(bit["overlapping_writes"][0]["device"], "D10");
    assert!(bit["overlapping_writes"][0]["writer"]
        .as_str()
        .unwrap()
        .contains("MOV"));
    let word = &result["outputs"][2];
    assert_eq!(word["settled"], false);
    assert_eq!(word["overlapping_writes"][0]["device"], "D10.3");

    let table = render_table(&result);
    assert!(table.contains("重なる書込み: D10（"));
    assert!(table.contains("この条件だけでは決まらない"));
    assert!(table.contains("決まらない理由: overlapping_writes"));
}

#[test]
fn cause_edge_and_comparison_only_output_is_settled() {
    let result = analyse(
        "LDP X1, AND= D0 K1, OUT Y0; LD X2, MEP, OUT Y1",
        &["Y0", "Y1"],
    );
    for output in result["outputs"].as_array().unwrap() {
        assert_eq!(output["settled"], true);
        assert_eq!(output["unsettled_reasons"], json!([]));
    }
    assert!(!render_table(&result).contains("決まらない理由"));
    // A written-by-instruction leaf is not settled.
    let result = analyse("LD X1, MOV K0 D5; LD D5.0, OUT Y0", &["Y0"]);
    assert_eq!(result["outputs"][0]["settled"], false);
}
