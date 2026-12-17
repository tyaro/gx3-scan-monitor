//! A circuit as lines that read like formulas: conditions in front, calls
//! with their arguments, and no temporary values that only join instructions.
use super::inline_st;
use crate::cause_table::{is_indirect, span};
use crate::comment_check::uses::{access, bit_of, size, Access, Step};
use crate::unit_compare::{operand_text, Labels};
use gx3sim_ir::{fbd::InlineAction, TrialIr};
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
    /// ST written in the place of this instruction.
    pub st: Option<&'a InlineAction>,
}

/// What other circuits can see: a device, or a global label without one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Signal {
    Device(String, u32, Option<u8>),
    Label(String),
    /// A variable of one program or body: its label table and name.
    Local(String, String),
}

#[derive(Clone, Debug)]
pub(crate) struct Touch {
    /// Instruction and operand in the circuit. A value or a condition that is
    /// used twice brings the same touch to both lines.
    pub at: (usize, usize),
    pub signal: Signal,
    /// Devices one operand covers, from the one in `signal`.
    pub count: u32,
    pub access: Access,
    /// An index chosen while running decides whether it is this one.
    pub maybe: bool,
    /// The label that stands for the device in the circuit.
    pub label: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Line {
    pub text: String,
    /// The branch of an ST that the line is in; the text does not say it.
    pub within: String,
    pub touches: Vec<Touch>,
    /// Called functions and function blocks.
    pub calls: Vec<String>,
}

/// Adds what is not there yet.
fn merge(into: &mut Vec<Touch>, more: &[Touch]) {
    for touch in more {
        if into.iter().all(|known| known.at != touch.at) {
            into.push(touch.clone());
        }
    }
}

/// The text of a value that is not printed yet, and what was read for it.
#[derive(Clone, Debug, Default)]
struct Held {
    text: String,
    touches: Vec<Touch>,
}

/// A condition as text; `None` is always ON.
#[derive(Clone, Debug, Default)]
struct Cond {
    text: Option<String>,
    /// How loosely it binds: 0 one signal, 1 AND, 2 OR.
    loose: u8,
    /// What the condition reads. It goes to every line under the condition.
    touches: Vec<Touch>,
}

impl Cond {
    fn one(text: String, touches: Vec<Touch>) -> Self {
        Self {
            text: Some(text),
            loose: 0,
            touches,
        }
    }

    /// The condition as a value for a later instruction.
    fn held(&self, loose: u8) -> Held {
        Held {
            text: self.inside(loose),
            touches: self.touches.clone(),
        }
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
        let mut touches = self.touches.clone();
        merge(&mut touches, &other.touches);
        let (text, loose) = match (&self.text, &other.text) {
            (None, _) if loose == 1 => (other.text, other.loose),
            (_, None) if loose == 1 => (self.text, self.loose),
            (None, _) | (_, None) => (None, 0),
            _ => {
                let mark = if loose == 1 { " & " } else { " | " };
                let text = format!("{}{mark}{}", self.inside(loose), other.inside(loose));
                (Some(text), loose)
            }
        };
        Self {
            text,
            loose,
            touches,
        }
    }
}

/// Longest value that is written into the place of a temporary.
const INLINE: usize = 70;

pub(crate) struct Reader<'a> {
    ir: &'a TrialIr,
    pub names: &'a Labels,
    /// Label tables whose rows are the arguments and results of a function.
    frames: BTreeSet<&'a str>,
    instances: BTreeMap<&'a str, &'a str>,
}

/// State of one circuit while its instructions are read in order.
#[derive(Default)]
struct Flow {
    stack: Vec<Cond>,
    branches: Vec<Cond>,
    /// Values of temporaries and of the rows of a function's table.
    held: BTreeMap<String, Held>,
    /// Arguments collected for the next call: (key, parameter, value).
    arguments: Vec<(String, String, Held)>,
    /// Function blocks called later in the circuit, with the last place.
    ahead: BTreeMap<String, usize>,
    at: usize,
    /// Calls written into the line that is not printed yet.
    calls: Vec<String>,
    /// Table of the function whose enable input was set last.
    enabled: Option<String>,
    /// Operands of this instruction that cover more devices than they name.
    wide: BTreeMap<usize, String>,
    /// What no line shows yet.
    unseen: Vec<Touch>,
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

    pub fn signal(&self, operand: &str, code: &str, items: Option<u32>) -> Option<(Signal, u32)> {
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

    /// The text of the `nth` operand of the instruction being read.
    fn value(&self, flow: &Flow, nth: usize, operand: &str) -> String {
        match (flow.held.get(operand), flow.wide.get(&nth)) {
            (Some(held), _) => held.text.clone(),
            (None, Some(range)) => range.clone(),
            (None, None) => operand_text(operand, self.names),
        }
    }

    fn values(&self, flow: &Flow, item: &Item) -> Vec<String> {
        let operands = item.operands.iter().enumerate();
        operands
            .map(|(nth, operand)| self.value(flow, nth, operand))
            .collect()
    }

    /// `D0` of a 32-bit instruction as `D0〜D1`: a formula has no mnemonic
    /// that tells the width. Labels and digit-specified bits tell it already.
    pub fn range(&self, operand: &str, signal: &Signal, count: u32) -> Option<String> {
        if count < 2 {
            return None;
        }
        let text = operand_text(operand, self.names);
        if text == super::Book::spelled(signal) {
            return Some(super::ranged(signal, count));
        }
        (is_indirect(operand) && !operand.contains("_lid/"))
            .then(|| format!("{text}（{count} 点）"))
    }

    fn contact(&self, flow: &mut Flow, item: &Item, used: Vec<Touch>) {
        let cond = match item.operation {
            "A" | "B" if item.operands.len() == 1 => {
                let name = self.value(flow, 0, item.operands[0]);
                if name == "SM400" && item.operation == "A" && item.condition == "a" {
                    Cond::default()
                } else {
                    let mark = match item.condition {
                        "p" => "↑",
                        "f" => "↓",
                        _ => "",
                    };
                    let closed = if item.operation == "B" { "!" } else { "" };
                    // `!` in front of a call's text needs no brackets.
                    Cond::one(format!("{closed}{mark}{name}"), used)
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
                let values = self.values(flow, item);
                let text = if sign.is_empty() || values.len() != 2 {
                    format!("{operation}({})", values.join(", "))
                } else {
                    format!("({} {sign} {})", values[0], values[1])
                };
                Cond::one(text, used)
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
                // After an output this starts the next circuit, or a block that
                // `ANB` joins to the condition still in force: keep that one.
                flow.stack.push(cond);
            }
        }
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
                    *last = Cond::one(text, std::mem::take(&mut last.touches));
                }
            }
            "ME" => {
                if let Some(last) = flow.stack.last_mut() {
                    let mark = if item.condition == "f" { "↓" } else { "↑" };
                    let text = format!("{mark}({})", last.inside(2));
                    *last = Cond::one(text, std::mem::take(&mut last.touches));
                }
            }
            _ => return false,
        }
        true
    }

    fn statement(&self, flow: &Flow, item: &Item) -> String {
        let v = self.values(flow, item);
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

    /// Prints a line with what it reads and writes, its condition included.
    fn push(&self, flow: &mut Flow, text: String, guard: Option<Cond>, mut touches: Vec<Touch>) {
        let guard = guard.unwrap_or_default();
        merge(&mut touches, &guard.touches);
        flow.unseen
            .retain(|touch| touches.iter().all(|shown| shown.at != touch.at));
        let guard = guard.text;
        let text = match guard.filter(|guard| guard != "常時ON") {
            Some(guard) => format!("{text}  ⟵ {guard}"),
            None => text,
        };
        flow.lines.push(Line {
            text,
            within: String::new(),
            touches,
            calls: std::mem::take(&mut flow.calls),
        });
    }

    fn output(&self, flow: &mut Flow, item: &Item, own: &str, mut used: Vec<Touch>) {
        let mut guard = flow.stack.last().cloned();
        // `INCP` says that it is a pulse; a formula or an FBD step does not.
        let marked =
            item.written.ends_with('P') && self.statement(flow, item).starts_with(item.written);
        if item.condition == "p" && !marked {
            let on = guard.unwrap_or_default();
            let text = format!("↑({})", on.inside(2));
            guard = Some(Cond::one(text, on.touches));
        }
        let operands = &item.operands;
        match (item.operation, operands.as_slice()) {
            // A function's enable input and its copy are its condition.
            ("OUT", [to]) if self.carried(to, own) => {
                let mut value = guard.unwrap_or_default().held(2);
                merge(&mut value.touches, &used);
                if let Some((table, "-2")) = label(to) {
                    flow.enabled = Some(table.to_owned());
                }
                flow.held.insert((*to).to_owned(), value);
                return;
            }
            ("MOV" | "CML", [from, to]) if self.carried(to, own) => {
                let mut text = self.value(flow, 0, from);
                if item.operation == "CML" {
                    text = format!("NOT {text}");
                }
                merge(&mut used, &guard.unwrap_or_default().touches);
                let value = Held {
                    text,
                    touches: used,
                };
                if to.starts_with("tl{") {
                    flow.held.insert((*to).to_owned(), value);
                } else {
                    let name = operand_text(to, self.names);
                    flow.arguments.push(((*to).to_owned(), name, value));
                }
                return;
            }
            ("MOV", [from, to]) => {
                // `SET()` and the copy of its result are one instruction.
                let held = self.value(flow, 0, from);
                if let Some(line) = flow.lines.last_mut() {
                    for name in ["SET", "RST", "OUT", "FF"] {
                        let result = format!("t{}", flow.numbered);
                        let call = format!("{result} := {name}()");
                        if held == format!("{result}.d") && line.text.starts_with(&call) {
                            let to = operand_text(to, self.names);
                            line.text = format!("{name} {to}{}", &line.text[call.len()..]);
                            merge(&mut used, &guard.unwrap_or_default().touches);
                            flow.unseen
                                .retain(|touch| used.iter().all(|shown| shown.at != touch.at));
                            merge(&mut line.touches, &used);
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
                        let text = self.value(flow, 0, from);
                        merge(&mut used, &guard.unwrap_or_default().touches);
                        let value = Held {
                            text,
                            touches: used,
                        };
                        flow.arguments.push((plain(base).to_owned(), name, value));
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
                    arguments.push(format!("{parameter}:={}", value.text));
                    merge(&mut used, &value.touches);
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
                // What an always ON condition read stays with the call.
                let mut guard = guard.filter(|guard| {
                    if guard.text.is_none() {
                        merge(&mut used, &guard.touches);
                    }
                    guard.text.is_some()
                });
                if let Some(table) = &table {
                    if let Some(on) = flow.held.remove(&format!("_lid/{table}/-2")) {
                        if on.text == "常時ON" {
                            merge(&mut used, &on.touches);
                        } else {
                            guard = Some(Cond::one(on.text, on.touches));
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
                    let line = format!("{result} := {text}");
                    self.push(flow, line, guard.clone(), std::mem::take(&mut used));
                    text = result;
                } else if let Some(guard) = &guard {
                    merge(&mut used, &guard.touches);
                }
                if let Some(table) = table {
                    let prefix = format!("_lid/{table}/");
                    for key in self.names.keys().filter(|key| key.starts_with(&prefix)) {
                        let mut touches = used.clone();
                        let text = match key[prefix.len()..].parse::<i64>() {
                            Ok(-1) => text.clone(),
                            Ok(-2) => continue,
                            Ok(-3) => {
                                let on = guard.clone().unwrap_or_default().held(0);
                                touches = on.touches;
                                on.text
                            }
                            _ if pulse => text.clone(),
                            _ => format!("{text}.{}", operand_text(key, self.names)),
                        };
                        flow.held.insert(key.clone(), Held { text, touches });
                    }
                    // Without a declared result row, still name the result.
                    let result = flow.held.entry(format!("{prefix}-1"));
                    result.or_insert(Held {
                        text,
                        touches: used,
                    });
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
                let mut given = Vec::new();
                for (_, parameter, value) in mine {
                    given.push(format!("{parameter}:={}", value.text));
                    merge(&mut used, &value.touches);
                }
                let text = format!("{name}<{kind}>({})", given.join(", "));
                flow.calls.push(kind.to_owned());
                self.push(flow, text, guard, used);
                return;
            }
            ("END", []) => return,
            _ => {}
        }
        let text = self.statement(flow, item);
        // Other instructions that only fill a temporary keep their own line.
        self.push(flow, text, guard, used);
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
            if let Some(action) = item.st {
                match action.decode_body() {
                    Ok(body) => flow.lines.extend(inline_st::read(self, &body, at)),
                    Err(_) => {
                        let note = "（埋め込みの ST を読めません）".to_owned();
                        self.push(&mut flow, note, None, Vec::new());
                    }
                }
                continue;
            }
            let step = Step {
                site: 0,
                place: &item.place,
                operation: item.operation,
                operands: item.operands.clone(),
                types: item.types.clone(),
            };
            let roles = access(item.operation, item.operands.len());
            let mut used = Vec::new();
            flow.wide.clear();
            for (nth, (operand, role)) in item.operands.iter().zip(roles).enumerate() {
                let (code, items) = size(&step, nth);
                if role != Access::Write {
                    if let Some(held) = flow.held.get(*operand) {
                        merge(&mut used, &held.touches);
                    }
                }
                if self.carried(operand, own) {
                    continue;
                }
                if let Some((signal, count)) = self.signal(operand, code, items) {
                    if let Some(range) = self.range(operand, &signal, count) {
                        flow.wide.insert(nth, range);
                    }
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
                        let touch = Touch {
                            at: (at, nth),
                            signal,
                            count,
                            access,
                            maybe: false,
                            label,
                        };
                        flow.unseen.push(touch.clone());
                        used.push(touch);
                    }
                }
            }
            if item.contact {
                self.contact(&mut flow, item, used);
            } else if !Self::logic(&mut flow, item) {
                self.output(&mut flow, item, own, used);
            }
        }
        // Values that nothing took, so that nothing is left out silently.
        for (_, name, value) in std::mem::take(&mut flow.arguments) {
            let text = format!("{name} := {}（呼出しなし）", value.text);
            self.push(&mut flow, text, None, value.touches);
        }
        if !flow.unseen.is_empty() || !flow.calls.is_empty() {
            // The result of the last calls is not used; say what they read.
            let unseen = std::mem::take(&mut flow.unseen);
            let mut left = flow.calls.clone();
            for touch in &unseen {
                let name = super::Book::spelled(&touch.signal);
                if !left.contains(&name) {
                    left.push(name);
                }
            }
            let left = left.join("、");
            let note = format!("（結果を使わない呼出し、または途中で終わる回路: {left}）");
            self.push(&mut flow, note, None, unseen);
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
                    types: rest
                        .split(' ')
                        .map(|name| if name.starts_with('D') { "A16" } else { "Abl" })
                        .collect(),
                    st: None,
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
