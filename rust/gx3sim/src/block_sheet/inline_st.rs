//! ST written inside an FBD: its statements as lines, with what they use.
use super::listing::{Line, Reader, Signal, Touch};
use crate::comment_check::uses::Access;
use crate::unit_compare::operand_text;
use gx3sim_ir::st::{StBody, StNode};
use std::collections::BTreeMap;

type Place = (i64, i64);

/// Elements of an array that an index can mean.
#[derive(Clone, Copy)]
enum Part {
    /// This one: how far from the first, and its index as written.
    One(i64, i64),
    /// Any of so many.
    Any(i64),
}

/// One body while it is read. Names are found by their place in the source.
struct St<'r, 'a> {
    reader: &'r Reader<'a>,
    body: &'r StBody,
    bound: BTreeMap<Place, &'r str>,
    /// Type of the value at a place, as the saved instructions have it.
    types: BTreeMap<Place, String>,
    /// Instruction that holds the body, and the operands used so far.
    site: usize,
    used: usize,
    lines: Vec<Line>,
}

/// What one line uses, until it is printed.
#[derive(Default)]
struct Used {
    touches: Vec<Touch>,
    calls: Vec<String>,
}

fn place(node: &StNode) -> Place {
    (node.start, node.end)
}

/// Types of the values in the tree that the saved operators tell.
fn types(
    node: &StNode,
    operators: &BTreeMap<Place, &[String]>,
    found: &mut BTreeMap<Place, String>,
) {
    if matches!(node.kind.as_str(), "binary" | "unary") {
        if let Some(codes) = operators.get(&place(node)) {
            for (child, code) in node.children.iter().zip(codes.iter()) {
                found.entry(place(child)).or_insert_with(|| code.clone());
            }
        }
    }
    node.children
        .iter()
        .for_each(|child| types(child, operators, found));
}

/// Target and value of every assignment in the tree.
fn assigned(node: &StNode, saved: &BTreeMap<i64, &[String]>, found: &mut BTreeMap<Place, String>) {
    if let ("assign", [target, value]) = (node.kind.as_str(), node.children.as_slice()) {
        if let Some([first, .., last]) = saved.get(&target.start) {
            found.insert(place(target), last.clone());
            let first = || first.clone();
            found.entry(place(value)).or_insert_with(first);
        }
    }
    node.children
        .iter()
        .for_each(|child| assigned(child, saved, found));
}

impl St<'_, '_> {
    /// Text of the node. What it names is added to `used`.
    fn text(&mut self, node: &StNode, access: Access, used: &mut Used) -> String {
        let children = node.children.as_slice();
        if let Some(operand) = self.bound.get(&place(node)).copied() {
            // Only an index inside the name is a value of its own.
            self.indexes(node, used);
            let code = self.types.get(&place(node)).cloned();
            return self.touch(operand, code.as_deref(), None, access, used);
        }
        match (node.kind.as_str(), children) {
            ("index", [base, index]) => {
                let shape = self.bound.get(&place(base)).and_then(|operand| {
                    let (_, shape) = self.body.shapes.get(*operand)?;
                    Some((*operand, shape.as_slice()))
                });
                let Some((operand, shape)) = shape else {
                    let base = match self.bound.get(&place(base)).copied() {
                        // Nothing tells how many elements there are.
                        Some(array) => self.touch(array, None, Some(Part::Any(1)), access, used),
                        None => self.text(base, access, used),
                    };
                    return format!("{base}[{}]", self.text(index, Access::Read, used));
                };
                let code = self.types.get(&place(node)).cloned();
                let at = match shape {
                    [(first, count)] => index.value.parse::<i64>().ok().and_then(|raw| {
                        let at = raw
                            .checked_sub(*first)
                            .filter(|at| (0..*count).contains(at))?;
                        (index.kind == "number").then_some(Part::One(at, raw))
                    }),
                    _ => None,
                };
                let all = shape.iter().map(|(_, count)| *count).product::<i64>();
                let part = at.unwrap_or(Part::Any(all));
                let base = self.touch(operand, code.as_deref(), Some(part), access, used);
                format!("{base}[{}]", self.text(index, Access::Read, used))
            }
            ("member", [base]) => {
                format!("{}.{}", self.text(base, access, used), node.value)
            }
            ("case_range", [low, high]) => {
                let low = self.text(low, access, used);
                format!("{low}..{}", self.text(high, access, used))
            }
            ("paren", [inner]) => {
                // The saved type belongs to the parentheses.
                if let Some(code) = self.types.get(&place(node)).cloned() {
                    self.types.entry(place(inner)).or_insert(code);
                }
                format!("({})", self.text(inner, access, used))
            }
            ("unary", [value]) => {
                let gap = if node.value == "-" { "" } else { " " };
                format!("{}{gap}{}", node.value, self.text(value, access, used))
            }
            ("binary", [left, right]) => {
                let left = self.text(left, access, used);
                format!("{left} {} {}", node.value, self.text(right, access, used))
            }
            ("call", [name, arguments @ ..]) => self.call(node, name, arguments, used),
            ("hex_word", []) => format!("16#{}", node.value),
            ("wide_string", []) => format!("\"{}\"", node.value),
            (_, []) => node.value.clone(),
            // A kind that this reader does not know: name all that it uses.
            (kind, children) => {
                let inner: Vec<_> = children
                    .iter()
                    .map(|child| self.text(child, Access::Either, used))
                    .collect();
                format!("{kind}({})", inner.join(", "))
            }
        }
    }

    fn indexes(&mut self, node: &StNode, used: &mut Used) {
        if let ("index", [base, indexes @ ..]) = (node.kind.as_str(), node.children.as_slice()) {
            self.indexes(base, used);
            for index in indexes {
                self.text(index, Access::Read, used);
            }
        } else {
            node.children
                .iter()
                .for_each(|child| self.indexes(child, used));
        }
    }

    fn touch(
        &mut self,
        operand: &str,
        code: Option<&str>,
        part: Option<Part>,
        access: Access,
        used: &mut Used,
    ) -> String {
        // A device says its own width; a label needs the instruction.
        let code = code.unwrap_or(match operand {
            text if [":vt=r}", ":vt=d}", ":vt=ud}"]
                .iter()
                .any(|v| text.contains(v)) =>
            {
                "A32"
            }
            text if text.contains(":vt=lr}") => "Ar64",
            _ => "",
        });
        self.used += 1;
        let at = (self.site, self.used);
        let text = operand_text(operand, self.reader.names);
        let Some((mut signal, mut count)) = self.reader.signal(operand, code, Some(1)) else {
            return text;
        };
        match &mut signal {
            Signal::Device(_, number, None) => match part {
                Some(Part::One(at, _)) => {
                    let step = u32::try_from(at).unwrap_or(0).saturating_mul(count);
                    *number = number.saturating_add(step);
                }
                Some(Part::Any(all)) => {
                    count = count.saturating_mul(u32::try_from(all).unwrap_or(1));
                }
                None => {}
            },
            // The same name as an FBD gives to the element.
            Signal::Label(name) | Signal::Local(_, name) => {
                if let Some(Part::One(_, raw)) = part {
                    *name += &format!("[#{raw}]");
                }
            }
            Signal::Device(..) => {}
        }
        let shown = self.reader.range(operand, &signal, count);
        let label = matches!(signal, Signal::Device(..)) && operand.contains("_lid/");
        used.touches.push(Touch {
            at,
            signal,
            count,
            access,
            maybe: matches!(part, Some(Part::Any(_))),
            label: label.then(|| text.clone()),
        });
        shown.unwrap_or(text)
    }

    fn call(
        &mut self,
        node: &StNode,
        name: &StNode,
        arguments: &[StNode],
        used: &mut Used,
    ) -> String {
        let body = self.body;
        let saved = body.calls.iter().flat_map(|calls| &calls.calls);
        let call = saved
            .into_iter()
            .find(|call| (call.start, call.end) == place(node));
        let mut texts = Vec::new();
        for (at, argument) in arguments.iter().enumerate() {
            let port = call.and_then(|call| call.arguments.iter().find(|p| p.index == at as i64));
            let (sign, access) = match port.map(|port| port.direction.as_str()) {
                Some("output") => (" => ", Access::Write),
                Some("input") => (":=", Access::Read),
                _ => (":=", Access::Either),
            };
            let value = match argument.children.as_slice() {
                [value] if argument.kind.ends_with("argument") => value,
                _ => argument,
            };
            if let Some(code) = port.and_then(|port| port.move_types.first()) {
                let known = self.types.entry(place(value));
                known.or_insert_with(|| code.clone());
            }
            let value = self.text(value, access, used);
            texts.push(match port.filter(|port| !port.formal_name.is_empty()) {
                Some(port) => format!("{}{sign}{value}", port.formal_name),
                None => value,
            });
        }
        let (kind, shown) = match call {
            Some(call) if !call.fb_type.is_empty() => {
                let shown = format!("{}<{}>", name.value, call.fb_type);
                (call.fb_type.clone(), shown)
            }
            Some(call) => (call.callee.clone(), call.callee.clone()),
            None => (name.value.clone(), name.value.clone()),
        };
        used.calls.push(kind);
        format!("{shown}({})", texts.join(", "))
    }
    fn line(&mut self, depth: usize, text: &str, within: &str, used: Used) {
        self.lines.push(Line {
            text: format!("{}{text}", "  ".repeat(depth)),
            within: within.to_owned(),
            touches: used.touches,
            calls: used.calls,
        });
    }

    /// `within` names the branch that the statements are in, for a line that
    /// is quoted alone.
    fn statements(&mut self, nodes: &[StNode], depth: usize, within: &str) {
        for node in nodes {
            self.statement(node, depth, within);
        }
    }

    fn block(&mut self, node: &StNode, depth: usize, within: &str, branch: &str) {
        let within = match within {
            "" => branch.to_owned(),
            outer => format!("{outer} > {branch}"),
        };
        if node.kind == "block" {
            self.statements(&node.children, depth + 1, &within);
        } else {
            self.statement(node, depth + 1, &within);
        }
    }

    fn statement(&mut self, node: &StNode, depth: usize, within: &str) {
        let mut used = Used::default();
        match (node.kind.as_str(), node.children.as_slice()) {
            ("empty", []) => {}
            ("assign", [target, value]) => {
                let value = self.text(value, Access::Read, &mut used);
                let target = self.text(target, Access::Write, &mut used);
                self.line(depth, &format!("{target} := {value}"), within, used);
            }
            ("call_statement", [call]) => {
                let call = self.text(call, Access::Read, &mut used);
                self.line(depth, &call, within, used);
            }
            ("if", branches) => {
                let mut passed = Vec::new();
                for branch in branches {
                    let mut used = Used::default();
                    let (head, block) = match (branch.kind.as_str(), branch.children.as_slice()) {
                        ("if_branch", [on, block]) => {
                            let on = self.text(on, Access::Read, &mut used);
                            (format!("IF {on}"), block)
                        }
                        ("elsif_branch", [on, block]) => {
                            let on = self.text(on, Access::Read, &mut used);
                            (format!("ELSIF {on}"), block)
                        }
                        ("else_branch", [block]) => ("ELSE".to_owned(), block),
                        _ => {
                            self.unknown(branch, depth, within);
                            continue;
                        }
                    };
                    let then = if head == "ELSE" { "" } else { " THEN" };
                    self.line(depth, &format!("{head}{then}"), within, used);
                    // A later branch also needs the earlier ones to be off.
                    let before = passed.join("、");
                    let branch = match passed.is_empty() {
                        true => head.clone(),
                        false => format!("{head}（{before} が不成立）"),
                    };
                    self.block(block, depth, within, &branch);
                    passed.push(head);
                }
                self.line(depth, "END_IF", within, Used::default());
            }
            ("case", [selector, branches @ ..]) => {
                let selector = self.text(selector, Access::Read, &mut used);
                self.line(depth, &format!("CASE {selector} OF"), within, used);
                for branch in branches {
                    let (head, block) = match (branch.kind.as_str(), branch.children.as_slice()) {
                        ("case_branch", [labels, block]) => {
                            let values = labels.children.iter();
                            let mut none = Used::default();
                            let values: Vec<_> = values
                                .map(|value| self.text(value, Access::Read, &mut none))
                                .collect();
                            (values.join(", "), block)
                        }
                        ("else_branch", [block]) => ("ELSE".to_owned(), block),
                        _ => {
                            self.unknown(branch, depth + 1, within);
                            continue;
                        }
                    };
                    let mark = if head == "ELSE" { "" } else { ":" };
                    self.line(depth + 1, &format!("{head}{mark}"), within, Used::default());
                    let branch = format!("CASE {selector} が {head}");
                    self.block(block, depth + 1, within, &branch);
                }
                self.line(depth, "END_CASE", within, Used::default());
            }
            ("for", [variable, first, last, step, block]) => {
                let first = self.text(first, Access::Read, &mut used);
                let last = self.text(last, Access::Read, &mut used);
                let variable = self.text(variable, Access::Either, &mut used);
                let mut head = format!("FOR {variable} := {first} TO {last}");
                if let Some(by) = step.children.iter().find(|by| by.kind != "implicit_step") {
                    head += &format!(" BY {}", self.text(by, Access::Read, &mut used));
                }
                self.line(depth, &format!("{head} DO"), within, used);
                self.block(block, depth, within, &head);
                self.line(depth, "END_FOR", within, Used::default());
            }
            ("while", [on, block]) => {
                let on = self.text(on, Access::Read, &mut used);
                self.line(depth, &format!("WHILE {on} DO"), within, used);
                self.block(block, depth, within, &format!("WHILE {on}"));
                self.line(depth, "END_WHILE", within, Used::default());
            }
            ("repeat", [block, until]) => {
                self.line(depth, "REPEAT", within, Used::default());
                self.block(block, depth, within, "REPEAT");
                let until = self.text(until, Access::Read, &mut used);
                self.line(depth, &format!("UNTIL {until} END_REPEAT"), within, used);
            }
            ("exit" | "return", []) => {
                self.line(depth, &node.kind.to_uppercase(), within, used);
            }
            _ => self.unknown(node, depth, within),
        }
    }

    /// A statement that this reader does not know: what it names may be read
    /// or written.
    fn unknown(&mut self, node: &StNode, depth: usize, within: &str) {
        let mut used = Used::default();
        let text = self.text(node, Access::Either, &mut used);
        self.line(depth, &format!("（未対応の文）{text}"), within, used);
    }
}

/// The lines of a body that instruction `site` of an FBD holds.
pub(super) fn read(reader: &Reader, body: &StBody, site: usize) -> Vec<Line> {
    let names = body.labels.iter().chain(&body.members).chain(&body.devices);
    let bound = names.map(|(start, end, operand)| ((*start, *end), operand.as_str()));
    let operators = body.operators.operators.iter();
    let operators = operators
        .map(|saved| ((saved.start, saved.end), saved.operand_types.as_slice()))
        .collect();
    let saved = body.operators.assignments.iter();
    let saved = saved
        .map(|saved| (saved.start, saved.operand_types.as_slice()))
        .collect();
    let mut found = BTreeMap::new();
    for node in &body.statements {
        types(node, &operators, &mut found);
        assigned(node, &saved, &mut found);
    }
    let mut st = St {
        reader,
        body,
        bound: bound.collect(),
        types: found,
        site,
        used: 0,
        lines: Vec::new(),
    };
    let title = format!("（埋め込みの ST: {}）", body.name);
    st.line(0, &title, "", Used::default());
    st.statements(&body.statements, 1, "");
    st.lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cause_table::tests::program;
    use crate::unit_compare::Labels;
    use gx3sim_reader::SymbolName;
    use serde_json::{json, Value};

    /// A node at a place of its own.
    fn node(kind: &str, at: i64, value: &str, children: &[Value]) -> Value {
        json!({"kind": kind, "start": at, "end": at + 1, "value": value, "children": children})
    }

    fn name(at: i64) -> Value {
        node("name", at, "?", &[])
    }

    fn assign(at: i64, target: Value, value: Value) -> Value {
        node("assign", at, ":=", &[target, value])
    }

    /// Lines with what they read and write.
    fn lines(statements: Value, change: impl Fn(&mut Value)) -> Vec<(String, String, String)> {
        let mut body = json!({
            "name": "STB", "table": "1", "version": "st-fb-bodies-provisional-1",
            "models": {
                "operator": "st-operators-provisional-1", "control": "st-control-provisional-1",
                "call": "st-calls-provisional-1", "constant": "st-constants-provisional-1",
                "empty": "st-empty-provisional-1", "function": "st-user-functions-provisional-1"
            },
            "statements": statements,
            "operators": {"status": "bound", "operators": [], "construct_operations": [],
                "constructs": [], "assignments": [], "control": null},
            "calls": null, "members": [], "shapes": {},
            "labels": [[1, 2, "_lid/1/1"], [2, 3, "_lid/1/2"], [3, 4, "_lid/1/3"]],
            "devices": [[10, 11, "M10"], [11, 12, "d{s=D:a=20:vt=r}"], [12, 13, "D30"]]
        });
        change(&mut body);
        let body: StBody = serde_json::from_value(body).unwrap();
        let mut ir = program("LD X0, OUT Y0");
        ir.label_device_aliases
            .insert("_lid/1/3".into(), ("D".into(), 100));
        let names: Labels = [("_lid/1/1", "a"), ("_lid/1/2", "b"), ("_lid/1/3", "list")]
            .map(|(id, name)| {
                let name = name.to_owned();
                (id.to_owned(), SymbolName { name, local: true })
            })
            .into();
        let lines = read(&Reader::new(&ir, &names), &body, 0);
        let uses = |line: &Line, without: Access| {
            let touches = line.touches.iter().filter(|t| t.access != without);
            let names = touches.map(|t| {
                let mark = if t.maybe { "?" } else { "" };
                super::super::ranged(&t.signal, t.count) + mark
            });
            names.collect::<Vec<_>>().join(" ")
        };
        lines
            .iter()
            .skip(1)
            .map(|line| {
                (
                    super::super::quoted(line),
                    uses(line, Access::Write),
                    uses(line, Access::Read),
                )
            })
            .collect()
    }

    fn line(text: &str, reads: &str, writes: &str) -> (String, String, String) {
        (text.into(), reads.into(), writes.into())
    }

    #[test]
    fn sheets_inline_st_reads_conditions_and_writes_targets() {
        let on = node("binary", 50, "<>", &[name(1), node("number", 51, "0", &[])]);
        let sum = node("binary", 60, "+", &[name(11), name(1)]);
        let yes = node("block", 70, "", &[assign(71, name(2), sum)]);
        let other = node("block", 72, "", &[assign(73, name(12), name(2))]);
        let no = node("block", 74, "", &[assign(75, name(2), name(1))]);
        let branches = [
            node("if_branch", 80, "", &[on, yes]),
            node("elsif_branch", 81, "", &[name(10), other]),
            node("else_branch", 82, "", &[no]),
        ];
        assert_eq!(
            lines(json!([node("if", 90, "", &branches)]), |_| {}),
            [
                line("IF a <> 0 THEN", "a", ""),
                line("b := D20〜D21 + a  ⟵ IF a <> 0", "D20〜D21 a", "b"),
                line("ELSIF M10 THEN", "M10", ""),
                line("D30 := b  ⟵ ELSIF M10（IF a <> 0 が不成立）", "b", "D30"),
                line("ELSE", "", ""),
                line("b := a  ⟵ ELSE（IF a <> 0、ELSIF M10 が不成立）", "a", "b"),
                line("END_IF", "", ""),
            ]
        );
    }

    #[test]
    fn sheets_inline_st_array_on_devices() {
        let element = |at: i64, index: Value| node("index", at, "", &[name(3), index]);
        let statements = json!([
            assign(60, element(40, node("number", 30, "4", &[])), name(1)),
            assign(61, name(2), element(41, name(12))),
        ]);
        let found = lines(statements, |body| {
            // `list` has two reals from index 3: D100〜D103.
            body["shapes"] = json!({"_lid/1/3": [4, [[3, 2]]]});
            body["operators"]["assignments"] = json!([40, 2].map(|start| json!({
                "start": start, "end": 99, "status": "bound", "reason": "", "position": 1,
                "operation": "MOV", "operand_types": ["Ar32", "Ar32"],
                "source_kind": "label", "condition_load": false
            })));
        });
        assert_eq!(
            found,
            [
                line("list[4] := a", "a", "D102〜D103"),
                line("b := list[D30]", "D100〜D103? D30", "b"),
            ]
        );
    }

    #[test]
    fn sheets_inline_st_parentheses_keep_the_width() {
        let paren = |at: i64, inner: Value| node("paren", at, "", &[inner]);
        let element = node("index", 40, "", &[name(3), node("number", 30, "4", &[])]);
        let sum = node("binary", 50, "+", &[paren(51, element), name(1)]);
        let statements = json!([
            assign(60, name(1), paren(41, paren(42, name(3)))),
            assign(61, name(2), paren(52, sum)),
        ]);
        let found = lines(statements, |body| {
            body["shapes"] = json!({"_lid/1/3": [4, [[3, 2]]]});
            body["operators"]["assignments"] = json!([{
                "start": 1, "end": 99, "status": "bound", "reason": "", "position": 1,
                "operation": "MOV", "operand_types": ["A32s", "A32s"],
                "source_kind": "label", "condition_load": false
            }]);
            body["operators"]["operators"] = json!([{
                "start": 50, "end": 51, "operator": "+", "arity": 2, "status": "bound",
                "reason": "", "position": 2, "operation": "StAddOp",
                "operand_kinds": ["label", "label"], "result": "temporary",
                "operand_types": ["A32s", "A32s", "A32s"]
            }]);
        });
        assert_eq!(
            found,
            [
                line("a := ((list))", "D100〜D101", "a"),
                line("b := ((list[4]) + a)", "D102〜D103 a", "b"),
            ]
        );
    }

    #[test]
    fn sheets_inline_st_array_without_devices() {
        let element = |at: i64, index: Value| node("index", at, "", &[name(2), index]);
        let statements = json!([
            assign(60, element(40, node("number", 30, "4", &[])), name(1)),
            assign(61, element(41, name(12)), name(1)),
        ]);
        let found = |shapes: Value| {
            let set = |body: &mut Value| body["shapes"] = shapes.clone();
            lines(statements.clone(), set)
        };
        assert_eq!(
            found(json!({"_lid/1/2": [4, [[3, 2]]]})),
            [
                line("b[4] := a", "a", "b[#4]"),
                line("b[D30] := a", "a D30", "b?"),
            ]
        );
        // Without the size nothing says that the index is inside.
        assert_eq!(found(json!({}))[0], line("b[4] := a", "a", "b?"));
    }

    /// `b[a, D30]` is saved as one operand, whose indexes are read all the same.
    #[test]
    fn sheets_inline_st_multidimensional_array() {
        let element = node("index", 40, "", &[name(2), name(1), name(12)]);
        let found = lines(json!([assign(60, element, name(11))]), |body| {
            body["members"] = json!([[40, 41,
                "A{a=l{id=_lid/1/2}:i=[l{id=_lid/1/1}:d{s=D:a=30:vt=nn}]}"]]);
        });
        let [(_, reads, writes)] = found.as_slice() else {
            panic!("{found:?}");
        };
        assert_eq!((reads.as_str(), writes.as_str()), ("D20〜D21 a D30", "b[a,D30]"));
    }

    #[test]
    fn sheets_inline_st_loops_cases_and_calls() {
        let one = |at: i64| node("number", at, "1", &[]);
        let block = |at: i64| node("block", at, "", &[assign(at + 1, name(2), name(1))]);
        let step = node("for_step", 33, "", &[node("implicit_step", 34, "1", &[])]);
        let labels = node("case_labels", 42, "", &[one(43), one(44)]);
        let statements = json!([
            node(
                "for",
                30,
                "",
                &[name(1), one(31), name(12), step, block(35)]
            ),
            node(
                "case",
                40,
                "",
                &[name(12), node("case_branch", 41, "", &[labels, block(45)])]
            ),
            node(
                "call_statement",
                50,
                "",
                &[node(
                    "call",
                    51,
                    "",
                    &[
                        node("name", 52, "F", &[]),
                        node("argument", 53, "", &[name(1)]),
                        node("argument", 54, "", &[name(12)]),
                    ]
                )]
            ),
            node("new_kind", 60, "", &[name(1)]),
        ]);
        let port = |at: i64, name: &str, direction: &str| {
            json!({
                "index": at, "kind": "argument", "formal_name_written": "", "start": 0, "end": 0,
                "direction": direction, "formal_row": at, "formal_name": name, "formal_class": "",
                "move_position": 0, "actual_operand": "", "actual_source": [],
                "move_types": ["A16", "A16"]
            })
        };
        let found = lines(statements, |body| {
            body["calls"] = json!({
                "status": "bound", "implicit_frames": [], "temporaries": null,
                "implicit_calls": [], "calls": [{
                    "start": 51, "end": 52, "callee": "F", "status": "bound", "reason": "",
                    "callee_table": "", "frame_start": 0, "funcall_position": 0, "frame_end": 0,
                    "arguments": [port(0, "s", "input"), port(1, "d", "output")],
                    "result_reads": [], "formal_rows": [], "result_uses": [], "result_types": [],
                    "callee_pou": "", "callee_origin": "", "eno_reads": [], "eno_types": []
                }]
            });
        });
        assert_eq!(
            found,
            [
                line("FOR a := 1 TO D30 DO", "D30 a", "a"),
                line("b := a  ⟵ FOR a := 1 TO D30", "a", "b"),
                line("END_FOR", "", ""),
                line("CASE D30 OF", "D30", ""),
                line("1, 1:", "", ""),
                line("b := a  ⟵ CASE D30 が 1, 1", "a", "b"),
                line("END_CASE", "", ""),
                line("F(s:=a, d => D30)", "a", "D30"),
                line("（未対応の文）new_kind(a)", "a", "a"),
            ]
        );
    }
}
