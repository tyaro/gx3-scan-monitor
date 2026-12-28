use super::*;
use crate::cause_table::tests::program;
use gx3sim_ir::st::{StNode, StSheet};
use gx3sim_ir::Sheet;
use gx3sim_reader::device_comments::DeviceComments;

/// `BUF` is `ARRAY [0..9] OF INT`; the other names are `INT` labels.
const LABELS: [&str; 6] = ["BUF", "I", "N", "X", "Y", "R"];

fn id(name: &str) -> Option<String> {
    let at = LABELS.iter().position(|label| *label == name)?;
    Some(format!("_lid/1/{}", at + 1))
}

/// Reads the few forms of ST that the tests use.
struct Source {
    tokens: Vec<String>,
    at: usize,
    labels: Vec<(i64, i64, String)>,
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
            return self.node("unary", start, &token, vec![inner]);
        }
        if token.starts_with(|c: char| c.is_ascii_digit()) {
            return self.node("number", start, &token, vec![]);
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
            return self.node("call", start, "", children);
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
        }
        left
    }

    fn block(&mut self) -> StNode {
        let start = self.at;
        let mut nodes = vec![];
        while !matches!(self.peek(), "" | "ELSIF" | "ELSE" | "END_IF" | "END_FOR") {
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
                self.node("implicit_step", by, "", vec![])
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
        let declared = (Some(4), shape);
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
            "status": "", "operators": [], "construct_operations": [], "constructs": [],
            "assignments": [], "control": null
        },
        "calls": null,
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
        ["outside_value -32769..32766 outside D0"]
    );
    assert_eq!(
        text("BUF[X] := 1;"),
        ["outside_value -32768..32767 outside D0"]
    );
    // The last turn of the loop comes from outside.
    assert_eq!(
        text("FOR I := 0 TO X - 1 DO R := BUF[I]; END_FOR;"),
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
        shown.contains("MAIN／TEXT 1行目: _lid/1/1[0〜9] の添字が -32769〜32766 になりうる"),
        "{shown}"
    );
    assert!(
        shown.contains(
            "D0（書く回路なし。画面・他局・入力ユニットなど）「delay」 ← MAIN／TEXT 1行目"
        ),
        "{shown}"
    );
}
