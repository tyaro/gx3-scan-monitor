use super::*;
use crate::cause_table::tests::program;

/// The formulas of a ladder of one rung.
fn lines(rung: &str) -> Vec<String> {
    let ir = program(rung);
    let pages = pages(&ir, &Labels::new());
    let lines = pages.iter().flat_map(|page| &page.lines);
    lines.map(|line| line.text.clone()).collect()
}

#[test]
fn sheets_contacts_become_a_condition() {
    assert_eq!(
        lines("LD X0, OR X1, ANI X2, LDP X3, ORB, OUT Y0"),
        ["OUT Y0  ⟵ (X0 | X1) & !X2 | ↑X3"]
    );
    assert_eq!(lines("LD SM400, MOV D0 D1"), ["D1 := D0"]);
    assert_eq!(
        lines("LD SM400, AND X1, LD>= D0 K5, ANB, SET M1"),
        ["SET M1  ⟵ X1 & (D0 >= #5)"]
    );
}

#[test]
fn sheets_branches_keep_the_shared_condition() {
    assert_eq!(
        lines("LD X0, MPS, AND X1, OUT Y0, MRD, AND X2, OUT Y1, MPP, OUT Y2"),
        ["OUT Y0  ⟵ X0 & X1", "OUT Y1  ⟵ X0 & X2", "OUT Y2  ⟵ X0"]
    );
    // Outputs in a row share their condition; the next circuit starts anew.
    assert_eq!(
        lines("LD X0, OUT Y0, MOV D0 D1, LD X1, OUT Y1"),
        ["OUT Y0  ⟵ X0", "D1 := D0  ⟵ X0", "OUT Y1  ⟵ X1"]
    );
    // A block after an output can also go on with the same condition.
    assert_eq!(
        lines("LD SM400, MOV D0 D1, LD M1, OR M2, ANB, OUT M3"),
        ["D1 := D0", "OUT M3  ⟵ M1 | M2"]
    );
    assert_eq!(
        lines("LD X0, MOV D0 D1, LD M1, OR M2, ANB, OUT M3"),
        ["D1 := D0  ⟵ X0", "OUT M3  ⟵ X0 & (M1 | M2)"]
    );
}

#[test]
fn sheets_keep_the_pulse_of_an_instruction() {
    assert_eq!(lines("LD X0, MOVP D0 D1"), ["D1 := D0  ⟵ ↑(X0)"]);
    assert_eq!(
        lines("LD X0, OR X1, MOVP D0 D1, MOV D0 D2"),
        ["D1 := D0  ⟵ ↑(X0 | X1)", "D2 := D0  ⟵ X0 | X1"]
    );
    assert_eq!(lines("LD SM400, MOVP D0 D1"), ["D1 := D0  ⟵ ↑(常時ON)"]);
}

/// The blocks A, B, … with one rung each.
fn blocks(rungs: &str) -> TrialIr {
    let mut ir = program(rungs);
    ir.plan.sheets = (0..ir.rows.len())
        .map(|at| gx3sim_ir::Sheet {
            program_position: 1,
            program_name: Some("MAIN".into()),
            block_position: at as i64,
            block_name: Some(char::from(b'A' + at as u8).to_string()),
            key: ir.rows[at].key.clone(),
            language: "LD".into(),
        })
        .collect();
    ir
}

fn sheets(rungs: &str) -> Vec<String> {
    let ir = blocks(rungs);
    let comments = Comments(Default::default());
    let pages = pages(&ir, &Labels::new());
    let book = Book {
        pages: &pages,
        uses: cross(&pages),
        comments: &comments,
        index: &Index::build(&ir, &serde_json::json!({}), &Labels::new()),
        findings: BTreeMap::new(),
    };
    (0..pages.len()).map(|page| book.render(page)).collect()
}

#[test]
fn sheets_list_every_line_under_a_shared_condition() {
    let rungs = "LD M0, MPS, AND X1, OUT Y0, MRD, AND X2, OUT Y1, MPP, OUT Y2; \
                 LD X5, OUT M0; LD M9, OUT Y3, MOV D0 D1";
    let found = sheets(rungs);
    let line = |at: usize, text: &str| format!("MAIN／A {at} 行 `{text}`");
    let wanted = [
        line(1, "OUT Y0  ⟵ M0 & X1"),
        line(2, "OUT Y1  ⟵ M0 & X2"),
        line(3, "OUT Y2  ⟵ M0"),
    ];
    let row = format!("| M0 | （コメントなし） | {} |", wanted.join("<br>"));
    assert!(found[1].contains(&row), "{}", found[1]);
    // The contact of one branch does not belong to the others.
    let pages = pages(&blocks(rungs), &Labels::new());
    let uses = |page: usize, signal: &str| {
        let lines = pages[page].lines.iter();
        let has = |line: &Line| {
            let mut touches = line.touches.iter();
            touches.any(|touch| Book::spelled(&touch.signal) == signal)
        };
        lines.map(has).collect::<Vec<_>>()
    };
    assert_eq!(uses(0, "X1"), [true, false, false]);
    assert_eq!(uses(0, "X2"), [false, true, false]);
    assert_eq!(uses(2, "M9"), [true, true]);
}

#[test]
fn sheets_look_up_every_device_of_a_wide_operand() {
    let found = sheets("LD X0, DMOV D0 D10; LD X1, MOV D11 D20; LD X2, MOV D30 D1");
    let reader = "| D10〜D11 | （コメントなし） | MAIN／B 1 行 `D20 := D11  ⟵ X1` |";
    assert!(found[0].contains(reader), "{}", found[0]);
    let writer =
        "| D0〜D1 | （コメントなし） | MAIN／C 1 行 `D1 := D30  ⟵ X2`<br>D0は書く回路なし |";
    assert!(found[0].contains(writer), "{}", found[0]);
    assert!(
        found[1].contains("| D11 | （コメントなし） | MAIN／A 1 行 `D10〜D11 := D0〜D1  ⟵ X0` |"),
        "{}",
        found[1]
    );
}

#[test]
fn sheets_formulas_show_the_width() {
    assert_eq!(
        lines("LD X0, MOV D0 D10, DMOV D0 D10, BMOV D0 D10 K3"),
        [
            "D10 := D0  ⟵ X0",
            "D10〜D11 := D0〜D1  ⟵ X0",
            "BMOV D0〜D2, D10〜D12, #3  ⟵ X0"
        ]
    );
}

#[test]
fn sheets_are_not_added_to_a_used_folder() {
    let out = std::env::temp_dir().join(format!("gx3sim-block-sheets-{}", std::process::id()));
    assert!(empty(&out).is_ok());
    std::fs::create_dir_all(&out).unwrap();
    assert!(empty(&out).is_ok());
    std::fs::write(out.join("001_old.md"), "old").unwrap();
    assert!(empty(&out).unwrap_err().contains("空ではありません"));
    assert_eq!(
        std::fs::read_to_string(out.join("001_old.md")).unwrap(),
        "old"
    );
    std::fs::remove_dir_all(&out).unwrap();
}

#[test]
fn sheets_show_where_signals_come_from_and_go() {
    let mut ir = program("LD M1, OUT M2; LD M2, ANI X5, OUT M3; LD M9, OUT M4");
    let names = [("MAIN", "A"), ("SUB", "B"), ("SUB", "B")];
    ir.plan.sheets = names
        .iter()
        .enumerate()
        .map(|(at, (program, block))| gx3sim_ir::Sheet {
            program_position: 1,
            program_name: Some((*program).into()),
            block_position: at as i64,
            block_name: Some((*block).into()),
            key: ir.rows[at].key.clone(),
            language: "LD".into(),
        })
        .collect();
    let mut saved = gx3sim_reader::device_comments::DeviceComments::default();
    saved.devices.insert(("M".into(), 9), "選択 |\n手動".into());
    let comments = Comments(saved);
    let pages = pages(&ir, &Labels::new());
    let raw = serde_json::json!({});
    let book = Book {
        pages: &pages,
        uses: cross(&pages),
        comments: &comments,
        index: &Index::build(&ir, &raw, &Labels::new()),
        findings: BTreeMap::new(),
    };
    let (main, sub) = (book.render(0), book.render(1));
    assert!(
        main.contains("| M2 | （コメントなし） | SUB／B 1 行 `OUT M3  ⟵ M2 & !X5` |"),
        "{main}"
    );
    assert!(
        sub.contains("| M2 | （コメントなし） | MAIN／A 1 行 `OUT M2  ⟵ M1` |"),
        "{sub}"
    );
    assert!(
        sub.contains("| M9 | 選択 \\| 手動 | **書く回路なし**（画面"),
        "{sub}"
    );
    assert!(
        sub.contains("| X5 | （コメントなし） | **書く回路なし**（入力・リンク"),
        "{sub}"
    );
    assert!(
        sub.contains("| M3 | （コメントなし） | **どの回路も読まない** |"),
        "{sub}"
    );
}

#[test]
fn sheets_inline_st_stands_where_the_fbd_has_it() {
    let load = |at: usize| {
        serde_json::json!({"position": at, "kind": "lct", "logic_type": "l", "condition": "a",
            "operation": "A", "operands": ["SM400"], "operand_types": ["Abl"]})
    };
    let copy = |at: usize, from: &str, to: &str| {
        serde_json::json!({"position": at, "kind": "cl", "logic_type": "", "condition": "a",
            "operation": "MOV", "operands": [from, to], "operand_types": ["A16", "A16"]})
    };
    let note = |at: usize, name: &str| serde_json::json!({"position": at, "annotation": name, "parameters": []});
    let row: FbdRow = serde_json::from_value(serde_json::json!({
        "entries": [
            load(1), copy(2, "D0", "D1"), note(3, "@FE/IST_START"), note(4, "@BE/INLINE"),
            note(5, "@FE/IST_END"), load(6), copy(7, "D2", "D3")
        ],
        "binding": {"stop": null, "functions": [], "fb_calls": [], "ld_forms": [],
            "inline_actions": {"4": {"source": "1", "body": {}}}}
    }))
    .unwrap();
    let ir = program("LD X0, OUT Y0");
    let lines = Reader::new(&ir, &Labels::new()).read(&fbd_items(&row), "");
    let texts: Vec<_> = lines.iter().map(|line| line.text.as_str()).collect();
    // This body has no statements at all, which must not pass in silence.
    assert_eq!(
        texts,
        ["D1 := D0", "（埋め込みの ST を読めません）", "D3 := D2"]
    );
}

#[test]
fn sheets_tell_a_sure_write_from_one_that_an_index_decides() {
    // B writes D100 by an index chosen while running, and D102 for certain.
    let ir =
        blocks("LD X0, MOV D100 D0, MOV D102 D1, MOV D104 D2; LD X1, MOV D9 D100, MOV D9 D102");
    let mut pages = pages(&ir, &Labels::new());
    let touch = pages[1].lines[0].touches.iter_mut();
    for touch in touch.filter(|touch| touch.access == Access::Write) {
        touch.maybe = true;
        touch.count = 3;
    }
    pages[1].lines[0].text = "list[i] := D9".into();
    let comments = Comments(Default::default());
    let book = Book {
        pages: &pages,
        uses: cross(&pages),
        comments: &comments,
        index: &Index::build(&ir, &serde_json::json!({}), &Labels::new()),
        findings: BTreeMap::new(),
    };
    let perhaps = "添字しだいで書く可能性: MAIN／B 1 行 `list[i] := D9";
    let sheet = book.render(0);
    let row = |name: &str| {
        let start = format!("| {name} | ");
        let found = sheet.lines().find(|line| line.starts_with(&start));
        found.unwrap_or_else(|| panic!("{sheet}")).to_owned()
    };
    let only = row("D100");
    assert!(
        only.contains("**確かな書込みなし**") && only.contains(perhaps),
        "{only}"
    );
    let both = row("D102");
    assert!(both.contains("MAIN／B 2 行 `D102 := D9"), "{both}");
    assert!(both.contains(perhaps) && !both.contains("なし**"), "{both}");
    let none = row("D104");
    assert!(
        none.contains("書く回路なし") && !none.contains("添字"),
        "{none}"
    );
    // The sheet that writes says that the index decides, and who reads it.
    let writer = book.render(1);
    assert!(writer.contains("| D100〜D102（添字しだい） | "), "{writer}");
}

#[test]
fn sheets_do_not_call_a_variable_unwritten_when_an_index_decides() {
    let ir = blocks("LD SM400, MOV D1 D2, MOV D3 D4, MOV D5 D6, MOV D7 D8");
    let mut pages = pages(&ir, &Labels::new());
    // list[i] := D1; D4 := list[4]; D6 := never; out[1] := D7
    let mut rename = |line: usize, access: Access, name: &str, maybe: bool| {
        let mut touches = pages[0].lines[line].touches.iter_mut();
        let touch = touches.find(|touch| touch.access == access).unwrap();
        touch.signal = Signal::Local("1".into(), name.into());
        touch.maybe = maybe;
    };
    rename(0, Access::Write, "list", true);
    rename(1, Access::Read, "list[#4]", false);
    rename(2, Access::Read, "never", false);
    rename(3, Access::Write, "out[#1]", false);
    let show = |pages: &[Page]| {
        let comments = Comments(Default::default());
        let book = Book {
            pages,
            uses: cross(pages),
            comments: &comments,
            index: &Index::build(&ir, &serde_json::json!({}), &Labels::new()),
            findings: BTreeMap::new(),
        };
        let sheet = book.render(0);
        let lines = sheet.lines().filter(|line| line.contains("の無い変数"));
        lines.map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(
        show(&pages),
        [
            "読むが、書く所の無い変数（初期値のまま。ST のブロックと FB の中は見ていない）: never",
            "読むが、確かな書込みの無い変数（添字しだいで書く可能性あり）: list[#4]（この回路の 1 行）",
            "書くが、読む所の無い変数: out[#1]",
        ]
    );
    // The same for a read that an index decides.
    let touch = &mut pages[0].lines[2].touches;
    let read = touch.iter_mut().find(|touch| touch.access == Access::Read);
    let read = read.unwrap();
    (read.signal, read.maybe) = (Signal::Local("1".into(), "out".into()), true);
    let found = show(&pages);
    let wanted =
        "書くが、確かな読出しの無い変数（添字しだいで読む可能性あり）: out[#1]（この回路の 3 行）";
    assert_eq!(found[1..], [wanted]);
}
