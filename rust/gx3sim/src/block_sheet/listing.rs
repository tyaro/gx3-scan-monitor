//! A circuit as lines that read like formulas: conditions in front, calls
//! with their arguments, and no temporary values that only join instructions.
use crate::cause_table::{is_indirect, span};
use crate::comment_check::uses::{access, bit_of, size, Access, Step};
use crate::unit_compare::{operand_text, Labels};
use gx3sim_ir::TrialIr;
use std::collections::{BTreeMap, BTreeSet};

/// One instruction, from a ladder or from the saved steps of an FBD.
pub(crate) struct Item<'a> {
    pub place: String,
    pub operation: &'a str,
    /// The ladder instruction as entered, such as `D+P`; empty in an FBD.
    pub written: &'a str,
    pub contact: bool,
    pub logic: &'a str,
    pub condition: &'a str,
    pub operands: Vec<&'a str>,
    pub types: Vec<&'a str>,
}

/// What other circuits can see: a device, or a global label without one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Signal {
    Device(String, u32, Option<u8>),
    Label(String),
    /// A variable of one program or body: its label table and name.
    Local(String, String),
}

#[derive(Debug)]
pub(crate) struct Touch {
    pub signal: Signal,
    /// Devices one operand covers, from the one in `signal`.
    pub count: u32,
    pub access: Access,
    /// The label that stands for the device in the circuit.
    pub label: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Line {
    pub text: String,
    pub touches: Vec<Touch>,
    /// Called functions and function blocks.
    pub calls: Vec<String>,
}

/// A condition as text; `None` is always ON.
#[derive(Clone, Debug)]
struct Cond {
    text: Option<String>,
    /// How loosely it binds: 0 one signal, 1 AND, 2 OR.
    loose: u8,
}

impl Cond {
    fn one(text: String) -> Self {
        let text = Some(text);
        Self { text, loose: 0 }
    }

    fn inside(&self, loose: u8) -> String {
        let text = self.text.clone().unwrap_or_else(|| "常時ON".into());
        if self.loose > loose {
            format!("({text})")
        } else {
            text
        }
    }

    fn join(self, other: Self, loose: u8) -> Self {
        if loose == 1 {
            if self.text.is_none() {
                return other;
            }
            if other.text.is_none() {
                return self;
            }
        } else if self.text.is_none() || other.text.is_none() {
            return Self {
                text: None,
                loose: 0,
            };
        }
        let mark = if loose == 1 { " & " } else { " | " };
        let text = format!("{}{mark}{}", self.inside(loose), other.inside(loose));
        Self {
            text: Some(text),
            loose,
        }
    }
}

/// Longest value that is written into the place of a temporary.
const INLINE: usize = 70;

pub(crate) struct Reader<'a> {
    ir: &'a TrialIr,
    names: &'a Labels,
    /// Label tables whose rows are the arguments and results of a function.
    frames: BTreeSet<&'a str>,
    instances: BTreeMap<&'a str, &'a str>,
}

/// State of one circuit while its instructions are read in order.
#[derive(Default)]
struct Flow {
    stack: Vec<Cond>,
    branches: Vec<Cond>,
    after_output: bool,
    /// Values of temporaries and of the rows of a function's table.
    held: BTreeMap<String, String>,
    /// Arguments collected for the next call: (key, parameter, value).
    arguments: Vec<(String, String, String)>,
    /// Function blocks called later in the circuit, with the last place.
    ahead: BTreeMap<String, usize>,
    at: usize,
    /// Calls written into the line that is not printed yet.
    calls: Vec<String>,
    /// Table of the function whose enable input was set last.
    enabled: Option<String>,
    /// What was read for a value that is not printed yet.
    touches: Vec<Touch>,
    numbered: usize,
    lines: Vec<Line>,
}

/// `_lid/12/3` as table and row.
fn label(operand: &str) -> Option<(&str, &str)> {
    operand.strip_prefix("_lid/")?.split_once('/')
}

/// `instance.parameter` of a function block.
fn member(operand: &str) -> Option<(&str, &str)> {
    let body = operand.strip_prefix("I{b=")?.strip_suffix('}')?;
    let (base, member) = body.rsplit_once(":m=")?;
    Some((base, member))
}

fn plain(operand: &str) -> &str {
    let inner = operand.strip_prefix("l{id=");
    inner.and_then(|id| id.strip_suffix('}')).unwrap_or(operand)
}

impl<'a> Reader<'a> {
    pub fn new(ir: &'a TrialIr, names: &'a Labels) -> Self {
        let (mut frames, mut instances) = (BTreeSet::new(), BTreeMap::new());
        if let Some(fbd) = &ir.fbd {
            frames.extend(fbd.table_names.keys().map(String::as_str));
            frames.extend(fbd.functions.values().map(|body| body.table.as_str()));
            frames.extend(fbd.ld_functions.values().map(|body| body.table.as_str()));
            for (id, kind) in &fbd.fb_instances {
                instances.insert(id.as_str(), kind.as_str());
            }
        }
        Self {
            ir,
            names,
            frames,
            instances,
        }
    }

    fn signal(&self, operand: &str, code: &str, items: Option<u32>) -> Option<(Signal, u32)> {
        if let Some(found) = span(self.ir, operand, code, items) {
            let bit = bit_of(&found.name);
            let signal = Signal::Device(found.area, found.start, bit);
            return Some((signal, found.units.unwrap_or(1)));
        }
        let at = operand.find("_lid/")?;
        let end = operand[at..]
            .find(['}', ':', ','])
            .map_or(operand.len(), |e| at + e);
        let root = self.names.get(&operand[at..end])?;
        let frame = label(&operand[at..end]).is_some_and(|(table, _)| self.frames.contains(table));
        if frame {
            return None;
        }
        let name = operand_text(operand, self.names);
        if !root.local {
            return Some((Signal::Label(name), 1));
        }
        // What a function block holds is written by its call.
        let (table, _) = label(&operand[at..end])?;
        (!self.instances.contains_key(&operand[at..end]))
            .then(|| (Signal::Local(table.to_owned(), name), 1))
    }

    /// Whether the operand only carries a value to or from a call. `own` is
    /// the table of the body being read: its rows are its own parameters.
    fn carried(&self, operand: &str, own: &str) -> bool {
        operand.starts_with("tl{")
            || label(operand).is_some_and(|(table, _)| table != own && self.frames.contains(table))
    }

    fn value(&self, flow: &Flow, operand: &str) -> String {
        match flow.held.get(operand) {
            Some(text) => text.clone(),
            None => operand_text(operand, self.names),
        }
    }

    fn contact(&self, flow: &mut Flow, item: &Item) {
        let cond = match item.operation {
            "A" | "B" if item.operands.len() == 1 => {
                let name = self.value(flow, item.operands[0]);
                if name == "SM400" && item.operation == "A" && item.condition == "a" {
                    Cond {
                        text: None,
                        loose: 0,
                    }
                } else {
                    let mark = match item.condition {
                        "p" => "↑",
                        "f" => "↓",
                        _ => "",
                    };
                    let closed = if item.operation == "B" { "!" } else { "" };
                    // `!` in front of a call's text needs no brackets.
                    Cond::one(format!("{closed}{mark}{name}"))
                }
            }
            operation => {
                let sign = match operation {
                    "EQ" => "=",
                    "NE" => "<>",
                    "GT" => ">",
                    "LT" => "<",
                    "GE" => ">=",
                    "LE" => "<=",
                    _ => "",
                };
                let values: Vec<_> = item.operands.iter().map(|o| self.value(flow, o)).collect();
                Cond::one(if sign.is_empty() || values.len() != 2 {
                    format!("{operation}({})", values.join(", "))
                } else {
                    format!("({} {sign} {})", values[0], values[1])
                })
            }
        };
        match item.logic {
            "a" | "o" => {
                let loose = if item.logic == "a" { 1 } else { 2 };
                let joined = match flow.stack.pop() {
                    Some(last) => last.join(cond, loose),
                    None => cond,
                };
                flow.stack.push(joined);
            }
            _ => {
                if flow.after_output && flow.branches.is_empty() {
                    flow.stack.clear();
                }
                flow.stack.push(cond);
            }
        }
        flow.after_output = false;
    }

    /// Instructions that work on the condition itself; `false` for others.
    fn logic(flow: &mut Flow, item: &Item) -> bool {
        match item.operation {
            "ANB" | "ORB" => {
                let loose = if item.operation == "ANB" { 1 } else { 2 };
                if let (Some(two), Some(one)) = (flow.stack.pop(), flow.stack.pop()) {
                    flow.stack.push(one.join(two, loose));
                }
            }
            "MPS" => flow.branches.extend(flow.stack.last().cloned()),
            "MRD" | "MPP" => {
                let saved = if item.operation == "MPP" {
                    flow.branches.pop()
                } else {
                    flow.branches.last().cloned()
                };
                if let Some(saved) = saved {
                    flow.stack = vec![saved];
                }
            }
            "INV" => {
                if let Some(last) = flow.stack.last_mut() {
                    let text = match last.loose {
                        0 => format!("!{}", last.inside(0)),
                        _ => format!("!({})", last.inside(2)),
                    };
                    *last = Cond::one(text);
                }
            }
            "ME" => {
                if let Some(last) = flow.stack.last_mut() {
                    let mark = if item.condition == "f" { "↓" } else { "↑" };
                    *last = Cond::one(format!("{mark}({})", last.inside(2)));
                }
            }
            _ => return false,
        }
        true
    }

    fn statement(&self, flow: &Flow, item: &Item) -> String {
        let v: Vec<_> = item.operands.iter().map(|o| self.value(flow, o)).collect();
        let sign = match item.operation {
            "AddOpe" => "+",
            "SubOpe" => "-",
            "MulOpe" => "*",
            "DivOpe" => "/",
            _ => "",
        };
        match (item.operation, v.as_slice()) {
            ("OUT", [coil]) => format!("OUT {coil}"),
            ("MOV", [from, to]) => format!("{to} := {from}"),
            ("CML", [from, to]) => format!("{to} := NOT {from}"),
            (_, [a, to]) if !sign.is_empty() => format!("{to} := {to} {sign} {a}"),
            (_, [a, b, to]) if !sign.is_empty() => format!("{to} := {a} {sign} {b}"),
            (operation, _) => {
                let name = if item.written.len() > 1 {
                    item.written
                } else {
                    operation
                };
                format!("{name} {}", v.join(", ")).trim_end().to_owned()
            }
        }
    }

    fn push(&self, flow: &mut Flow, text: String, guard: Option<Cond>) {
        let guard = guard.and_then(|guard| guard.text);
        let text = match guard.filter(|guard| guard != "常時ON") {
            Some(guard) => format!("{text}  ⟵ {guard}"),
            None => text,
        };
        flow.lines.push(Line {
            text,
            touches: std::mem::take(&mut flow.touches),
            calls: std::mem::take(&mut flow.calls),
        });
    }

    fn output(&self, flow: &mut Flow, item: &Item, own: &str) {
        let guard = flow.stack.last().cloned();
        let operands = &item.operands;
        match (item.operation, operands.as_slice()) {
            // A function's enable input and its copy are its condition.
            ("OUT", [to]) if self.carried(to, own) => {
                let text = guard.map_or("常時ON".into(), |guard| guard.inside(2));
                if let Some((table, "-2")) = label(to) {
                    flow.enabled = Some(table.to_owned());
                }
                flow.held.insert((*to).to_owned(), text);
                return;
            }
            ("MOV" | "CML", [from, to]) if self.carried(to, own) => {
                let mut text = self.value(flow, from);
                if item.operation == "CML" {
                    text = format!("NOT {text}");
                }
                if to.starts_with("tl{") {
                    flow.held.insert((*to).to_owned(), text);
                } else {
                    let name = operand_text(to, self.names);
                    flow.arguments.push(((*to).to_owned(), name, text));
                }
                return;
            }
            ("MOV", [from, to]) => {
                // `SET()` and the copy of its result are one instruction.
                let held = self.value(flow, from);
                if let Some(line) = flow.lines.last_mut() {
                    for name in ["SET", "RST", "OUT", "FF"] {
                        let result = format!("t{}", flow.numbered);
                        let call = format!("{result} := {name}()");
                        if held == format!("{result}.d") && line.text.starts_with(&call) {
                            let to = operand_text(to, self.names);
                            line.text = format!("{name} {to}{}", &line.text[call.len()..]);
                            line.touches.append(&mut flow.touches);
                            return;
                        }
                    }
                }
                if let Some((base, parameter)) = member(to) {
                    // A value set after the call waits for nothing.
                    if flow
                        .ahead
                        .get(plain(base))
                        .is_some_and(|call| *call > flow.at)
                    {
                        let name = operand_text(parameter, self.names);
                        let text = self.value(flow, from);
                        flow.arguments.push((plain(base).to_owned(), name, text));
                        return;
                    }
                }
            }
            ("FUNCALL", [called]) => {
                let mut arguments = Vec::new();
                let mut table = None;
                // The arguments of the innermost call came last.
                while let Some((key, parameter, value)) = flow.arguments.last().cloned() {
                    let Some((of, _)) = label(&key) else { break };
                    if *table.get_or_insert(of.to_owned()) != of {
                        break;
                    }
                    flow.arguments.pop();
                    arguments.push(format!("{parameter}:={value}"));
                }
                arguments.reverse();
                // Enable names the table when there is no argument.
                let enabled = flow.enabled.take();
                let table = table.or(enabled);
                let mut name = operand_text(called, self.names);
                if name.starts_with("_pouid/") {
                    // A standard function is named by its table only.
                    let known = table
                        .as_ref()
                        .and_then(|table| self.ir.fbd.as_ref()?.table_names.get(table).cloned());
                    name = known.unwrap_or(name);
                }
                let mut guard = guard.filter(|guard| guard.text.is_some());
                if let Some(table) = &table {
                    if let Some(on) = flow.held.remove(&format!("_lid/{table}/-2")) {
                        if on != "常時ON" {
                            guard = Some(Cond::one(on));
                        }
                    }
                }
                let mut text = format!("{name}({})", arguments.join(", "));
                let body = self.ir.fbd.iter().any(|fbd| {
                    fbd.functions.values().any(|f| f.name == name)
                        || fbd.ld_functions.values().any(|f| f.name == name)
                });
                flow.calls.push(name.clone());
                // A pulse is a condition of its own, read where it is used.
                let pulse = matches!(name.as_str(), "PLS" | "PLF") && arguments.is_empty();
                if let (true, Some(on)) = (pulse, &guard) {
                    text = format!("{name}({})", on.inside(2));
                }
                // A project function can do more than return its value.
                if !pulse && (body || guard.is_some() || text.chars().count() > INLINE) {
                    flow.numbered += 1;
                    let result = format!("t{}", flow.numbered);
                    self.push(flow, format!("{result} := {text}"), guard.clone());
                    text = result;
                }
                if let Some(table) = table {
                    let prefix = format!("_lid/{table}/");
                    for key in self.names.keys().filter(|key| key.starts_with(&prefix)) {
                        let text = match key[prefix.len()..].parse::<i64>() {
                            Ok(-1) => text.clone(),
                            Ok(-2) => continue,
                            Ok(-3) => guard.as_ref().map_or("常時ON".into(), |g| g.inside(0)),
                            _ if pulse => text.clone(),
                            _ => format!("{text}.{}", operand_text(key, self.names)),
                        };
                        flow.held.insert(key.clone(), text);
                    }
                    // Without a declared result row, still name the result.
                    flow.held.entry(format!("{prefix}-1")).or_insert(text);
                }
                return;
            }
            ("FBCALL", [called]) => {
                let id = plain(called);
                let name = operand_text(called, self.names);
                let kind = self.instances.get(id).copied().unwrap_or("FB");
                let (mine, rest) = std::mem::take(&mut flow.arguments)
                    .into_iter()
                    .partition::<Vec<_>, _>(|(key, _, _)| key == id);
                flow.arguments = rest;
                let given: Vec<_> = mine.iter().map(|(_, p, v)| format!("{p}:={v}")).collect();
                let text = format!("{name}<{kind}>({})", given.join(", "));
                flow.calls.push(kind.to_owned());
                self.push(flow, text, guard);
                return;
            }
            ("END", []) => return,
            _ => {}
        }
        let text = self.statement(flow, item);
        // Other instructions that only fill a temporary keep their own line.
        self.push(flow, text, guard);
    }

    /// The lines of one circuit. `own` is the label table of its body.
    pub fn read(&self, items: &[Item], own: &str) -> Vec<Line> {
        let mut flow = Flow::default();
        for (at, item) in items.iter().enumerate() {
            if let ("FBCALL", [called]) = (item.operation, item.operands.as_slice()) {
                flow.ahead.insert(plain(called).to_owned(), at);
            }
        }
        for (at, item) in items.iter().enumerate() {
            flow.at = at;
            let step = Step {
                site: 0,
                place: &item.place,
                operation: item.operation,
                operands: item.operands.clone(),
                types: item.types.clone(),
            };
            let roles = access(item.operation, item.operands.len());
            for (at, (operand, role)) in item.operands.iter().zip(roles).enumerate() {
                let (code, items) = size(&step, at);
                if self.carried(operand, own) {
                    continue;
                }
                if let Some((signal, count)) = self.signal(operand, code, items) {
                    if signal != Signal::Device("SM".into(), 400, None) {
                        let access = if is_indirect(operand) {
                            Access::Either
                        } else {
                            role
                        };
                        let label = matches!(signal, Signal::Device(..))
                            .then(|| operand.contains("_lid/"))
                            .filter(|labelled| *labelled)
                            .map(|_| operand_text(operand, self.names));
                        flow.touches.push(Touch {
                            signal,
                            count,
                            access,
                            label,
                        });
                    }
                }
            }
            if item.contact {
                self.contact(&mut flow, item);
            } else if !Self::logic(&mut flow, item) {
                self.output(&mut flow, item, own);
                flow.after_output = true;
            }
        }
        // Values that nothing took, so that nothing is left out silently.
        for (_, name, value) in std::mem::take(&mut flow.arguments) {
            self.push(&mut flow, format!("{name} := {value}（呼出しなし）"), None);
        }
        if !flow.touches.is_empty() || !flow.calls.is_empty() {
            // The result of the last calls is not used; say what they read.
            let calls = flow.calls.join("、");
            let note = format!("（結果を使わない呼出し、または途中で終わる回路: {calls}）");
            self.push(&mut flow, note, None);
        }
        flow.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cause_table::tests::program;
    use gx3sim_reader::SymbolName;

    /// The saved steps of an FBD, as `contact operand` or `operation operands`.
    fn read(steps: &[&str]) -> Vec<(String, Vec<String>)> {
        let ir = program("LD X0, OUT Y0");
        let names = [
            ("_pouid/1", "AND_E"),
            ("_lid/1/1", "IN1"),
            ("_lid/1/2", "IN2"),
            ("_lid/1/-1", "AND_E"),
            ("_lid/1/-2", "EN"),
            ("_lid/1/-3", "ENO"),
            ("_pouid/2", "SET"),
            ("_lid/2/-2", "EN"),
            ("_lid/2/1", "d"),
            ("_pouid/3", "PLS"),
            ("_lid/3/-2", "EN"),
            ("_lid/3/1", "d"),
            ("_lid/9/1", "DELAY_1"),
            ("_lid/8/1", "IN"),
            ("_lid/8/2", "Q"),
        ];
        let names: Labels = names
            .map(|(id, name)| {
                let name = name.to_owned();
                (id.to_owned(), SymbolName { name, local: true })
            })
            .into();
        let reader = Reader {
            ir: &ir,
            names: &names,
            frames: ["1", "2", "3"].into(),
            instances: [("_lid/9/1", "U_DELAY")].into(),
        };
        let items: Vec<_> = steps
            .iter()
            .map(|step| {
                let (operation, rest) = step.split_once(' ').unwrap();
                let contact = operation == "LD";
                Item {
                    place: String::new(),
                    operation: if contact { "A" } else { operation },
                    written: "",
                    contact,
                    logic: if contact { "l" } else { "" },
                    condition: "a",
                    operands: rest.split(' ').collect(),
                    types: vec![if contact { "Abl" } else { "A16" }],
                }
            })
            .collect();
        let lines = reader.read(&items, "").into_iter();
        lines.map(|line| (line.text, line.calls)).collect()
    }

    fn texts(steps: &[&str]) -> Vec<String> {
        read(steps).into_iter().map(|(text, _)| text).collect()
    }

    #[test]
    fn sheets_function_results_go_where_they_are_used() {
        let steps = [
            "LD SM400",
            "MOV M1 _lid/1/1",
            "MOV M2 _lid/1/2",
            "FUNCALL e{id=_pouid/1}",
            "LD SM400",
            "MOV _lid/1/-1 tl{id=_iid/1}",
            "LD SM400",
            "MOV tl{id=_iid/1} M3",
        ];
        let found = read(&steps);
        assert_eq!(found[0].0, "M3 := AND_E(IN1:=M1, IN2:=M2)");
        assert_eq!(found[0].1, ["AND_E"]);
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn sheets_enable_of_a_function_is_its_condition() {
        // The same function twice: each call keeps its own condition.
        let set = |on: &str, to: &str| {
            [
                format!("LD {on}"),
                "OUT _lid/2/-2".to_owned(),
                "FUNCALL e{id=_pouid/2}".to_owned(),
                format!("LD {on}"),
                format!("MOV _lid/2/1 {to}"),
            ]
        };
        let steps = [set("M1", "M3"), set("M2", "M4")].concat();
        let steps: Vec<_> = steps.iter().map(String::as_str).collect();
        assert_eq!(texts(&steps), ["SET M3  ⟵ M1", "SET M4  ⟵ M2"]);
        let pulse = [
            "LD M1",
            "OUT _lid/3/-2",
            "FUNCALL e{id=_pouid/3}",
            "LD SM400",
            "MOV _lid/3/1 tl{id=_iid/1}",
            "LD tl{id=_iid/1}",
            "OUT M5",
        ];
        assert_eq!(texts(&pulse), ["OUT M5  ⟵ PLS(M1)"]);
    }

    #[test]
    fn sheets_function_block_call_takes_its_inputs() {
        let input = "I{b=l{id=_lid/9/1}:m=l{id=_lid/8/1}}";
        let output = "I{b=l{id=_lid/9/1}:m=l{id=_lid/8/2}}";
        let steps = [
            "LD SM400".to_owned(),
            format!("MOV D1 {input}"),
            "FBCALL _lid/9/1".to_owned(),
            format!("MOV {output} D2"),
            format!("MOV D3 {input}"),
        ];
        let steps: Vec<_> = steps.iter().map(String::as_str).collect();
        assert_eq!(
            texts(&steps),
            [
                "DELAY_1<U_DELAY>(IN:=D1)",
                "D2 := DELAY_1.Q",
                "DELAY_1.IN := D3"
            ]
        );
    }
}
