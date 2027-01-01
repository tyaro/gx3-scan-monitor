//! Ladder instructions and the saved steps of an FBD, one circuit at a time.
use super::value::{library, limits, Cell, Origin, Range};
use super::world::{fixed, plain, width, World};
use crate::cause_table::{written_operands, Count};
use crate::comment_check::uses::{access, Access};
use gx3sim_ir::fbd::{FbdRow, FunctionFrame, MilEntry, MilInstruction};
use gx3sim_ir::Row;
use std::collections::{BTreeMap, BTreeSet};

/// A comparison that holds while the instruction runs.
#[derive(Clone)]
struct Guard {
    left: (String, String),
    operation: String,
    right: (String, String),
}

pub(super) struct Step<'a> {
    pub place: String,
    pub position: usize,
    pub operation: &'a str,
    pub logic: &'a str,
    pub operands: Vec<(&'a str, &'a str)>,
}

#[derive(Default)]
struct Circuit {
    at: usize,
    /// Temporaries, and the rows of library functions during a call.
    passing: BTreeMap<String, Option<Range>>,
    stack: Vec<Vec<Guard>>,
    branches: Vec<Vec<Guard>>,
    loops: Vec<Counter>,
}

/// A place that gets a constant before a loop of an FBD and that one `INC` in
/// the loop moves. Up to the `INC` each turn has a value of its own.
struct Counter {
    cell: Cell,
    from: usize,
    increment: usize,
    first: f64,
    last: f64,
}

/// How many inputs a function has besides the enable input.
fn inputs(frame: &FunctionFrame) -> usize {
    let rows = frame.model.iter().flat_map(|model| &model.inputs);
    rows.filter(|(at, _)| *at > 0).count()
}

fn named(frame: &FunctionFrame) -> Option<&str> {
    frame.model.as_ref().map(|model| model.name.as_str())
}

/// What a place holds, as far as a loop of an FBD needs it.
#[derive(Clone, PartialEq)]
enum Held {
    Constant(f64),
    /// The value of another place at this point, and that value plus one.
    Same(Cell),
    Next(Cell),
}

struct Loop {
    position: usize,
    turns: Option<f64>,
    /// Constants that were set right before the loop, and where.
    starts: BTreeMap<Cell, (f64, usize)>,
    /// Places that the body has written so far.
    written: BTreeSet<Cell>,
}

/// Follows constants and `+ 1` through the steps of one row.
#[derive(Default)]
struct Trace {
    held: BTreeMap<String, Held>,
    /// Conditions that are always on.
    on: BTreeSet<String>,
    sure: bool,
    starts: BTreeMap<Cell, (f64, usize)>,
    loops: Vec<Loop>,
}

impl Trace {
    /// The operand that a `MOV` stores into, with what it gets.
    fn step(
        &mut self,
        world: &World,
        step: &MilInstruction,
        passes: impl Fn(&str) -> bool,
    ) -> Option<(String, Held)> {
        match (step.operation.as_str(), step.operands.as_slice()) {
            ("A", [operand]) => {
                let on = step.condition == "a"
                    && (operand.starts_with("d{s=SM:a=400:") || self.on.contains(operand));
                self.sure = on && (step.logic_type == "l" || (step.logic_type == "a" && self.sure));
                None
            }
            ("OUT", [target]) => {
                if self.sure && passes(target) {
                    self.on.insert(target.clone());
                } else {
                    self.on.remove(target);
                }
                None
            }
            ("FUNCALL", _) => None,
            ("MOV", [source, target]) => {
                let held = match world.constant(source) {
                    Some(value) => Some(Held::Constant(value.lo)),
                    None if passes(source) => self.held.get(source).cloned(),
                    None => Some(Held::Same(world.cell(source, ""))),
                };
                if passes(target) {
                    match held {
                        Some(held) => self.held.insert(target.clone(), held),
                        None => self.held.remove(target),
                    };
                    return None;
                }
                match held {
                    Some(held) => Some((target.clone(), held)),
                    None => {
                        self.forget(world, target);
                        None
                    }
                }
            }
            (_, operands) => {
                self.sure = false;
                for operand in operands.iter().filter(|operand| !passes(operand)) {
                    self.forget(world, operand);
                }
                None
            }
        }
    }

    fn write(&mut self, world: &World, operand: String, held: Held, position: usize) {
        self.forget(world, &operand);
        if let (Held::Constant(value), true) = (held, self.sure) {
            let cell = world.cell(&operand, "");
            self.starts.insert(cell, (value, position));
        }
    }

    /// Something else is in the place from now on.
    fn forget(&mut self, world: &World, operand: &str) {
        let cell = world.cell(operand, "");
        self.starts.remove(&cell);
        for open in &mut self.loops {
            open.written.insert(cell.clone());
        }
    }

    fn call(&mut self, world: &World, frame: &FunctionFrame) {
        let row = |row: i64| format!("_lid/{}/{row}", frame.table);
        let input = |trace: &Self, at: i64| trace.held.get(&row(at)).cloned();
        let result = match named(frame) {
            Some("FOR") => {
                let turns = match input(self, 1) {
                    Some(Held::Constant(turns)) if turns >= 1.0 => Some(turns),
                    _ => None,
                };
                self.loops.push(Loop {
                    position: frame.position,
                    turns,
                    starts: std::mem::take(&mut self.starts),
                    written: BTreeSet::new(),
                });
                None
            }
            Some("NEXT") => {
                self.loops.pop();
                None
            }
            Some("MOV" | "DMOV" | "MOVE" | "MOVE_E") => input(self, 1),
            Some("INC") => {
                let target = frame.targets.first();
                target.map(|(_, operand, _)| Held::Next(world.cell(operand, "")))
            }
            // With more inputs the step is not one.
            Some("ADD" | "ADD_E") if inputs(frame) == 2 => match (input(self, 1), input(self, 2)) {
                (Some(Held::Constant(one)), Some(Held::Same(of)))
                | (Some(Held::Same(of)), Some(Held::Constant(one)))
                    if one == 1.0 =>
                {
                    Some(Held::Next(of))
                }
                _ => None,
            },
            _ => None,
        };
        for (at, _) in frame.model.iter().flat_map(|model| &model.outputs) {
            match &result {
                Some(held) => self.held.insert(row(*at), held.clone()),
                None => self.held.remove(&row(*at)),
            };
        }
    }

    fn counter(
        &self,
        world: &World,
        operand: &str,
        position: usize,
        mut bodies: Vec<usize>,
    ) -> Option<Counter> {
        let cell = world.cell(operand, "");
        let open = self.loops.last()?;
        let (turns, (first, set)) = (open.turns?, *open.starts.get(&cell)?);
        // A body that is called in between can write the place as well.
        bodies.retain(|at| (set..position).contains(at));
        let places = [format!("MIL {set}"), format!("MIL {position}")];
        let alone = bodies.is_empty() || world.written_only_at(operand, &places);
        let known = alone && world.is_clear(operand) && !open.written.contains(&cell);
        known.then_some(Counter {
            cell,
            from: open.position,
            increment: position,
            first,
            last: first + turns - 1.0,
        })
    }
}

/// Limits `value` as `value <operation> other` says it is.
pub(super) fn narrowed(value: &Range, operation: &str, other: &Range) -> Option<Range> {
    match operation {
        "LT" => value.below(other, false),
        "LE" => value.below(other, true),
        "GT" => value.above(other, false),
        "GE" => value.above(other, true),
        "EQ" => value.above(other, true)?.below(other, true),
        "NE" => value.except(other),
        _ => Some(value.clone()),
    }
}

/// The comparison seen from its other side.
pub(super) fn mirrored(operation: &str) -> &str {
    match operation {
        "LT" => "GT",
        "LE" => "GE",
        "GT" => "LT",
        "GE" => "LE",
        same => same,
    }
}

/// The value as an instruction reads it that says whether it has a sign.
fn signed(value: Range, code: &str) -> Range {
    match code {
        "A16s" | "A16u" | "A32s" | "A32u" => value.stored(code),
        _ => value,
    }
}

/// The operands that a step may write, and how many items of each.
fn written(world: &World, step: &Step) -> Vec<(usize, Option<u32>)> {
    let codes: Vec<&str> = step.operands.iter().map(|(_, code)| *code).collect();
    let constant = |at: usize| fixed(&world.constant(step.operands.get(at)?.0)?);
    if let Some(known) = written_operands(step.operation, &codes) {
        let items = |count| match count {
            Count::One => Some(1),
            Count::Operand(at) => constant(at),
            // In words, whatever the type of the operand says.
            Count::Words(words) => Some(words),
        };
        return known
            .into_iter()
            .map(|(at, count)| (at, items(count)))
            .collect();
    }
    let roles = access(step.operation, step.operands.len());
    let roles = roles.into_iter().enumerate();
    roles
        .filter(|(_, role)| *role != Access::Read)
        .map(|(at, role)| (at, (role == Access::Write).then_some(1)))
        .collect()
}

impl Circuit {
    fn passes(&self, world: &World, operand: &str) -> bool {
        operand.starts_with("tl{")
            || operand
                .strip_prefix("_lid/")
                .and_then(|row| row.split_once('/'))
                .is_some_and(|(table, _)| world.shared.contains(table))
    }

    /// Marks the counters of the loops in a row that always start anew.
    fn find_loops(&mut self, world: &World, entries: &[MilEntry], frames: &[FunctionFrame]) {
        if world.learning || !frames.iter().any(|frame| named(frame) == Some("FOR")) {
            return;
        }
        let mut trace = Trace::default();
        for entry in entries {
            if let MilEntry::Instruction(step) = entry {
                let stored = trace.step(world, step, |operand| self.passes(world, operand));
                if let Some((operand, Held::Next(of))) = &stored {
                    if world.cell(operand, "") == *of {
                        let calls = entries.iter().filter_map(|entry| match entry {
                            MilEntry::Instruction(step) if step.operation == "FBCALL" => {
                                Some(step.position)
                            }
                            _ => None,
                        });
                        let bodies = frames.iter().filter(|frame| frame.model.is_none());
                        let bodies = bodies.map(|frame| frame.position).chain(calls).collect();
                        self.loops
                            .extend(trace.counter(world, operand, step.position, bodies));
                    }
                }
                if let Some((operand, held)) = stored {
                    trace.write(world, operand, held, step.position);
                }
            }
            if let Some(frame) = frames
                .iter()
                .find(|frame| frame.position == entry.position())
            {
                trace.call(world, frame);
            }
        }
    }

    fn unguarded(&self, world: &mut World, operand: &str, code: &str) -> Option<Range> {
        if !self.passes(world, operand) {
            let cell = world.cell(operand, "");
            let counter = self.loops.iter().find(|counter| {
                counter.cell == cell && (counter.from..=counter.increment).contains(&self.at)
            });
            return match counter {
                Some(counter) => Some(Range::new(counter.first, counter.last)),
                None => world.load(operand, code),
            };
        }
        match self.passing.get(operand) {
            Some(known) => known.clone(),
            None if world.learning => None,
            None => Some(Range::any(code, Origin::Result("途中の値".into()))),
        }
    }

    /// Whether a comparison of `code` items also holds for a read as `other`.
    /// Two words say nothing about a double word, nor about another sign.
    fn agrees(&self, world: &World, operand: &str, code: &str, other: &str) -> bool {
        // A temporary has one type only.
        let own = if self.passes(world, operand) {
            None
        } else {
            world.code(operand)
        };
        let read = match own {
            Some(own) if other.is_empty() || world.is_label(operand) => own,
            _ => other,
        };
        read.is_empty() || limits(read) == limits(code)
    }

    fn value(&self, world: &mut World, operand: &str, code: &str) -> Option<Range> {
        let mut found = self.unguarded(world, operand, code)?;
        for guard in self.stack.last().into_iter().flatten() {
            let (own, other, operation) = if plain(&guard.left.0) == plain(operand) {
                (&guard.left, &guard.right, guard.operation.as_str())
            } else if plain(&guard.right.0) == plain(operand) {
                (&guard.right, &guard.left, mirrored(&guard.operation))
            } else {
                continue;
            };
            if !self.agrees(world, operand, &own.1, code) {
                continue;
            }
            if let Some(limit) = self.unguarded(world, &other.0, &other.1) {
                let limit = signed(limit, &other.1);
                found = narrowed(&found, operation, &limit).unwrap_or(found);
            }
        }
        Some(signed(found, code))
    }

    fn store(&mut self, world: &mut World, operand: &str, code: &str, range: Option<Range>) {
        if self.passes(world, operand) {
            let range = range.map(|range| range.stored(code));
            self.passing.insert(operand.to_owned(), range);
        } else {
            world.store(operand, code, range);
        }
        self.forget(world, operand, code, Some(1));
    }

    fn blur(&mut self, world: &mut World, operand: &str, code: &str, items: Option<u32>) {
        world.blur(operand, code, items);
        self.forget(world, operand, code, items);
    }

    /// A comparison says nothing about a value that is written after it.
    fn forget(&mut self, world: &World, operand: &str, code: &str, items: Option<u32>) {
        let passing = self.passes(world, operand);
        let changed = |side: &str| {
            plain(side) == plain(operand) || (!passing && world.touches(operand, code, items, side))
        };
        for guards in self.stack.iter_mut().chain(&mut self.branches) {
            guards.retain(|guard| !changed(&guard.left.0) && !changed(&guard.right.0));
        }
    }

    /// Another body ran, which can write everything but the temporaries.
    fn forget_all(&mut self, world: &World) {
        let mut stacks = std::mem::take(&mut self.stack);
        let mut branches = std::mem::take(&mut self.branches);
        for guards in stacks.iter_mut().chain(&mut branches) {
            guards.retain(|guard| {
                [&guard.left.0, &guard.right.0]
                    .into_iter()
                    .all(|side| self.passes(world, side) || world.constant(side).is_some())
            });
        }
        (self.stack, self.branches) = (stacks, branches);
    }

    fn condition(&mut self, step: &Step) -> bool {
        let guard = match (step.operation, step.operands.as_slice()) {
            ("A" | "B", [_]) => vec![],
            ("EQ" | "NE" | "LT" | "LE" | "GT" | "GE", [left, right]) => {
                let owned = |(operand, code): &(&str, &str)| ((*operand).into(), (*code).into());
                vec![Guard {
                    left: owned(left),
                    operation: step.operation.into(),
                    right: owned(right),
                }]
            }
            ("ANB" | "ORB", []) => {
                let (two, one) = (self.stack.pop(), self.stack.pop());
                self.stack.push(match step.operation {
                    "ANB" => [one, two].into_iter().flatten().flatten().collect(),
                    _ => vec![],
                });
                return true;
            }
            ("MPS", []) => {
                self.branches.extend(self.stack.last().cloned());
                return true;
            }
            ("MRD" | "MPP", []) => {
                let saved = if step.operation == "MPP" {
                    self.branches.pop()
                } else {
                    self.branches.last().cloned()
                };
                self.stack.pop();
                self.stack.push(saved.unwrap_or_default());
                return true;
            }
            ("INV" | "ME" | "EGP" | "EGF", []) => {
                self.stack.pop();
                self.stack.push(vec![]);
                return true;
            }
            // A contact that says nothing about a number.
            _ if matches!(step.logic, "l" | "a" | "o") => vec![],
            _ => return false,
        };
        match step.logic {
            "a" => {
                let mut held = self.stack.pop().unwrap_or_default();
                held.extend(guard);
                self.stack.push(held);
            }
            "o" => {
                self.stack.pop();
                self.stack.push(vec![]);
            }
            _ => self.stack.push(guard),
        }
        true
    }

    fn run(&mut self, world: &mut World, step: &Step) {
        world.spot.place.clone_from(&step.place);
        self.at = step.position;
        for (operand, _) in &step.operands {
            world.check_operand(operand, |world, index| self.value(world, index, ""));
        }
        if self.condition(step) {
            return;
        }
        let scalar = |code: &str| {
            matches!(
                code,
                "A16" | "A32" | "A16s" | "A32s" | "A16u" | "A32u" | "Ar32" | "Ar64"
            )
        };
        let known = step.operands.iter().all(|(_, code)| scalar(code));
        let operation = step.operation;
        match (operation, step.operands.as_slice()) {
            ("MOV" | "INT2FLT" | "FLT2INT" | "INT2INT" | "FLT2FLT", [source, target]) if known => {
                let value = self.value(world, source.0, source.1);
                self.store(world, target.0, target.1, value);
            }
            ("AddOpe" | "SubOpe" | "MulOpe" | "DivOpe", [one, two, target]) if known => {
                let values = (
                    self.value(world, one.0, one.1),
                    self.value(world, two.0, two.1),
                );
                self.arithmetic(world, operation, values, target);
            }
            ("AddOpe" | "SubOpe" | "MulOpe" | "DivOpe", [change, target]) if known => {
                let values = (
                    self.value(world, target.0, target.1),
                    self.value(world, change.0, change.1),
                );
                self.arithmetic(world, operation, values, target);
            }
            ("INC" | "DEC", [target]) if known => {
                let one = Range::point(if operation == "INC" { 1.0 } else { -1.0 });
                let value = self.value(world, target.0, target.1);
                let value = value.map(|value| value.plus(&one));
                self.store(world, target.0, target.1, value);
            }
            ("LIMIT", [low, value, high, target]) if known => {
                let inputs: Option<Vec<_>> = [low, value, high]
                    .into_iter()
                    .map(|(operand, code)| self.value(world, operand, code))
                    .collect();
                let found = inputs.and_then(|inputs| library("LIMIT", &inputs, target.1));
                self.store(world, target.0, target.1, found);
            }
            ("RST", [(target, code)]) if scalar(code) => {
                self.store(world, target, code, Some(Range::point(0.0)));
            }
            // The caller of this looks at the function of a `FUNCALL`.
            ("FUNCALL" | "CJ", _) => {}
            ("FBCALL" | "CALL", _) => self.forget_all(world),
            _ => {
                for (at, items) in written(world, step) {
                    let (operand, code) = step.operands[at];
                    if self.passes(world, operand) {
                        continue;
                    }
                    if code == "Abl" {
                        world.blur_bit(operand);
                        self.forget(world, operand, code, items);
                        continue;
                    }
                    self.blur(world, operand, code, items);
                }
            }
        }
    }

    fn arithmetic(
        &mut self,
        world: &mut World,
        operation: &str,
        (one, two): (Option<Range>, Option<Range>),
        target: &(&str, &str),
    ) {
        let unknown = || Range::any(target.1, Origin::Result("割り算".into()));
        let found = one.zip(two).map(|(one, two)| match operation {
            "AddOpe" => one.plus(&two),
            "SubOpe" => one.minus(&two),
            "MulOpe" => one.times(&two),
            _ => one.over(&two).unwrap_or_else(unknown),
        });
        self.store(world, target.0, target.1, found);
    }

    /// A function of the library, whose inputs the steps before it moved.
    fn call(&mut self, world: &mut World, frame: &FunctionFrame) {
        let Some(model) = &frame.model else {
            return;
        };
        let row = |row: i64| format!("_lid/{}/{row}", frame.table);
        if let "INC" | "INCP" | "DEC" | "DECP" = model.name.as_str() {
            let step = if model.name.starts_with("INC") {
                1.0
            } else {
                -1.0
            };
            for (at, operand, position) in &frame.targets {
                let code = world.code(operand).unwrap_or("A16");
                self.at = *position;
                let found = self.value(world, operand, code);
                let found = found.map(|found| found.plus(&Range::point(step)));
                self.passing.insert(row(*at), found);
            }
            return;
        }
        let inputs: Option<Vec<Range>> = model
            .inputs
            .iter()
            .filter(|(at, _)| *at > 0)
            .map(|(at, code)| match code.as_str() {
                "Abl" => Some(Range::new(0.0, 1.0)),
                _ => self.passing.get(&row(*at)).cloned().flatten(),
            })
            .collect();
        let given = model.inputs.iter().filter(|(at, _)| *at > 0);
        let given: Vec<_> = given
            .map(|(at, _)| {
                let source = frame.sources.iter().find(|(row, ..)| row == at);
                let source = source.and_then(|(_, operand, _)| world.constant(operand));
                source.or_else(|| self.passing.get(&row(*at)).cloned().flatten())
            })
            .collect();
        let items = width(&model.name, &given);
        if items != Some(1) {
            for (_, operand, _) in &frame.targets {
                self.blur(world, operand, "A16", items);
            }
        }
        for (at, code) in &model.outputs {
            let found = match &inputs {
                // ENO is off when the function did not run.
                _ if code == "Abl" => Some(Range::new(0.0, 1.0)),
                None if world.learning => None,
                inputs => Some(
                    inputs
                        .as_ref()
                        .and_then(|inputs| library(&model.name, inputs, code))
                        .unwrap_or_else(|| Range::any(code, Origin::Result(model.name.clone()))),
                ),
            };
            self.passing.insert(row(*at), found);
        }
    }
}

pub(super) fn ladder(world: &mut World, row: &Row) {
    let mut circuit = Circuit::default();
    for step in &row.instructions {
        let step = Step {
            place: step.cell.clone(),
            position: 0,
            operation: &step.operation,
            logic: &step.logic_type,
            operands: step
                .operands
                .iter()
                .map(|o| (o.operand.as_str(), o.type_code.as_str()))
                .collect(),
        };
        circuit.run(world, &step);
        if step.operation == "FUNCALL" {
            circuit.forget_all(world);
        }
    }
    // Arguments of a call are moved by steps of their own.
    for segment in row.call.iter().flat_map(|call| &call.segments) {
        entries(world, &mut circuit, &segment.instructions, &[]);
    }
}

pub(super) fn diagram(world: &mut World, row: &FbdRow) {
    let mut circuit = Circuit::default();
    circuit.find_loops(world, &row.entries, &row.binding.functions);
    entries(world, &mut circuit, &row.entries, &row.binding.functions);
}

fn entries(
    world: &mut World,
    circuit: &mut Circuit,
    entries: &[MilEntry],
    frames: &[FunctionFrame],
) {
    for entry in entries {
        if let MilEntry::Instruction(step) = entry {
            let step = Step {
                place: format!("MIL {}", step.position),
                position: step.position,
                operation: &step.operation,
                logic: &step.logic_type,
                operands: step
                    .operands
                    .iter()
                    .map(String::as_str)
                    .zip(step.operand_types.iter().map(String::as_str))
                    .collect(),
            };
            circuit.run(world, &step);
        }
        let at = entry.position();
        let mut library = false;
        for frame in frames.iter().filter(|frame| frame.position == at) {
            library |= frame.model.is_some();
            circuit.call(world, frame);
        }
        if let (MilEntry::Instruction(step), false) = (entry, library) {
            if step.operation == "FUNCALL" {
                circuit.forget_all(world);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mil(position: usize, logic: &str, operation: &str, operands: &[&str]) -> MilEntry {
        let kind = if operation == "MOV" { "A16" } else { "Abl" };
        MilEntry::Instruction(MilInstruction {
            position,
            kind: String::new(),
            operation: operation.into(),
            logic_type: logic.into(),
            condition: "a".into(),
            operands: operands.iter().map(|operand| (*operand).into()).collect(),
            operand_types: operands.iter().map(|_| kind.into()).collect(),
        })
    }

    fn frame(position: usize, name: &str, targets: &[(i64, &str, usize)]) -> FunctionFrame {
        let ports = |rows: &[i64]| -> Vec<_> { rows.iter().map(|at| (*at, "A16")).collect() };
        serde_json::from_value(serde_json::json!({
            "position": position, "pou_id": "", "table": format!("9{position}"),
            "writes": [], "reads": [], "sources": [], "targets": targets, "stop": null,
            "model": {
                "name": name, "kind": "", "version": "", "enable": true, "bound": false,
                "edge": null,
                "inputs": ports(match name { "FOR" => &[1], "ADD" => &[1, 2, 3], "ADD_E" => &[-2, 1, 2, 3], _ => &[] }),
                "outputs": ports(match name { "INC" => &[1], "ADD" | "ADD_E" => &[-1], _ => &[] }),
            },
        }))
        .unwrap()
    }

    /// `N := 0; FOR 10; BUF[N] := 1; INC(N); NEXT` with this start condition.
    fn looped(start: &str, turns: &str) -> usize {
        let mut ir = crate::cause_table::tests::program("LD M0, MOV D9 D8");
        let labels = &mut ir.labels.declarations;
        labels.insert("_lid/1/1".into(), (Some(4), vec![(0, 10)]));
        labels.insert("_lid/1/2".into(), (Some(4), vec![]));
        let zero = "c{s=K_1:v=0:t=0:si=s}";
        let one = "c{s=K_1:v=1:t=1:si=s}";
        let row = [
            mil(1, "l", "A", &[start]),
            mil(2, "", "MOV", &[zero, "_lid/1/2"]),
            mil(3, "", "MOV", &[turns, "_lid/94/1"]),
            mil(4, "", "FUNCALL", &["e{id=_pouid/1}"]),
            mil(
                5,
                "",
                "MOV",
                &[one, "A{a=l{id=_lid/1/1}:i=[l{id=_lid/1/2}]}"],
            ),
            mil(6, "", "FUNCALL", &["e{id=_pouid/2}"]),
            mil(7, "", "MOV", &["_lid/96/1", "_lid/1/2"]),
            mil(8, "", "FUNCALL", &["e{id=_pouid/3}"]),
        ];
        let frames = [
            frame(4, "FOR", &[]),
            frame(6, "INC", &[(1, "_lid/1/2", 7)]),
            frame(8, "NEXT", &[]),
        ];
        let mut world = World::new(&ir);
        world.shared.extend(["94", "96", "98"].map(str::to_owned));
        for pass in 0..30 {
            world.learning = pass == 0;
            world.reporting = pass == 29;
            let mut circuit = Circuit::default();
            circuit.find_loops(&world, &row, &frames);
            entries(&mut world, &mut circuit, &row, &frames);
        }
        assert_eq!(world.checked.len(), 1);
        world.hits.len()
    }

    #[test]
    fn index_range_takes_eno_of_a_function_for_a_bit() {
        let ir = crate::cause_table::tests::program("LD M0, MOV D9 D8");
        let mut world = World::new(&ir);
        world.learning = false;
        let mut called = frame(5, "MOVE_E", &[]);
        let model = called.model.as_mut().unwrap();
        model.inputs = vec![(1, "A16".into())];
        model.outputs = vec![(-3, "Abl".into()), (-1, "A16".into())];
        let mut circuit = Circuit::default();
        let one = Some(Range::point(1.0));
        circuit.passing.insert("_lid/95/1".into(), one.clone());
        circuit.call(&mut world, &called);
        assert_eq!(circuit.passing["_lid/95/-1"], one);
        let eno = Some(Range::new(0.0, 1.0));
        assert_eq!(circuit.passing["_lid/95/-3"], eno);
    }

    /// `N := 0; FOR 10; BUF[N] := 1; N := ADD(N, 1, third); NEXT`, or `ADD(N, 1)`: the indexes that leave the array, and
    /// the counters that were found. ADD_E has EN as an input too.
    fn added(name: &str, third: Option<&str>) -> (usize, usize) {
        let mut ir = crate::cause_table::tests::program("LD M0, MOV D9 D8");
        let labels = &mut ir.labels.declarations;
        labels.insert("_lid/1/1".into(), (Some(4), vec![(0, 10)]));
        labels.insert("_lid/1/2".into(), (Some(4), vec![]));
        let zero = "c{s=K_1:v=0:t=0:si=s}";
        let one = "c{s=K_1:v=1:t=1:si=s}";
        let ten = "c{s=K_1:v=10:t=10:si=s}";
        let mut row = vec![
            mil(1, "l", "A", &["d{s=SM:a=400:t=TRUE:vt=nn}"]),
            mil(2, "", "MOV", &[zero, "_lid/1/2"]),
            mil(3, "", "MOV", &[ten, "_lid/94/1"]),
            mil(4, "", "FUNCALL", &["e{id=_pouid/1}"]),
            mil(5, "", "MOV", &[one, "A{a=l{id=_lid/1/1}:i=[l{id=_lid/1/2}]}"]),
            mil(6, "", "MOV", &["_lid/1/2", "_lid/99/1"]),
            mil(7, "", "MOV", &[one, "_lid/99/2"]),
            mil(9, "", "FUNCALL", &["e{id=_pouid/2}"]),
            mil(10, "", "MOV", &["_lid/99/-1", "_lid/1/2"]),
            mil(11, "", "FUNCALL", &["e{id=_pouid/3}"]),
        ];
        let mut frames = [frame(4, "FOR", &[]), frame(9, name, &[]), frame(11, "NEXT", &[])];
        match third {
            Some(third) => row.insert(7, mil(8, "", "MOV", &[third, "_lid/99/3"])),
            None => drop(frames[1].model.as_mut().unwrap().inputs.pop()),
        }
        let mut world = World::new(&ir);
        world.shared.extend(["94", "99", "911"].map(str::to_owned));
        let mut found = 0;
        for pass in 0..30 {
            world.learning = pass == 0;
            world.reporting = pass == 29;
            let mut circuit = Circuit::default();
            circuit.find_loops(&world, &row, &frames);
            found = circuit.loops.len();
            entries(&mut world, &mut circuit, &row, &frames);
        }
        assert_eq!(world.checked.len(), 1);
        (world.hits.len(), found)
    }

    #[test]
    fn index_range_does_not_take_three_inputs_for_a_step_of_one() {
        for name in ["ADD", "ADD_E"] {
            assert_eq!(added(name, None), (0, 1), "{name}");
            assert_eq!(added(name, Some("c{s=K_1:v=1:t=1:si=s}")), (1, 0), "{name}");
            assert_eq!(added(name, Some("D9")), (1, 0), "{name}");
        }
    }

    #[test]
    fn index_range_counts_the_turns_of_a_loop() {
        let on = "d{s=SM:a=400:t=TRUE:vt=nn}";
        assert_eq!(looped(on, "c{s=K_1:v=10:t=10:si=s}"), 0);
        assert_eq!(looped(on, "c{s=K_1:v=11:t=11:si=s}"), 1);
        // The counter does not always start anew.
        assert_eq!(looped("M0", "c{s=K_1:v=10:t=10:si=s}"), 1);
    }
}
