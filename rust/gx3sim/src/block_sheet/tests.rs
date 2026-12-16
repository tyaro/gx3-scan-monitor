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
