use super::*;
use crate::cause_table::tests::program;
use gx3sim_ir::st::{StNode, StSheet};
use gx3sim_ir::Sheet;
use gx3sim_reader::device_comments::DeviceComments;

/// `BUF` is `ARRAY [0..9] OF INT` and `W` a `WORD`; the others are `INT`.
const LABELS: [&str; 8] = ["BUF", "I", "N", "X", "Y", "R", "TABLE", "W"];

fn id(name: &str) -> Option<String> {
    let at = LABELS.iter().position(|label| *label == name)?;
    Some(format!("_lid/1/{}", at + 1))
}

/// A call of the library. Some write into their last argument; `MOV` and the
/// `_E` ones start with EN, and an `_E` one has ENO next.
fn called(node: &StNode) -> serde_json::Value {
    let name = node.children[0].value.as_str();
    let last = node.children.len() - 2;
    let (gated, moved) = (name.ends_with("_E"), name == "MOV");
    let enabled = moved || name == "SWAP";
    let arguments: Vec<_> = (0..=last)
        .map(|at| {
            let row = match (gated, at as i64) {
                (true, 0) => -2,
                (true, 1) => -3,
                (true, at) => at - 1,
                (_, 0) if enabled => -2,
                (_, at) => at + i64::from(!enabled),
            };
            let last = at == last && (moved || matches!(name, "BMOV" | "DATERD" | "SWAP"));
            let output = last || row == -3;
            json!({"index": at, "start": 0, "end": 0, "kind": "", "formal_name_written": "",
                "formal_name": "", "formal_class": "", "move_position": 0, "actual_operand": "",
                "actual_source": [], "move_types": [], "formal_row": row,
                "gates_result": gated && at == 0,
                "direction": if output { "output" } else { "input" }})
        })
        .collect();
    // The results of these words are words.
    let word = matches!(name, "ADD" | "ADD_E");
    let types = if word {
        json!([["A16", "A16"]])
    } else {
        json!([])
    };
    json!({"start": node.start, "end": node.end, "callee": name, "callee_pou": "",
        "callee_table": "77", "status": "", "reason": "", "frame_start": 0, "funcall_position": 0,
        "frame_end": 0, "result_reads": [], "formal_rows": [], "result_uses": [],
        "result_types": types, "callee_origin": "", "eno_reads": [], "eno_types": [],
        "arguments": arguments})
}

/// The binding of an operator between `INT` values, or `WORD` ones with `W`.
fn operator(node: &StNode) -> serde_json::Value {
    let compared = node.value.contains(['=', '<', '>']);
    let word = node.children.iter().any(|child| child.value == "W");
    let code = if word { "A16u" } else { "A16s" };
    let result = if compared { "Abl" } else { code };
    json!({"start": node.start, "end": node.end, "operator": node.value, "arity": 2,
        "status": "bound", "reason": "", "position": 0, "operation": "", "operand_kinds": [],
        "result": "temp", "operand_types": [code, code, result]})
}

/// Reads the few forms of ST that the tests use.
struct Source {
    tokens: Vec<String>,
    at: usize,
    labels: Vec<(i64, i64, String)>,
    calls: Vec<serde_json::Value>,
    operators: Vec<serde_json::Value>,
    devices: Vec<(i64, i64, String)>,
}

impl Source {
    fn new(text: &str) -> Self {
        let mut spaced = text.to_owned();
        for sign in ["(", ")", "[", "]", ",", ";", "+", "-", "*", "/"] {
            spaced = spaced.replace(sign, &format!(" {sign} "));
        }
        Self {
            tokens: spaced.split_whitespace().map(str::to_owned).collect(),
            at: 0,
            labels: vec![],
            calls: vec![],
            operators: vec![],
            devices: vec![],
        }
    }

    fn peek(&self) -> &str {
        self.tokens.get(self.at).map_or("", String::as_str)
    }

    fn take(&mut self) -> String {
        self.at += 1;
        self.tokens[self.at - 1].clone()
    }

    fn eat(&mut self, token: &str) -> bool {
        let found = self.peek() == token;
        self.at += usize::from(found);
        found
    }

    fn need(&mut self, token: &str) {
        assert!(self.eat(token), "{token} at {} {}", self.at, self.peek());
    }

    /// A node from token `start` to here.
    fn node(&self, kind: &str, start: usize, value: &str, children: Vec<StNode>) -> StNode {
        StNode {
            kind: kind.into(),
            start: start as i64 * 10,
            end: self.at as i64 * 10,
            value: value.into(),
            children,
        }
    }

    fn atom(&mut self) -> StNode {
        let start = self.at;
        let token = self.take();
        if token == "(" {
            let inner = self.expression(0);
            self.need(")");
            return self.node("paren", start, "", vec![inner]);
        }
        if token == "-" || token == "NOT" {
            let inner = self.atom();
            let found = self.node("unary", start, &token, vec![inner]);
            if token == "NOT" {
                // A single value is a word here, anything else a condition.
                let word = matches!(found.children[0].kind.as_str(), "name" | "number");
                let code = if word { "A16u" } else { "Abl" };
                let mut binding = operator(&found);
                binding["arity"] = json!(1);
                binding["operand_types"] = json!([code, code]);
                self.operators.push(binding);
            }
            return found;
        }
        if token.starts_with(|c: char| c.is_ascii_digit()) {
            return self.node("number", start, &token, vec![]);
        }
        if token == "TRUE" {
            return self.node("bool", start, &token, vec![]);
        }
        let mut found = self.node("name", start, &token, vec![]);
        match id(&token) {
            Some(id) => self.labels.push((found.start, found.end, id)),
            None if token.starts_with('D') => {
                self.devices.push((found.start, found.end, token.clone()));
            }
            None => {}
        }
        if self.eat("(") {
            let mut children = vec![found];
            while !self.eat(")") {
                children.push(self.expression(0));
                self.eat(",");
            }
            let found = self.node("call", start, "", children);
            self.calls.push(called(&found));
            return found;
        }
        if self.eat("[") {
            let index = self.expression(0);
            self.need("]");
            found = self.node("index", start, "", vec![found, index]);
        }
        found
    }

    fn expression(&mut self, level: usize) -> StNode {
        const LEVELS: [&[&str]; 5] = [
            &["OR"],
            &["AND"],
            &["=", "<>", "<", "<=", ">", ">="],
            &["+", "-"],
            &["*", "/", "MOD"],
        ];
        let Some(signs) = LEVELS.get(level) else {
            return self.atom();
        };
        let start = self.at;
        let mut left = self.expression(level + 1);
        while signs.contains(&self.peek()) {
            let sign = self.take();
            let right = self.expression(level + 1);
            left = self.node("binary", start, &sign, vec![left, right]);
            if !matches!(sign.as_str(), "AND" | "OR") {
                self.operators.push(operator(&left));
            }
        }
        left
    }

    fn block(&mut self) -> StNode {
        let start = self.at;
        let mut nodes = vec![];
        while !matches!(
            self.peek(),
            "" | "ELSIF" | "ELSE" | "END_IF" | "END_FOR" | "END_WHILE" | "UNTIL"
        ) {
            nodes.push(self.statement());
        }
        self.node("block", start, "", nodes)
    }

    fn statement(&mut self) -> StNode {
        let start = self.at;
        if self.eat("RETURN") {
            self.need(";");
            return self.node("return", start, "", vec![]);
        }
        if self.eat("EXIT") {
            self.need(";");
            return self.node("exit", start, "", vec![]);
        }
        if self.eat("WHILE") {
            let condition = self.expression(0);
            self.need("DO");
            let block = self.block();
            self.need("END_WHILE");
            self.need(";");
            return self.node("while", start, "", vec![condition, block]);
        }
        if self.eat("REPEAT") {
            let block = self.block();
            self.need("UNTIL");
            let until = self.expression(0);
            self.need("END_REPEAT");
            self.need(";");
            return self.node("repeat", start, "", vec![block, until]);
        }
        if self.eat("FOR") {
            let variable = self.atom();
            self.need(":=");
            let mut children = vec![variable, self.expression(0)];
            self.need("TO");
            children.push(self.expression(0));
            let by = self.at;
            children.push(if self.eat("BY") {
                let step = self.expression(0);
                self.node("for_step", by, "BY", vec![step])
            } else {
                // The reader puts the step that nobody wrote into a node as well.
                let step = self.node("implicit_step", by, "1", vec![]);
                self.node("for_step", by, "", vec![step])
            });
            self.need("DO");
            children.push(self.block());
            self.need("END_FOR");
            self.need(";");
            return self.node("for", start, "", children);
        }
        if self.eat("IF") {
            let mut branches = vec![];
            for kind in std::iter::once("if_branch").chain(std::iter::repeat("elsif_branch")) {
                let condition = self.expression(0);
                self.need("THEN");
                let block = self.block();
                branches.push(self.node(kind, start, "", vec![condition, block]));
                if !self.eat("ELSIF") {
                    break;
                }
            }
            if self.eat("ELSE") {
                let block = self.block();
                branches.push(self.node("else_branch", start, "", vec![block]));
            }
            self.need("END_IF");
            self.need(";");
            return self.node("if", start, "", branches);
        }
        let target = self.atom();
        if target.kind == "call" {
            self.need(";");
            return self.node("call_statement", start, "", vec![target]);
        }
        self.need(":=");
        let value = self.expression(0);
        self.need(";");
        self.node("assign", start, ":=", vec![target, value])
    }
}

/// One ladder rung and one ST block, with `BUF` and the labels declared.
fn project(rung: &str, text: &str) -> TrialIr {
    let mut ir = program(rung);
    for name in LABELS {
        let shape = if name == "BUF" { vec![(0, 10)] } else { vec![] };
        let kind = if name == "W" { 2 } else { 4 };
        let declared = (Some(kind), shape);
        ir.labels.declarations.insert(id(name).unwrap(), declared);
    }
    let mut source = Source::new(text);
    let statements = source.block().children;
    assert_eq!(source.peek(), "");
    let key: Key = ("st".into(), "_guid/st".into());
    let body = json!({
        "name": "TEXT", "table": "1", "version": "",
        "models": {"operator": "", "control": "", "call": "", "constant": "", "empty": "", "function": ""},
        "statements": [],
        "operators": {
            "status": "", "operators": source.operators, "construct_operations": [], "constructs": [],
            "assignments": [], "control": null
        },
        "calls": {"status": "", "calls": source.calls, "implicit_frames": [], "temporaries": null, "implicit_calls": []},
        "labels": source.labels, "members": [], "devices": source.devices,
        "shapes": {}, "lines": [0],
    });
    let mut body: StBody = serde_json::from_value(body).unwrap();
    body.statements = statements;
    ir.plan.sheets.push(Sheet {
        program_position: 1,
        program_name: Some("MAIN".into()),
        block_position: 1,
        block_name: Some("TEXT".into()),
        key: key.clone(),
        language: "ST".into(),
    });
    let body = Some(body);
    ir.st = Some(vec![StSheet {
        key,
        body,
        stop: None,
    }]);
    ir
}

/// Category, lowest and highest index and the causes of each finding.
fn found(rung: &str, text: &str) -> Vec<String> {
    let ir = project(rung, text);
    let report = check(&ir, &Labels::new(), &Comments(DeviceComments::default()));
    let findings = report["findings"].as_array().unwrap().iter();
    findings
        .map(|finding| {
            let sources = finding["sources"].as_array().unwrap().iter();
            let sources: Vec<_> = sources
                .map(|source| {
                    let text = |key: &str| source[key].as_str().unwrap();
                    format!("{} {}", text("kind"), text("name"))
                })
                .collect();
            let (low, high) = (&finding["index"][0], &finding["index"][1]);
            let category = finding["category"].as_str().unwrap();
            format!("{category} {low}..{high} {}", sources.join(", "))
        })
        .collect()
}

/// `X` gets the value of `D0`, which no circuit writes.
fn text(text: &str) -> Vec<String> {
    found("LD SM400, MOV D9 D8", &format!("X := D0; {text}"))
}

const NOTHING: [&str; 0] = [];

#[test]
fn index_range_reports_a_value_from_outside() {
    assert_eq!(
        text("R := BUF[X];"),
        ["outside_value -32768..32767 outside D0"]
    );
    // As in a delay line that is read `X` places back.
    assert_eq!(
        text("R := BUF[X - 1];"),
        ["outside_value -32768..32767 outside D0"]
    );
    assert_eq!(
        text("BUF[X] := 1;"),
        ["outside_value -32768..32767 outside D0"]
    );
    // The last turn of the loop comes from outside.
    assert_eq!(
        text("IF X > 0 THEN FOR I := 0 TO X - 1 DO R := BUF[I]; END_FOR; END_IF;"),
        ["outside_value 0..32766 outside D0"]
    );
}

#[test]
fn index_range_accepts_a_limited_value() {
    for safe in [
        "R := BUF[LIMIT(0, X, 9)];",
        "R := BUF[MIN(MAX(X, 0), 9)];",
        "IF X >= 0 AND X <= 9 THEN R := BUF[X]; END_IF;",
        "IF X < 0 OR X > 9 THEN R := 0; ELSE R := BUF[X]; END_IF;",
        "IF NOT (X < 1) AND 10 >= X THEN R := BUF[X - 1]; END_IF;",
        "IF X < 0 THEN X := 0; ELSIF X > 9 THEN X := 9; END_IF; R := BUF[X];",
        "IF X < 0 OR X > 9 THEN RETURN; END_IF; R := BUF[X];",
        "IF X > 0 THEN R := BUF[X MOD 10]; END_IF;",
        "FOR I := 9 TO 1 BY -1 DO BUF[I] := BUF[I - 1]; END_FOR;",
        "FOR I := 0 TO LIMIT(0, X, 9) DO R := BUF[I]; END_FOR;",
        "R := BUF[3];",
    ] {
        assert_eq!(text(safe), NOTHING, "{safe}");
    }
}

#[test]
fn index_range_sees_what_a_limit_leaves_open() {
    // Only one side is limited.
    assert_eq!(
        text("IF X <= 9 THEN R := BUF[X]; END_IF;"),
        ["outside_value -32768..9 outside D0"]
    );
    assert_eq!(
        text("R := BUF[LIMIT(0, X, 10)];"),
        ["computed_value 0..10 "]
    );
    // The remainder of a negative value is negative.
    assert_eq!(
        text("R := BUF[X MOD 10];"),
        ["outside_value -9..9 outside D0"]
    );
    // The limit no longer holds after another value is stored.
    assert_eq!(
        text("IF X >= 0 AND X <= 9 THEN X := X + 1; R := BUF[X]; END_IF;"),
        ["computed_value 1..10 "]
    );
    // After the loop the counter is one past its end.
    assert_eq!(
        text("FOR I := 0 TO 9 DO R := BUF[I]; END_FOR; R := BUF[I];"),
        ["computed_value 0..10 "]
    );
}

#[test]
fn index_range_follows_a_value_through_the_ladder() {
    assert_eq!(
        found("LD M0, MOV D0 D1, LD SM400, MOV D1 D2", "R := BUF[D2];"),
        ["outside_value -32768..32767 outside D0"]
    );
    // Constants on every way, and a comparison in front of the only other one.
    assert_eq!(found("LD M0, MOV K3 D1", "R := BUF[D1];"), NOTHING);
    let limited = "LD>= D0 K0, AND<= D0 K9, MOV D0 D1";
    assert_eq!(found(limited, "R := BUF[D1];"), NOTHING);
    let either = "LD>= D0 K0, OR<= D0 K9, MOV D0 D1";
    assert_eq!(
        found(either, "R := BUF[D1];"),
        ["outside_value -32768..32767 outside D0"]
    );
}

#[test]
fn index_range_does_not_trust_what_it_cannot_follow() {
    // A block transfer reaches the device.
    assert_eq!(
        found("LD M0, MOV K3 D1, BMOV D100 D0 K5", "R := BUF[D1];"),
        ["untracked_value -32768..32767 untracked D1"]
    );
    // So does the coil of one of its bits.
    assert_eq!(
        found("LD M0, MOV K3 D1, OUT D1.0", "R := BUF[D1];"),
        ["untracked_value -32768..32767 untracked D1"]
    );
    // A counter without an end.
    assert_eq!(
        found("LD M0, MOV D9 D8", "N := N + 1; R := BUF[N];"),
        ["untracked_value -32768..32767 growing _lid/1/3"]
    );
    // An unlimited counter is no problem while its index is limited.
    assert_eq!(
        found(
            "LD M0, MOV D9 D8",
            "N := N + 1; IF N > 9 THEN N := 0; END_IF;"
        ),
        NOTHING
    );
}

#[test]
fn index_range_prints_the_place_and_the_signal() {
    let ir = project("LD SM400, MOV D9 D8", "R := BUF[D0 - 1];");
    let mut comments = DeviceComments::default();
    comments.devices.insert(("D".into(), 0), "delay".into());
    let report = check(&ir, &Labels::new(), &Comments(comments));
    let shown = render(&report);
    assert!(shown.contains("変数の添字 1 か所を調べ"), "{shown}");
    assert!(
        shown.contains("MAIN／TEXT 1行目: _lid/1/1[0〜9] の添字が -32768〜32767 になりうる"),
        "{shown}"
    );
    assert!(
        shown.contains(
            "D0（書く回路なし。画面・他局・入力ユニットなど）「delay」 ← MAIN／TEXT 1行目"
        ),
        "{shown}"
    );
}

#[test]
fn index_range_keeps_the_ways_out_of_a_loop() {
    let outside = ["outside_value -32768..32767 outside D0"];
    let guarded = "WHILE X < 0 OR X > 9 DO EXIT; END_WHILE; R := BUF[X];";
    assert_eq!(text(guarded), outside);
    let repeated = "REPEAT IF Y = 1 THEN EXIT; END_IF; R := 0; UNTIL X >= 0 AND X <= 9 END_REPEAT; R := BUF[X];";
    assert_eq!(text(repeated), outside);
    // The statement after a loop that is always left by its `EXIT`.
    assert_eq!(
        text("N := 20; WHILE N > 9 DO EXIT; END_WHILE; R := BUF[N];"),
        ["computed_value 20..20 "]
    );
    // An `EXIT` leaves the inner loop only.
    let inner =
        "WHILE X < 0 OR X > 9 DO FOR I := 0 TO 3 DO EXIT; END_FOR; X := 0; END_WHILE; R := BUF[X];";
    assert_eq!(text(inner), NOTHING);
    // What holds at the `EXIT` as well as after the loop still counts.
    assert_eq!(
        text("X := 3; WHILE Y > 0 DO EXIT; END_WHILE; R := BUF[X];"),
        NOTHING
    );
}

#[test]
fn index_range_drops_a_comparison_when_its_operand_changes() {
    let limited = "LD>= D0 K0, AND<= D0 K9";
    let rung = format!("{limited}, MOV D10 D0, MOV D0 D1");
    assert_eq!(found(&rung, "R := BUF[D1];").len(), 1);
    // The same through a saved branch, and for the other operand.
    let rung = format!("{limited}, MPS, MOV D10 D0, MPP, MOV D0 D1");
    assert_eq!(found(&rung, "R := BUF[D1];").len(), 1);
    let rung = "LD>= D0 K0, AND<= D0 D5, MOV K500 D5, MOV D0 D1; LD M0, MOV K9 D5";
    assert_eq!(found(rung, "R := BUF[D1];").len(), 1);
    // A write that is not followed changes it too.
    let rung = format!("{limited}, BMOV D100 D0 K5, MOV D0 D1");
    assert_eq!(found(&rung, "R := BUF[D1];").len(), 1);
    // Another place does not matter.
    let rung = format!("{limited}, MOV D10 D20, MOV D0 D1");
    assert_eq!(found(&rung, "R := BUF[D1];"), NOTHING);
}

#[test]
fn index_range_knows_how_far_a_write_reaches() {
    let untracked = ["untracked_value -32768..32767 untracked D1"];
    for rung in [
        "LD M0, MOV K3 D1, DATERD D0",
        "LD M0, MOV K3 D1, BMOV D100 D0 D50",
        "LD M0, MOV K3 D1, FMOV D100 D0 D50",
        "LD M0, MOV K3 D1, FROM K0 K0 D0 K4",
    ] {
        assert_eq!(found(rung, "R := BUF[D1];"), untracked, "{rung}");
    }
    assert_eq!(
        found("LD M0, MOV K3 D6, DATERD D0", "R := BUF[D6];"),
        ["untracked_value -32768..32767 untracked D6"]
    );
    // Behind the last word that is written.
    for rung in [
        "LD M0, MOV K3 D7, DATERD D0",
        "LD M0, MOV K3 D7, BMOV D100 D0 K7",
        "LD M0, MOV K3 D7, BMOV D7 D100 D50",
    ] {
        assert_eq!(found(rung, "R := BUF[D7];"), NOTHING, "{rung}");
    }
    // The same instructions in ST.
    let still = "LD M0, MOV K3 D1";
    for call in ["DATERD(D0);", "BMOV(D100, 5, D0);", "BMOV(D100, D50, D0);"] {
        let text = format!("{call} R := BUF[D1];");
        assert_eq!(found(still, &text), untracked, "{call}");
    }
    assert_eq!(found(still, "BMOV(D100, 1, D0); R := BUF[D1];"), NOTHING);
}

/// `I` is assigned to `D0`, as a label with a device is.
fn aliased(text: &str) -> usize {
    let mut ir = project("LD M0, MOV D9 D8", text);
    let device = ("D".to_owned(), 0);
    ir.label_device_aliases.insert(id("I").unwrap(), device);
    let report = check(&ir, &Labels::new(), &Comments(DeviceComments::default()));
    report["findings"].as_array().unwrap().len()
}

#[test]
fn index_range_knows_a_device_by_all_its_names() {
    assert_eq!(aliased("D0 := 3; I := 20; R := BUF[D0];"), 1);
    assert_eq!(aliased("I := 3; D0 := 20; R := BUF[I];"), 1);
    assert_eq!(aliased("D0 := 3; D1 := 20; R := BUF[D0];"), 0);
    // In a loop the later write counts for the next turn.
    let turns = "D0 := 3; WHILE X > 0 DO R := BUF[D0]; I := 20; END_WHILE;";
    assert_eq!(aliased(turns), 1);
    assert_eq!(aliased("D0 := 3; DATERD(I); R := BUF[D0];"), 1);
    // The counter of a loop, in the loop and after it.
    let turns = "D0 := 3; FOR I := 0 TO 20 DO R := BUF[D0]; END_FOR;";
    assert_eq!(aliased(turns), 1);
    let after = "D0 := 3; FOR I := 0 TO 20 DO R := 0; END_FOR; R := BUF[D0];";
    assert_eq!(aliased(after), 1);
    // One bit of the word.
    assert_eq!(aliased("D0 := 3; D0.4 := 1; R := BUF[I];"), 1);
}

#[test]
fn index_range_reads_the_end_of_a_for_in_every_turn() {
    assert_eq!(
        text("N := 9; FOR I := 0 TO N DO N := 20; R := BUF[I]; END_FOR;"),
        ["computed_value 0..20 "]
    );
    assert_eq!(
        text("N := 9; FOR I := 0 TO N DO Y := 20; R := BUF[I]; END_FOR;"),
        NOTHING
    );
    // The body moves the counter.
    let moved = "FOR I := 0 TO 9 DO R := BUF[I]; IF Y = 1 THEN I := -5; END_IF; END_FOR;";
    assert_eq!(text(moved).len(), 1);
    let last = "FOR I := 0 TO 5 DO I := 20; END_FOR; R := BUF[I];";
    assert_eq!(text(last).len(), 1);
}

/// `TABLE` has `count` words from `D0`; one of them is written, and `D<at>`
/// that another circuit sets to 3 is the index.
fn beside_an_array(count: i64, at: u32) -> usize {
    let text = format!("TABLE[Y] := 50; R := BUF[D{at}];");
    let mut ir = project(&format!("LD M0, MOV K3 D{at}"), &text);
    let table = id("TABLE").unwrap();
    let declared = (Some(4), vec![(0, count)]);
    ir.labels.declarations.insert(table.clone(), declared);
    ir.label_device_aliases.insert(table, ("D".to_owned(), 0));
    let report = check(&ir, &Labels::new(), &Comments(DeviceComments::default()));
    let findings = report["findings"].as_array().unwrap().iter();
    // `TABLE[Y]` itself is listed as well: nothing writes `Y`.
    findings
        .filter(|finding| finding["array"].as_str() == Some("_lid/1/1"))
        .count()
}

#[test]
fn index_range_finds_an_array_that_starts_far_before_a_device() {
    for count in [64, 65, 100, 5000] {
        let end = u32::try_from(count).unwrap();
        assert_eq!(beside_an_array(count, end - 1), 1, "{count}");
        assert_eq!(beside_an_array(count, end), 0, "{count}");
    }
    assert_eq!(beside_an_array(100, 90), 1);
}

#[test]
fn index_range_turns_a_for_as_the_engine_does() {
    // The counter starts again from the other end of its type.
    for wrapped in [
        "FOR I := 9 TO 9 BY 32767 DO R := BUF[I]; END_FOR;",
        "FOR I := 0 TO 9 BY 32760 DO R := BUF[I]; END_FOR;",
    ] {
        assert_eq!(text(wrapped).len(), 1, "{wrapped}");
    }
    // Large steps that still fit.
    for safe in [
        "FOR I := 0 TO 9 BY 32758 DO R := BUF[I]; END_FOR;",
        "FOR I := 0 TO 0 BY -32768 DO R := BUF[I]; END_FOR;",
        "FOR I := 9 TO 0 BY -32768 DO R := BUF[I]; END_FOR;",
    ] {
        assert_eq!(text(safe), NOTHING, "{safe}");
    }
    // Without a step the body runs while the start is not below the end.
    let outside = ["outside_value -32768..32767 outside D0"];
    let still = "FOR I := 0 TO 0 BY 0 DO R := BUF[X]; EXIT; END_FOR;";
    assert_eq!(text(still), outside);
    let above = "FOR I := 5 TO 0 BY 0 DO R := BUF[X]; EXIT; END_FOR;";
    assert_eq!(text(above), outside);
    let never = "FOR I := 0 TO 5 BY 0 DO R := BUF[X]; EXIT; END_FOR;";
    assert_eq!(text(never), NOTHING);
    // A step that is zero or more can do both.
    let either = "FOR I := 0 TO 0 BY LIMIT(0, X, 1) DO R := BUF[Y]; EXIT; END_FOR;";
    assert_eq!(text(either).len(), 1);
}

#[test]
fn index_range_keeps_every_step_of_a_calculation_in_its_type() {
    for wrapped in [
        "X := 32767; Y := (X + 1) / 32767; R := BUF[Y];",
        "X := 32767; Y := ADD(X, 1) / 32767; R := BUF[Y];",
        "X := 200; Y := X * X / 10000; R := BUF[Y];",
        "X := 32767; IF X + 1 > 0 THEN R := 0; ELSE R := BUF[X]; END_IF;",
    ] {
        assert_eq!(text(wrapped).len(), 1, "{wrapped}");
    }
    let fits = "X := 32766; Y := (X + 1) / 32767; R := BUF[Y];";
    assert_eq!(text(fits), NOTHING);
}

#[test]
fn index_range_keeps_the_target_of_a_call_that_is_not_enabled() {
    let kept = ["computed_value 3..20 "];
    for call in ["X := MOVE_E(M0, D50, 3);", "MOV(M0, 3, X);"] {
        let source = format!("X := 20; {call} R := BUF[X];");
        assert_eq!(found("LD M0, MOV D9 D8", &source), kept, "{call}");
    }
    for call in ["X := MOVE_E(TRUE, D50, 3);", "MOV(TRUE, 3, X);"] {
        let source = format!("X := 20; {call} R := BUF[X];");
        assert_eq!(found("LD M0, MOV D9 D8", &source), NOTHING, "{call}");
    }
    // In the middle of an expression nothing says what the result is.
    let inside = "X := 1 + MOVE_E(M0, D50, 3); R := BUF[X];";
    assert_eq!(found("LD M0, MOV D9 D8", inside).len(), 1);
}

#[test]
fn index_range_turns_every_bit_of_a_word() {
    let turned = "X := 0; I := WORD_TO_INT(NOT X); R := BUF[I];";
    assert_eq!(text(turned).len(), 1);
    let limited = "X := 0; W := 10; I := (NOT X) MOD W; R := BUF[I];";
    assert_eq!(text(limited), NOTHING);
}

#[test]
fn index_range_sees_what_a_call_in_an_expression_writes() {
    for written in [
        "X := 3; IF SWAP(TRUE, X) THEN R := BUF[X]; END_IF;",
        "X := 3; IF SWAP(TRUE, X) THEN R := 0; ELSE R := BUF[X]; END_IF;",
        "X := 3; IF SWAP(TRUE, X) THEN R := 0; END_IF; R := BUF[X];",
        "X := 3; IF N > 0 THEN R := 0; ELSIF SWAP(TRUE, X) THEN R := BUF[X]; END_IF;",
        "X := 3; IF X >= 0 AND X < 10 AND SWAP(TRUE, X) THEN R := BUF[X]; END_IF;",
        "X := 3; Y := SWAP(TRUE, X); R := BUF[X];",
        "X := 3; MOV(SWAP(TRUE, X), 1, Y); R := BUF[X];",
        "X := 3; WHILE SWAP(TRUE, X) DO R := BUF[X]; END_WHILE;",
        "X := 3; REPEAT R := 0; UNTIL SWAP(TRUE, X) END_REPEAT; R := BUF[X];",
        "X := 3; FOR I := 0 TO SWAP(TRUE, X) DO R := BUF[X]; END_FOR;",
        "FOR I := 0 TO 9 BY SWAP(TRUE, I) DO R := BUF[I]; END_FOR;",
    ] {
        assert!(!text(written).is_empty(), "{written}");
    }
    // What a call only reads stays known.
    for read in [
        "X := 3; IF MAX(X, 0) > 0 THEN R := BUF[X]; END_IF;",
        "X := D50; IF X >= 0 AND X < 10 AND MAX(X, 0) > 0 THEN R := BUF[X]; END_IF;",
        "X := 3; IF SWAP(TRUE, Y) THEN R := BUF[X]; END_IF;",
    ] {
        assert_eq!(text(read), NOTHING, "{read}");
    }
}

#[test]
fn index_range_takes_eno_for_a_bit() {
    // ENO is off when the call did not run, whatever the result is.
    let source = "Y := MOVE_E(M0, X, 1); R := BUF[9 + X];";
    assert_eq!(found("LD M0, MOV D9 D8", source).len(), 1);
    let source = "Y := MOVE_E(M0, X, 5); R := BUF[8 + X];";
    assert_eq!(found("LD M0, MOV D9 D8", source), NOTHING);
}

/// `R := BUF[TABLE]` with the `DINT` label `TABLE` at D2.
fn double_at_d2(rung: &str) -> usize {
    let mut ir = project(rung, "R := BUF[TABLE];");
    let table = id("TABLE").unwrap();
    let declared = (Some(5), vec![]);
    ir.labels.declarations.insert(table.clone(), declared);
    ir.label_device_aliases.insert(table, ("D".to_owned(), 2));
    let report = check(&ir, &Labels::new(), &Comments(DeviceComments::default()));
    report["findings"].as_array().unwrap().len()
}

#[test]
fn index_range_compares_as_wide_as_it_reads() {
    // The comparisons say nothing about D1.
    let words = "LD>= D0 K0, AND<= D0 K9, DMOV D0 D2";
    assert_eq!(double_at_d2(words), 1);
    assert_eq!(double_at_d2("LD M0, DMOV K9 D2"), 0);
    let word = "LD>= D0 K0, AND<= D0 K9, MOV D0 D2";
    assert_eq!(found(word, "R := BUF[D2];"), NOTHING);
}

#[test]
fn index_range_keeps_the_sign_of_a_comparison_and_a_calculation() {
    // D0 = -1 is 65535 next to a WORD.
    let compared = "W := 5; IF D0 >= W AND D0 < 10 THEN R := BUF[D0]; END_IF;";
    assert_eq!(text(compared).len(), 1);
    let divided = "W := 10000; Y := D0 / W; R := BUF[Y + 4];";
    assert_eq!(text(divided).len(), 1);
    let signed = "N := 5; IF D0 >= N AND D0 < 10 THEN R := BUF[D0]; END_IF;";
    assert_eq!(text(signed), NOTHING);
    let signed = "Y := D0 / 10000; R := BUF[Y + 4];";
    assert_eq!(text(signed), NOTHING);
}

#[test]
fn index_range_follows_the_st_of_a_real_project() {
    let checked = |name: &str| {
        let path = format!("{}/../../samples/{name}", env!("CARGO_MANIFEST_DIR"));
        let options = gx3sim_reader::Options::default();
        let (_, ir) = gx3sim_reader::convert(path.as_ref(), &options).unwrap();
        let report = check(&ir, &Labels::new(), &Comments(DeviceComments::default()));
        let findings = report["findings"].as_array().unwrap().iter();
        let place = |at: &serde_json::Value| format!("{} {}", at["block"], at["place"]);
        let places: Vec<_> = findings.map(|found| place(&found["at"])).collect();
        (report["checked"].as_i64().unwrap(), places)
    };
    // Loops without a `BY`, whose ends are the ends of the arrays.
    // `D210Z0 := ...` in the loop does not move the label that counts.
    let (found, places) = checked("iec-index-register.gx3");
    assert_eq!((found, places), (3, vec![r#""Z_LOOP" "9行目""#.to_owned()]));
    // `INT_TO_DINT(Pos)` only reads the counter.
    let (_, places) = checked("st-nested-index.gx3");
    let set = places.iter().filter(|place| place.contains("NEST_SET"));
    assert_eq!(set.count(), 0);
    assert_eq!(checked("st-case-label.gx3"), (11, vec![]));
    assert_eq!(checked("st-for-range.gx3"), (3, vec![]));
}

#[test]
fn index_range_rounds_a_real_as_the_engine_does() {
    let real = |value: f64| Range {
        real: true,
        ..Range::point(value)
    };
    // 16777227 has no REAL of its own.
    let far = real(16_777_218.0);
    let sum = far.plus(&real(9.0)).stored("Ar32");
    let found = sum.minus(&far).stored("Ar32").stored("A16s");
    assert_eq!((found.lo, found.hi), (10.0, 10.0));
    let long = far.plus(&real(9.0)).stored("Ar64").minus(&far);
    assert_eq!((long.lo, long.hi), (9.0, 9.0));
    // A whole number that becomes a REAL, and one that is too large for it.
    let whole = Range::point(16_777_217.0).stored("Ar32");
    assert_eq!((whole.lo, whole.hi), (16_777_216.0, 16_777_216.0));
    assert_eq!(real(1e300).stored("Ar32").hi, f64::INFINITY);
}

#[test]
fn index_range_does_not_know_what_an_index_register_chooses() {
    // Z0 = 2 reads D212, wherever else D210Z0 was written.
    let read = "D210Z0 := 3; D212 := 20; Z0 := 2; R := BUF[D210Z0];";
    assert_eq!(text(read).len(), 1);
    // The device that is written is not known, but it can be the first one.
    let written = "D210 := 3; D210Z0 := 20; R := BUF[D210];";
    assert_eq!(text(written).len(), 1);
    // Right after the write it is the same device.
    assert_eq!(text("D210Z0 := 3; R := BUF[D210Z0];"), NOTHING);
}

#[test]
fn index_range_follows_what_only_a_comparison_reads() {
    // D10 can also be D20, which nothing limits.
    let limits = "LD M0, MOV K9 D10; LD M1, MOV D20 D10";
    let rungs = format!("{limits}; LD>= D0 K0, AND<= D0 D10, MOV D0 D1");
    assert_eq!(found(&rungs, "R := BUF[D1];").len(), 1);
    // The same limit one circuit further away.
    let limits = "LD M0, MOV K9 D10; LD M1, MOV D11 D10; LD M2, MOV D20 D11";
    let rungs = format!("{limits}; LD>= D0 K0, AND<= D0 D10, MOV D0 D1");
    assert_eq!(found(&rungs, "R := BUF[D1];").len(), 1);
    let rungs = "LD M0, MOV K9 D10; LD M1, MOV K5 D10; LD>= D0 K0, AND<= D0 D10, MOV D0 D1";
    assert_eq!(found(rungs, "R := BUF[D1];"), NOTHING);
}
