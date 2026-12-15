use super::*;
use crate::cause_table::tests::program;

/// A fan circuit with local and remote operation, a latched alarm that
/// blocks the run, a delayed alarm that does not latch, an NC power-fail
/// contact, and a bit only an unanalysed write may reach (M5).
const PANEL: &str = "\
LD X10, ANI X12, LD B100, AND X12, ORB, OR Y20, AND X11, AND B101, ANI L1, AND X30, OUT Y20;\
LD X15, OUT B200;\
LD X12, OUT B201;\
LD X20, SET L1;\
LDP X1F, RST L1;\
LD L1, OUT B210;\
LDI X21, OUT T1 K20;\
LD T1, OUT B211;\
LDI X30, OUT B212;\
LD SM400, MOV K1 K4M0Z1;\
LD M5, OUT B213;\
LD Y20, ANI X15, OUT T2 K30;\
LD T2, OUT B214";

fn classification(stop_normal: bool) -> String {
    json!({
        "version": 2,
        "inputs": {
            "X10": {"category": "control_box", "role": "start", "circuit": "fanA", "normal": false},
            "X11": {"category": "control_box", "role": "stop", "circuit": "fanA", "normal": stop_normal},
            "X12": {"category": "control_box", "role": "central_select", "circuit": "fanA", "normal": false},
            "B100": {"category": "remote", "role": "start", "circuit": "fanA", "normal": false},
            "B101": {"category": "remote", "role": "stop", "circuit": "fanA", "normal": true},
            "X1F": {"category": "control_box", "role": "reset", "normal": false},
            "X20": {"category": "alarm_contact", "normal": false, "comment": "overheat"},
            "X21": {"category": "alarm_contact", "normal": true},
            "X30": {"category": "breaker", "normal": true},
            "X40": {"category": "unit_status", "normal": true},
            "M5": {"category": "alarm_contact", "normal": false},
            "X15": {"category": "answer", "circuit": "fanA"}
        },
        "circuits": {"fanA": {"command": "Y20", "answer": "X15", "status": ["B200"]}},
        "observe": ["B201", "B210", "B211", "B212", "B213", "B214"]
    })
    .to_string()
}

fn scenario() -> Value {
    draft(&program(PANEL), &classification(true)).unwrap()
}

fn labels(scenario: &Value) -> Vec<String> {
    scenario["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["label"].as_str().unwrap().to_owned())
        .collect()
}

fn stage<'a>(scenario: &'a Value, label: &str) -> &'a Value {
    scenario["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["label"] == label)
        .unwrap_or_else(|| panic!("no stage {label}: {:#?}", labels(scenario)))
}

fn kinds(scenario: &Value) -> Vec<(String, String)> {
    scenario["questions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| {
            (
                q["kind"].as_str().unwrap().to_owned(),
                q["devices"][0].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn scenario_stage_list_follows_the_templates() {
    let s = scenario();
    let expected = [
        "初期状態（すべての入力をふだんの値にする）",
        "fanA 現場起動（X10）",
        "fanA 現場停止（X11）",
        "fanA 中央選択（X12 を入れる）",
        "fanA 中央選択中の現場起動は無視される（X10）",
        "fanA 遠隔起動（B100）",
        "fanA 遠隔停止（B101）",
        "fanA 現場に戻す（X12 を戻す）",
        "X20（overheat） の前に fanA を起動（X10）",
        "X20（overheat） を異常にする",
        "X20（overheat） を戻す",
        "X20（overheat） の警報中は fanA を起動できない（X10）",
        "X20（overheat） の警報を復帰する（X1F）",
        "X20（overheat） の復帰後に fanA を起動（X10）",
        "X20（overheat） の試験の後に fanA を停止（X11）",
        "X21 を異常にする",
        "X21 を戻す",
        "X30 の前に fanA を起動（X10）",
        "X30 を異常にする",
        "X30 を戻す",
        "X30 の復帰後に fanA を起動（X10）",
        "X30 の試験の後に fanA を停止（X11）",
        "fanA 起動時にアンサーOFF固着（X15、X10）",
        "fanA アンサー復帰（X15 が Y20 に従う）",
        "fanA 停止時にアンサーON固着（X15、X11）",
        "fanA アンサー復帰（X15 が Y20 に従う）",
    ];
    assert_eq!(labels(&s), expected);
    let ids: Vec<_> = s["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].clone())
        .collect();
    assert_eq!(ids[0], "s01");
    assert_eq!(ids[25], "s26");
}

#[test]
fn scenario_initial_stage_expects_rest_values() {
    let s = scenario();
    let initial = &s["stages"][0];
    assert_eq!(initial["template"], "initial");
    let set = &initial["actions"][0]["set"];
    assert_eq!(set["X11"], true);
    assert_eq!(set["B101"], true);
    assert_eq!(set["X10"], false);
    assert!(
        set.get("M5").is_none(),
        "unconfirmed inputs are not written"
    );
    assert!(set.get("X15").is_none(), "answers are not written");
    let expect = &initial["expect"];
    for name in ["Y20", "X15", "B200", "B201", "B210", "B211", "B212", "B214"] {
        assert_eq!(expect[name], false, "{name}: {expect}");
    }
    assert!(expect.get("B213").is_none(), "{expect}");
    let basis: Vec<&str> = initial["basis"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap())
        .collect();
    assert!(
        basis
            .iter()
            .any(|b| b.starts_with("B213 は事実から値が決まらない")),
        "{basis:?}"
    );
}

#[test]
fn scenario_run_circuit_actions_and_expectations() {
    let s = scenario();
    let start = stage(&s, "fanA 現場起動（X10）");
    assert_eq!(start["actions"], json!([{ "pulse": { "X10": true } }]));
    assert_eq!(
        start["expect"],
        json!({ "Y20": true, "X15": true, "B200": true, "B214": false })
    );
    let stop = stage(&s, "fanA 現場停止（X11）");
    assert_eq!(stop["actions"], json!([{ "pulse": { "X11": false } }]));
    assert_eq!(stop["expect"]["Y20"], false);
    let select = stage(&s, "fanA 中央選択（X12 を入れる）");
    assert_eq!(select["actions"], json!([{ "set": { "X12": true } }]));
    assert_eq!(select["expect"]["B201"], true);
    assert_eq!(select["expect"]["Y20"], false);
    let ignored = stage(&s, "fanA 中央選択中の現場起動は無視される（X10）");
    assert_eq!(ignored["expect"]["Y20"], false);
    let remote_stop = stage(&s, "fanA 遠隔停止（B101）");
    assert_eq!(
        remote_stop["actions"],
        json!([{ "pulse": { "B101": false } }])
    );
    assert_eq!(remote_stop["expect"]["Y20"], false);
    assert_eq!(stage(&s, "fanA 遠隔起動（B100）")["expect"]["Y20"], true);
    let back = stage(&s, "fanA 現場に戻す（X12 を戻す）");
    assert_eq!(back["expect"]["B201"], false);
}

#[test]
fn scenario_latched_alarm_blocks_until_reset() {
    let s = scenario();
    let on = stage(&s, "X20（overheat） を異常にする");
    assert_eq!(on["expect"]["B210"], true);
    assert_eq!(on["expect"]["Y20"], false);
    let back = stage(&s, "X20（overheat） を戻す");
    assert_eq!(back["expect"]["B210"], true, "latched: {back}");
    let basis = back["basis"].to_string();
    assert!(basis.contains("L1 は X20 で入り、[↑X1F] で解除"), "{basis}");
    let blocked = stage(&s, "X20（overheat） の警報中は fanA を起動できない（X10）");
    assert_eq!(blocked["expect"]["Y20"], false);
    let reset = stage(&s, "X20（overheat） の警報を復帰する（X1F）");
    assert_eq!(reset["actions"], json!([{ "pulse": { "X1F": true } }]));
    assert_eq!(reset["expect"]["B210"], false);
    assert_eq!(
        stage(&s, "X20（overheat） の復帰後に fanA を起動（X10）")["expect"]["Y20"],
        true
    );
}

#[test]
fn scenario_unlatched_alarm_waits_for_its_timer() {
    let s = scenario();
    let on = stage(&s, "X21 を異常にする");
    assert_eq!(on["actions"], json!([{ "set": { "X21": false } }]));
    assert_eq!(on["expect"], json!({ "B211": true }));
    let settle = on["settle_ms"].as_u64().unwrap();
    assert!(settle > MARGIN_MS, "{on}");
    assert!(on["basis"].to_string().contains("T1=2000ms"), "{on}");
    assert!(
        on["basis"]
            .to_string()
            .contains("T1 は コイル !X21、設定 K20"),
        "{on}"
    );
    let back = stage(&s, "X21 を戻す");
    assert_eq!(back["expect"], json!({ "B211": false }));
    assert!(kinds(&s).contains(&("not_latched".into(), "B211".into())));
}

#[test]
fn scenario_power_fail_contact_stops_the_circuit() {
    let s = scenario();
    let on = stage(&s, "X30 を異常にする");
    assert_eq!(on["actions"], json!([{ "set": { "X30": false } }]));
    assert_eq!(on["expect"]["B212"], true);
    assert_eq!(on["expect"]["Y20"], false);
    assert_eq!(stage(&s, "X30 を戻す")["expect"]["B212"], false);
    assert!(kinds(&s).contains(&("not_latched".into(), "B212".into())));
}

#[test]
fn scenario_answer_faults() {
    let s = scenario();
    let stuck = stage(&s, "fanA 起動時にアンサーOFF固着（X15、X10）");
    assert_eq!(
        stuck["actions"],
        json!([
            { "fault": { "action": "fan_stuck_off", "feedback": "X15" } },
            { "pulse": { "X10": true } }
        ])
    );
    assert_eq!(
        stuck["expect"],
        json!({ "Y20": true, "X15": false, "B200": false, "B214": true })
    );
    assert!(stuck["settle_ms"].as_u64().unwrap() > MARGIN_MS);
    let stages = s["stages"].as_array().unwrap();
    let n = stages.len();
    assert_eq!(stages[n - 3]["expect"]["Y20"], true);
    assert_eq!(stages[n - 3]["expect"]["X15"], true);
    assert_eq!(
        stages[n - 2]["expect"],
        json!({ "Y20": false, "X15": true, "B200": true, "B214": false })
    );
    assert_eq!(stages[n - 1]["expect"]["X15"], false);
}

#[test]
fn scenario_questions_and_uncovered() {
    let s = scenario();
    let kinds = kinds(&s);
    assert!(
        kinds.contains(&("unconfirmed_input".into(), "M5".into())),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("no_effect".into(), "X40".into())),
        "{kinds:?}"
    );
    assert!(
        !kinds.iter().any(|(k, _)| k == "intent_mismatch"),
        "{kinds:?}"
    );
    assert!(
        !kinds.iter().any(|(k, _)| k == "unclassified_input"),
        "{kinds:?}"
    );
    assert!(
        !kinds.iter().any(|(k, _)| k.starts_with("stop_")),
        "{kinds:?}"
    );
    assert_eq!(
        s["uncovered"],
        json!([{ "device": "X40", "reason": "どの監視出力にも効かない", "comment": null }])
    );
    let text = summary(&s);
    assert!(text.starts_with("段階 26 件"), "{text}");
}

#[test]
fn scenario_stop_polarity_disagreement_is_a_question() {
    let s = draft(&program(PANEL), &classification(false)).unwrap();
    let kinds = kinds(&s);
    assert!(
        kinds.contains(&("stop_polarity".into(), "X11".into())),
        "{kinds:?}"
    );
    // X11 resting OFF opens the hold: the fan cannot start, so the start
    // stage has a question instead of an expectation.
    let start = stage(&s, "fanA 現場起動（X10）");
    assert!(start["expect"].get("Y20").is_none(), "{start}");
    assert!(
        kinds.contains(&("intent_mismatch".into(), "Y20".into())),
        "{kinds:?}"
    );
}

#[test]
fn scenario_missing_reset_defers_the_alarm() {
    let s = draft(
        &program("LD X10, OR Y20, AND X11, ANI L1, OUT Y20; LD X20, SET L1; LD X1F, RST L1; LD L1, OUT B210; LDI X21, OUT B211"),
        &json!({
            "version": 2,
            "inputs": {
                "X10": {"category": "control_box", "role": "start", "circuit": "c", "normal": false},
                "X11": {"category": "control_box", "role": "stop", "circuit": "c", "normal": true},
                "X1F": {"category": "control_box", "role": "other", "normal": false},
                "X20": {"category": "alarm_contact", "normal": false},
                "X21": {"category": "alarm_contact", "normal": true}
            },
            "circuits": {"c": {"command": "Y20"}},
            "observe": ["B210", "B211"]
        })
        .to_string(),
    )
    .unwrap();
    let labels = labels(&s);
    let x20 = labels.iter().position(|l| l == "X20 を異常にする").unwrap();
    let x21 = labels.iter().position(|l| l == "X21 を異常にする").unwrap();
    assert!(x21 < x20, "{labels:?}");
    assert!(kinds(&s).contains(&("no_reset".into(), "L1".into())));
    assert!(
        s["uncovered"].to_string().contains("型のない役（other）"),
        "{}",
        s["uncovered"]
    );
}

#[test]
fn scenario_classification_is_validated() {
    let ir = program(PANEL);
    let bad = |text: &str| draft(&ir, text).unwrap_err();
    assert!(bad(r#"{"version": 1, "inputs": {}}"#).contains("version"));
    assert!(bad(r#"{"version": 2, "inputs": {}, "extra": 1}"#).contains("unknown field"));
    assert!(bad(r#"{"version": 2, "inputs": {"X10": {"category": "control_box", "role": "go", "normal": false}}}"#)
        .contains("unknown variant"));
    assert!(bad(r#"{"version": 2, "inputs": {"X10": {"category": "control_box", "normal": false, "circuit": "nope"}}}"#)
        .contains("nope"));
    assert!(
        bad(r#"{"version": 2, "inputs": {"X10": {"category": "alarm_contact"}}}"#)
            .contains("normal")
    );
    assert!(
        bad(r#"{"version": 2, "inputs": {"Y20": {"category": "other", "normal": false}}}"#)
            .contains("回路が書く")
    );
    assert!(
        bad(r#"{"version": 2, "inputs": {"QQ1": {"category": "other", "normal": false}}}"#)
            .contains("番地")
    );
    assert!(bad(r#"{"version": 2, "inputs": {}, "observe": ["B999"]}"#)
        .contains("書く回路がありません"));
}

#[test]
fn scenario_classification_rejects_system_device() {
    let ir = program(PANEL);
    let error = draft(
        &ir,
        r#"{"version": 2, "inputs": {"SM403": {"category": "other", "normal": true}}}"#,
    )
    .unwrap_err();
    assert!(error.contains("SM403"), "{error}");
    assert!(error.contains("システムの番地"), "{error}");
}

fn small(program_text: &str, cls: Value) -> Value {
    draft(&program(program_text), &cls.to_string()).unwrap()
}

/// A fan-ran memory M30 held by a long off-delay timer T5 (1800 s) after
/// the fan stops, and a short run timer T6 (3 s).
#[test]
fn scenario_long_timer_is_not_waited_for() {
    let s = small(
        "LD X10, OR Y20, AND X11, OUT Y20; LDI Y20, OUT T5 K18000; LD Y20, OR M30, ANI T5, OUT M30; LD M30, OUT B230; LD Y20, OUT T6 K30; LD T6, OUT B231",
        json!({
            "version": 2,
            "inputs": {
                "X10": {"category": "control_box", "role": "start", "circuit": "c", "normal": false},
                "X11": {"category": "control_box", "role": "stop", "circuit": "c", "normal": true}
            },
            "circuits": {"c": {"command": "Y20"}},
            "observe": ["B230", "B231"]
        }),
    );
    let initial = &s["stages"][0];
    assert_eq!(initial["settle_ms"], MARGIN_MS, "{initial}");
    let start = stage(&s, "c 現場起動（X10）");
    assert_eq!(
        start["expect"],
        json!({ "Y20": true, "B230": true, "B231": true })
    );
    assert_eq!(start["settle_ms"], 3000 + MARGIN_MS, "{start}");
    assert!(start["basis"].to_string().contains("T6=3000ms"), "{start}");
    let stop = stage(&s, "c 現場停止（X11）");
    assert_eq!(stop["settle_ms"], MARGIN_MS, "{stop}");
    assert!(stop["expect"].get("B230").is_none(), "{stop}");
    assert_eq!(stop["expect"]["B231"], false, "{stop}");
    assert!(stop["basis"].to_string().contains("T5"), "{stop}");
    let long: Vec<&Value> = s["questions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|q| q["kind"] == "long_timer")
        .collect();
    assert_eq!(long.len(), 1, "{:#?}", s["questions"]);
    assert_eq!(long[0]["devices"], json!(["T5", "B230"]));
    assert!(
        long[0]["text"].as_str().unwrap().contains("K18000"),
        "{}",
        long[0]
    );
}

/// The central-select memory M70 reads the NC stop X11, so the expanded
/// hold of Y20 also holds `!X11` (from `!M70`); the stop still works.
#[test]
fn scenario_nc_stop_inside_an_expanded_intermediate_is_not_reversed() {
    let s = small(
        "LD X12, AND X11, OUT M70; LD X10, OR Y20, AND X11, ANI M70, OUT Y20",
        json!({
            "version": 2,
            "inputs": {
                "X10": {"category": "control_box", "role": "start", "circuit": "c", "normal": false},
                "X11": {"category": "control_box", "role": "stop", "circuit": "c", "normal": true},
                "X12": {"category": "control_box", "role": "central_select", "circuit": "c", "normal": false}
            },
            "circuits": {"c": {"command": "Y20"}}
        }),
    );
    let kinds = kinds(&s);
    assert!(
        !kinds.iter().any(|(k, _)| k.starts_with("stop_")),
        "{kinds:?}"
    );
    assert_eq!(stage(&s, "c 現場停止（X11）")["expect"]["Y20"], false);
}

/// B250 (central select active) drops when the control power X30 fails;
/// it is a status, B251 is the alarm.
#[test]
fn scenario_status_output_gets_no_alarm_intent() {
    let s = small(
        "LD X10, OR Y20, AND X11, OUT Y20; LD X12, AND X30, OUT B250; LDI X30, OUT B251",
        json!({
            "version": 2,
            "inputs": {
                "X10": {"category": "control_box", "role": "start", "circuit": "c", "normal": false},
                "X11": {"category": "control_box", "role": "stop", "circuit": "c", "normal": true},
                "X12": {"category": "other", "normal": true},
                "X30": {"category": "breaker", "normal": true}
            },
            "circuits": {"c": {"command": "Y20"}},
            "observe": {"B250": "status", "B251": "alarm"}
        }),
    );
    let kinds = kinds(&s);
    assert!(
        !kinds.iter().any(|(k, _)| k == "intent_mismatch"),
        "{kinds:?}"
    );
    assert!(
        !kinds.contains(&("not_latched".into(), "B250".into())),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("not_latched".into(), "B251".into())),
        "{kinds:?}"
    );
    let on = stage(&s, "X30 を異常にする");
    assert_eq!(on["expect"], json!({ "B250": false, "B251": true }));
    let bad = draft(
        &program("LD X12, OUT B250"),
        r#"{"version": 2, "inputs": {}, "observe": {"B250": "lamp"}}"#,
    )
    .unwrap_err();
    assert!(bad.contains("observe"), "{bad}");
}

/// B220 toggles by itself on T10 and T11: no stage may expect one value of
/// it, and the stages are the same as without it.
#[test]
fn scenario_heartbeat_is_listed_and_never_expected() {
    let ladder = "LDI X30, OUT B251; LDI T11, OUT T10 K30; LD T10, OUT T11 K30; LD T10, OUT B220";
    let classes = |observe: Value| {
        json!({
            "version": 2,
            "inputs": {"X30": {"category": "breaker", "normal": true}},
            "observe": observe
        })
    };
    let s = small(
        ladder,
        classes(json!({"B251": "alarm", "B220": "heartbeat"})),
    );
    let without = small(ladder, classes(json!({"B251": "alarm"})));
    assert_eq!(s["stages"], without["stages"]);
    assert_eq!(s["questions"], without["questions"]);
    assert_eq!(s["heartbeats"][0]["device"], "B220");
    assert_eq!(without["heartbeats"], json!([]));
    assert!(summary(&s).contains("生存信号"));
    assert!(summary(&s).contains("B220"));

    let bad = |classes: Value| draft(&program(ladder), &classes.to_string()).unwrap_err();
    let mut command = classes(json!({"B220": "heartbeat"}));
    command["circuits"] = json!({"c": {"command": "B220"}});
    assert!(bad(command).contains("生存信号"));
    // Nothing writes B221, so it cannot be a sign of life.
    let unwritten = bad(classes(json!({"B221": "heartbeat"})));
    assert!(unwritten.contains("書く回路がありません"), "{unwritten}");
}

/// X25 bypasses the trip X22: the fan keeps running.
#[test]
fn scenario_bypass_template() {
    let s = small(
        "LD X10, OR Y20, AND X11, LDI X22, OR X25, ANB, OUT Y20; LD X25, OUT B215; LD X22, ANI X25, OUT B216",
        json!({
            "version": 2,
            "inputs": {
                "X10": {"category": "control_box", "role": "start", "circuit": "c", "normal": false},
                "X11": {"category": "control_box", "role": "stop", "circuit": "c", "normal": true},
                "X22": {"category": "alarm_contact", "normal": false},
                "X25": {"category": "control_box", "role": "bypass", "circuit": "c", "normal": false, "comment": "bypass"}
            },
            "circuits": {"c": {"command": "Y20"}},
            "observe": ["B215", "B216"]
        }),
    );
    let labels = labels(&s);
    let from = labels
        .iter()
        .position(|l| l == "X25（bypass） のバイパスの前に c を起動（X10）")
        .unwrap_or_else(|| panic!("{labels:?}"));
    assert_eq!(
        labels[from..from + 4],
        [
            "X25（bypass） のバイパスの前に c を起動（X10）",
            "X25（bypass） をバイパスにする",
            "X25（bypass） のバイパスを戻す",
            "X25（bypass） の試験の後に c を停止（X11）",
        ]
    );
    let on = stage(&s, "X25（bypass） をバイパスにする");
    assert_eq!(on["template"], "bypass");
    assert_eq!(on["actions"], json!([{ "set": { "X25": true } }]));
    assert_eq!(
        on["expect"],
        json!({ "Y20": true, "B215": true, "B216": false })
    );
    let back = stage(&s, "X25（bypass） のバイパスを戻す");
    assert_eq!(back["expect"]["B215"], false);
    assert_eq!(back["expect"]["Y20"], true);
    assert!(!kinds(&s).iter().any(|(k, _)| k == "intent_mismatch"));
    assert!(
        !s["uncovered"].to_string().contains("X25"),
        "{}",
        s["uncovered"]
    );
}

#[test]
fn scenario_system_devices_are_listed_not_questioned() {
    let s = small(
        "LD X10, OR Y20, AND X11, ANI SM51, ANI X49, OUT Y20; LD SB66, OUT B260",
        json!({
            "version": 2,
            "inputs": {
                "X10": {"category": "control_box", "role": "start", "circuit": "c", "normal": false},
                "X11": {"category": "control_box", "role": "stop", "circuit": "c", "normal": true}
            },
            "circuits": {"c": {"command": "Y20"}},
            "observe": ["B260"]
        }),
    );
    let kinds = kinds(&s);
    assert!(
        kinds.contains(&("unclassified_input".into(), "X49".into())),
        "{kinds:?}"
    );
    assert!(
        !kinds.iter().any(|(_, d)| d == "SM51" || d == "SB66"),
        "{kinds:?}"
    );
    assert_eq!(
        s["system_devices"],
        json!([
            { "device": "SB66", "note": "シミュレータの値のまま。期待値の計算では値を決めない" },
            { "device": "SM51", "note": "シミュレータの値のまま。期待値の計算では値を決めない" }
        ])
    );
}

fn fan_c(extra_inputs: Value, observe: &[&str]) -> Value {
    let mut inputs = json!({
        "X10": {"category": "control_box", "role": "start", "circuit": "c", "normal": false},
        "X11": {"category": "control_box", "role": "stop", "circuit": "c", "normal": true}
    });
    inputs
        .as_object_mut()
        .unwrap()
        .extend(extra_inputs.as_object().unwrap().clone());
    json!({
        "version": 2,
        "inputs": inputs,
        "circuits": {"c": {"command": "Y20"}},
        "observe": observe
    })
}

fn expects_anywhere(s: &Value, device: &str) -> Vec<String> {
    s["stages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|st| st["expect"].get(device).is_some())
        .map(|st| st["label"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn scenario_unclassified_input_is_unknown_not_off() {
    let s = small(
        "LD X10, OR Y20, AND X11, OUT Y20; LDI X49, OUT B260",
        fan_c(json!({}), &["B260"]),
    );
    assert!(
        expects_anywhere(&s, "B260").is_empty(),
        "{:#?}",
        s["stages"]
    );
    let q = s["questions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["kind"] == "unclassified_input")
        .unwrap_or_else(|| panic!("{:#?}", s["questions"]));
    assert_eq!(q["devices"], json!(["X49"]));
    assert!(
        q["text"]
            .as_str()
            .unwrap()
            .contains("値は決まらないものとして扱う"),
        "{q}"
    );
}

#[test]
fn scenario_system_device_is_unknown_but_folded_constant_is_definite() {
    let s = small(
        "LD X10, OR Y20, AND X11, OUT Y20; LD SM403, OUT B260; LD SM400, OUT B261",
        fan_c(json!({}), &["B260", "B261"]),
    );
    assert!(
        expects_anywhere(&s, "B260").is_empty(),
        "{:#?}",
        s["stages"]
    );
    assert_eq!(s["stages"][0]["expect"]["B261"], true, "{}", s["stages"][0]);
    assert_eq!(
        s["system_devices"],
        json!([{ "device": "SM403", "note": "シミュレータの値のまま。期待値の計算では値を決めない" }])
    );
}

#[test]
fn scenario_timer_with_register_preset_is_unknown_while_energized() {
    let s = small(
        "LD X10, OR Y20, AND X11, OUT Y20; LD SM400, MOV K300 D0; LD X20, OUT T1 D0; LD T1, OUT B210",
        fan_c(
            json!({ "X20": {"category": "alarm_contact", "normal": false} }),
            &["B210"],
        ),
    );
    assert_eq!(
        s["stages"][0]["expect"]["B210"], false,
        "{}",
        s["stages"][0]
    );
    let on = stage(&s, "X20 を異常にする");
    assert!(on["expect"].get("B210").is_none(), "{on}");
    assert!(
        kinds(&s).contains(&("timer_preset_unknown".into(), "T1".into())),
        "{:?}",
        kinds(&s)
    );
}

#[test]
fn scenario_directly_latched_alarm_gets_a_reset_stage() {
    let program_text = "LD X10, OR Y20, AND X11, OUT Y20; LD X20, SET B210; LD X1F, RST B210";
    let s = small(
        program_text,
        fan_c(
            json!({
                "X20": {"category": "alarm_contact", "normal": false},
                "X1F": {"category": "control_box", "role": "reset", "normal": false}
            }),
            &["B210"],
        ),
    );
    assert_eq!(stage(&s, "X20 を異常にする")["expect"]["B210"], true);
    let back = stage(&s, "X20 を戻す");
    assert_eq!(back["expect"]["B210"], true, "{back}");
    let reset = stage(&s, "X20 の警報を復帰する（X1F）");
    assert_eq!(reset["actions"], json!([{ "pulse": { "X1F": true } }]));
    assert_eq!(reset["expect"]["B210"], false, "{reset}");

    let missing = small(
        program_text,
        fan_c(
            json!({
                "X20": {"category": "alarm_contact", "normal": false},
                "X1F": {"category": "control_box", "normal": false}
            }),
            &["B210"],
        ),
    );
    assert!(
        kinds(&missing).contains(&("no_reset".into(), "B210".into())),
        "{:?}",
        kinds(&missing)
    );
}
