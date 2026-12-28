//! ST bodies. Statements are followed in their order, so an `IF`, a `FOR` or
//! a value limited just before an index counts for that index.
use super::steps::{mirrored, narrowed};
use super::value::{library, limits, Origin, Range};
use super::world::{elements, number, width, World};
use gx3sim_ir::st::{StBody, StCallBinding, StNode};
use std::collections::BTreeMap;

type Place = (i64, i64);
/// Values that hold at this point of the text, by the operand.
type Known = BTreeMap<String, Range>;

struct Text<'w, 'a, 'b> {
    world: &'w mut World<'a>,
    body: &'b StBody,
    bound: BTreeMap<Place, &'b str>,
    calls: BTreeMap<Place, &'b StCallBinding>,
    /// The types of the operands and of the result of each operator.
    types: BTreeMap<Place, &'b [String]>,
    /// What is known at the `EXIT`s of each loop around this point.
    exits: Vec<Option<Known>>,
}

/// A write: the operand, its type and how many items.
type Write<'b> = (&'b str, &'static str, Option<u32>);

fn place(node: &StNode) -> Place {
    (node.start, node.end)
}

fn stripped(mut node: &StNode) -> &StNode {
    while let ("paren", [inner]) = (node.kind.as_str(), node.children.as_slice()) {
        node = inner;
    }
    node
}

/// The row of the EN input in the table of a function.
const EN: i64 = -2;

/// The row of the ENO output there.
const ENO: i64 = -3;

/// What a call puts into this argument.
fn actual(argument: &StNode) -> &StNode {
    match argument.children.as_slice() {
        [value] if argument.kind.ends_with("argument") => value,
        _ => argument,
    }
}

/// One bit of a word device, such as `D0.4`.
fn is_bit(operand: &str) -> bool {
    operand.contains("s=Dots") || (!operand.contains(['{', '/']) && operand.contains('.'))
}

/// Values known on both ways; what only one of them knows is dropped.
fn merged(one: Option<Known>, two: Option<Known>) -> Option<Known> {
    match (one, two) {
        (Some(one), Some(two)) => Some(
            one.into_iter()
                .filter_map(|(key, value)| Some((key.clone(), value.join(two.get(&key)?))))
                .collect(),
        ),
        (one, two) => one.or(two),
    }
}

fn comparison(sign: &str) -> Option<&'static str> {
    Some(match sign {
        "=" => "EQ",
        "<>" => "NE",
        "<" => "LT",
        "<=" => "LE",
        ">" => "GT",
        ">=" => "GE",
        _ => return None,
    })
}

fn opposite(operation: &str) -> &'static str {
    match operation {
        "EQ" => "NE",
        "NE" => "EQ",
        "LT" => "GE",
        "LE" => "GT",
        "GT" => "LE",
        _ => "LT",
    }
}

pub(super) fn body(world: &mut World, body: &StBody) {
    let lists = [&body.labels, &body.members, &body.devices];
    let bound = lists
        .into_iter()
        .flatten()
        .map(|(start, end, operand)| ((*start, *end), operand.as_str()))
        .collect();
    let calls = body.calls.iter().flat_map(|calls| &calls.calls);
    let calls = calls.map(|call| ((call.start, call.end), call)).collect();
    let operators = body.operators.operators.iter();
    let types = operators
        .map(|found| ((found.start, found.end), found.operand_types.as_slice()))
        .collect();
    let mut text = Text {
        world,
        body,
        bound,
        calls,
        types,
        exits: Vec::new(),
    };
    text.statements(&body.statements, Some(Known::new()));
}

impl<'b> Text<'_, '_, 'b> {
    fn mark(&mut self, node: &StNode) {
        let lines = &self.body.lines;
        self.world.spot.place = match lines.partition_point(|start| *start <= node.start) {
            0 => format!("{} 文字目", node.start + 1),
            line => format!("{line}行目"),
        };
    }

    /// The operand that a name stands for, unless an element is chosen.
    fn named(&self, node: &StNode) -> Option<&str> {
        let node = stripped(node);
        let operand = self.bound.get(&place(node)).copied()?;
        (!operand.contains(":i=[") && node.kind != "index").then_some(operand)
    }

    fn code(&self, operand: &str) -> &'static str {
        self.world.code(operand).unwrap_or("")
    }

    fn unknown(&self, name: &str) -> Option<Range> {
        (!self.world.learning).then(|| Range::any("", Origin::Result(name.into())))
    }

    /// Reads the indexes in a name and checks each against its array.
    fn indexes(&mut self, node: &StNode, known: &Known) {
        if let ("index", [base, indexes @ ..]) = (node.kind.as_str(), node.children.as_slice()) {
            self.indexes(base, known);
            // An array inside a structure is bound with its index.
            let whole = self.bound.get(&place(node)).copied();
            let whole = whole.filter(|whole| whole.starts_with("A{a="));
            let whole = whole.and_then(|whole| Some(elements(whole).first()?.0));
            let array = self.bound.get(&place(base)).copied().or(whole);
            for (axis, index) in indexes.iter().enumerate() {
                let range = self.value(index, known);
                if matches!(stripped(index).kind.as_str(), "number" | "melsec_constant") {
                    continue;
                }
                self.mark(index);
                let shape = array
                    .and_then(|array| self.body.shapes.get(array))
                    .map(|(_, shape)| shape.as_slice());
                self.world
                    .check(array.unwrap_or(&base.value), shape, axis, range);
            }
        } else if node.kind == "member" {
            for child in &node.children {
                self.indexes(child, known);
            }
        }
    }

    fn value(&mut self, node: &StNode, known: &Known) -> Option<Range> {
        let children = node.children.as_slice();
        if let Some(operand) = self.bound.get(&place(node)).copied() {
            self.indexes(node, known);
            if let Some(found) = known.get(operand) {
                return Some(found.clone());
            }
            self.mark(node);
            return self.world.load(operand, self.code(operand));
        }
        match (node.kind.as_str(), children) {
            ("number" | "melsec_constant", []) => {
                number(&node.value).or_else(|| self.unknown("定数"))
            }
            ("bool", []) => Some(match node.value.to_ascii_uppercase().as_str() {
                "TRUE" => Range::point(1.0),
                "FALSE" => Range::point(0.0),
                _ => Range::new(0.0, 1.0),
            }),
            ("paren", [inner]) => self.value(inner, known),
            ("index", [base, ..]) => {
                self.indexes(node, known);
                match self.bound.get(&place(base)).copied() {
                    Some(array) => self.world.load(array, self.code(array)),
                    None => self.unknown("配列の要素"),
                }
            }
            ("member", _) => {
                self.indexes(node, known);
                self.unknown("構造体のメンバー")
            }
            ("unary", [value]) => {
                let value = self.value(value, known)?;
                let value = self.read_by(node, 0, value);
                Some(match node.value.as_str() {
                    "-" => self.fitted(node, value.negated()),
                    "+" => value,
                    _ => return self.complement(node, &value),
                })
            }
            ("binary", [left, right]) => {
                let (left, right) = (self.value(left, known), self.value(right, known));
                let sign = node.value.to_ascii_uppercase();
                if comparison(&sign).is_some() {
                    return Some(Range::new(0.0, 1.0));
                }
                let (left, right) = left.zip(right)?;
                let (left, right) = (self.read_by(node, 0, left), self.read_by(node, 1, right));
                let found = match sign.as_str() {
                    "+" => Some(left.plus(&right)),
                    "-" => Some(left.minus(&right)),
                    "*" => Some(left.times(&right)),
                    "/" => left.over(&right).or_else(|| self.unknown("割り算")),
                    "MOD" => left.remainder(&right).or_else(|| self.unknown("MOD")),
                    _ => self.unknown(&sign),
                };
                found.map(|found| self.fitted(node, found))
            }
            ("call", [name, arguments @ ..]) => {
                let found = self.call(node, name, arguments, known, &mut None)?;
                if self.is_enabled(node, known) {
                    return Some(found);
                }
                // Without EN nothing says what the result is.
                Some(self.unknown(&name.value)?.join(&found))
            }
            _ => {
                for child in children {
                    self.value(child, known);
                }
                self.unknown(&node.kind)
            }
        }
    }

    /// The result of an operator, which keeps to its type before the next one.
    fn fitted(&self, node: &StNode, range: Range) -> Range {
        match self.types.get(&place(node)).and_then(|types| types.last()) {
            Some(code) => range.stored(code),
            None => range,
        }
    }

    /// An operand as the operator reads it, which can be without its sign.
    fn read_by(&self, node: &StNode, at: usize, range: Range) -> Range {
        match self.types.get(&place(node)).and_then(|types| types.get(at)) {
            Some(code) => range.stored(code),
            None => range,
        }
    }

    /// Whether the operator compares the value of a label or a device as it is.
    fn agrees(&self, node: &StNode, at: usize, operand: &str) -> bool {
        let Some(code) = self.types.get(&place(node)).and_then(|types| types.get(at)) else {
            return true;
        };
        let ((lo, hi, _), (from, to, _)) = (limits(code), limits(self.code(operand)));
        lo <= from && to <= hi
    }

    /// `NOT` of a bit, or of every bit of a word.
    fn complement(&self, node: &StNode, value: &Range) -> Option<Range> {
        let code = self.types.get(&place(node)).and_then(|types| types.last());
        let code = code.map_or("", String::as_str);
        let (lowest, highest, real) = limits(code);
        if real {
            return self.unknown("NOT");
        }
        // The lowest pattern and the highest one always add up to the same.
        Some(Range::point(lowest + highest).minus(&value.stored(code)))
    }

    /// Whether a call always runs: it has no EN, or one that is always on.
    fn is_enabled(&mut self, node: &StNode, known: &Known) -> bool {
        let call = self.calls.get(&place(node)).copied();
        let mut enables = call.into_iter().flat_map(|call| &call.arguments);
        let Some(enable) = enables.find(|port| port.formal_row == EN) else {
            return true;
        };
        let at = usize::try_from(enable.index + 1).unwrap_or(usize::MAX);
        let Some(argument) = node.children.get(at) else {
            return false;
        };
        let value = self.value(actual(argument), known);
        value.is_some_and(|value| value.lo >= 1.0)
    }

    /// What the target of a call holds after it, which can be its old value.
    fn after_call(
        &mut self,
        call: &StNode,
        target: &StNode,
        range: Option<Range>,
        known: &Known,
    ) -> Option<Range> {
        if self.is_enabled(call, known) {
            return range;
        }
        match (range, self.value(target, known)) {
            (Some(new), Some(old)) => Some(new.join(&old)),
            (new, old) => new.or(old),
        }
    }

    /// Whether EN also decides if the result of the call is moved on.
    fn gates_result(&self, node: &StNode) -> bool {
        let call = self.calls.get(&place(node));
        call.is_some_and(|call| call.arguments.iter().any(|port| port.gates_result))
    }

    /// Writes into the target. `after` gets what is known from now on.
    fn assign(
        &mut self,
        target: &StNode,
        range: Option<Range>,
        items: Option<u32>,
        known: &Known,
        after: &mut Option<&mut Known>,
    ) {
        self.indexes(target, known);
        let write = self.target(target, items);
        if let Some(after) = after {
            self.forget(after, write);
        }
        let Some((operand, code, _)) = write else {
            return;
        };
        if code.is_empty() || items != Some(1) {
            self.world.blur(operand, code, items);
            return;
        }
        if is_bit(operand) {
            self.world.blur_bit(operand);
        }
        self.world.store(operand, code, range.clone());
        if let Some(after) = after {
            if let Some(range) = range.filter(|_| self.named(target).is_some()) {
                after.insert(operand.to_owned(), range.stored(code));
            }
        }
    }

    fn call(
        &mut self,
        node: &StNode,
        name: &StNode,
        arguments: &[StNode],
        known: &Known,
        after: &mut Option<&mut Known>,
    ) -> Option<Range> {
        let call = self.calls.get(&place(node)).copied();
        let project = call.is_some_and(|call| self.world.is_followed(&call.callee_table));
        let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
        for (at, argument) in arguments.iter().enumerate() {
            let actual = actual(argument);
            let port = call.and_then(|call| call.arguments.iter().find(|p| p.index == at as i64));
            let (direction, row) = port.map_or(("", 0), |p| (p.direction.as_str(), p.formal_row));
            let formal = call.map(|call| format!("_lid/{}/{row}", call.callee_table));
            if direction != "output" {
                let value = self.value(actual, known);
                if let (true, Some(formal)) = (project, &formal) {
                    self.pass(formal, value.clone());
                }
                // The enable input is no operand of the function.
                if call.is_none() || (row > 0 && direction == "input") {
                    let code = port.and_then(|port| port.move_types.last());
                    inputs.push(value.map(|value| match code {
                        Some(code) => value.stored(code),
                        None => value,
                    }));
                }
            }
            if call.is_some() && direction != "input" {
                outputs.push((actual, formal, row));
            }
        }
        let callee = call.map_or(name.value.as_str(), |call| call.callee.as_str());
        let items = if project {
            Some(1)
        } else {
            width(callee, &inputs)
        };
        let inputs: Option<Vec<Range>> = inputs.into_iter().collect();
        let types = call.and_then(|call| call.result_types.first()?.last());
        let code = types.map_or("", String::as_str);
        let result = if project {
            let own = call.map(|call| format!("_lid/{}/-1", call.callee_table));
            own.and_then(|own| self.world.load(&own, self.code(&own)))
        } else {
            match inputs {
                None if self.world.learning => None,
                inputs => inputs
                    .and_then(|inputs| library(callee, &inputs, code))
                    .or_else(|| self.unknown(callee)),
            }
        };
        for (actual, formal, row) in outputs {
            let value = match formal.filter(|_| project) {
                Some(formal) => self.world.load(&formal, self.code(&formal)),
                None if row == ENO => Some(Range::new(0.0, 1.0)),
                None => result.clone(),
            };
            let writable = matches!(stripped(actual).kind.as_str(), "name" | "index" | "member");
            if writable {
                let value = self.after_call(node, actual, value, known);
                self.assign(actual, value, items, known, after);
            }
        }
        result
    }

    fn pass(&mut self, formal: &str, value: Option<Range>) {
        match self.code(formal) {
            "" => self.world.blur(formal, "", Some(1)),
            code => self.world.store(formal, code, value),
        }
    }

    /// Drops what the calls in an expression write, also in other bodies.
    /// Nothing says when in the expression they do.
    fn settle(&self, node: &StNode, known: &mut Known) {
        if self.runs_a_body(node) {
            self.forget_shared(known);
        }
        self.forget_outputs(node, known);
    }

    fn forget_outputs(&self, node: &StNode, known: &mut Known) {
        if let ("call", [name, arguments @ ..]) = (node.kind.as_str(), node.children.as_slice()) {
            self.forget_call(node, name, arguments, true, known);
        }
        for child in &node.children {
            // The statements inside are followed on their own.
            if child.kind != "block" {
                self.forget_outputs(child, known);
            }
        }
    }

    /// What is known where the condition is `truth`; `None` when it cannot be.
    fn given(&mut self, condition: &StNode, truth: bool, known: &Known) -> Option<Known> {
        let mut found = self.narrowed_by(condition, truth, known)?;
        self.settle(condition, &mut found);
        Some(found)
    }

    fn narrowed_by(&mut self, condition: &StNode, truth: bool, known: &Known) -> Option<Known> {
        let node = stripped(condition);
        let sign = node.value.to_ascii_uppercase();
        match (node.kind.as_str(), node.children.as_slice()) {
            ("unary", [inner]) if sign == "NOT" => self.given(inner, !truth, known),
            ("binary", [left, right]) if matches!(sign.as_str(), "AND" | "&" | "OR") => {
                if (sign == "OR") == truth {
                    let one = self.given(left, truth, known);
                    let two = self.given(right, truth, known);
                    merged(one, two)
                } else {
                    let known = self.given(left, truth, known)?;
                    self.given(right, truth, &known)
                }
            }
            ("binary", [left, right]) => {
                let compared = node;
                let mut found = known.clone();
                let Some(operation) = comparison(&sign) else {
                    return Some(found);
                };
                let operation = if truth {
                    operation
                } else {
                    opposite(operation)
                };
                let values = (self.value(left, known), self.value(right, known));
                let (Some(one), Some(two)) = values else {
                    return Some(found);
                };
                let (one, two) = (
                    self.read_by(compared, 0, one),
                    self.read_by(compared, 1, two),
                );
                for (at, node, value, operation, other) in [
                    (0, left, &one, operation, &two),
                    (1, right, &two, mirrored(operation), &one),
                ] {
                    let narrow = narrowed(value, operation, other)?;
                    let operand = self.named(node);
                    if let Some(operand) = operand.filter(|own| self.agrees(compared, at, own)) {
                        found.insert(operand.to_owned(), narrow);
                    }
                }
                Some(found)
            }
            _ => Some(known.clone()),
        }
    }

    /// What a write into this node reaches; `None` when that is not known.
    fn target(&self, node: &StNode, items: Option<u32>) -> Option<Write<'b>> {
        let whole = stripped(node);
        let operand = self.bound.get(&place(whole)).copied().or_else(|| {
            // An element of an array counts as the array.
            let base = whole.children.first().filter(|_| whole.kind == "index")?;
            self.bound.get(&place(base)).copied()
        })?;
        Some((operand, self.code(operand), items))
    }

    /// Drops what a write can change, whatever name it was known by.
    fn forget(&self, known: &mut Known, write: Option<Write>) {
        match write {
            Some((target, code, items)) => {
                known.retain(|operand, _| !self.world.touches(target, code, items, operand));
            }
            None => known.clear(),
        }
    }

    /// Drops what another body can change.
    fn forget_shared(&self, known: &mut Known) {
        known.retain(|operand, _| self.world.is_local(operand, &self.body.table));
    }

    /// Whether the node itself, without the statements in it, calls a body
    /// that can write labels and devices of its own.
    fn runs_a_body(&self, node: &StNode) -> bool {
        if node.kind == "call" {
            let call = self.calls.get(&place(node));
            let library = call.is_some_and(|call| {
                !self.world.is_followed(&call.callee_table) && call.fb_type.is_empty()
            });
            if !library {
                return true;
            }
        }
        node.kind != "block" && node.children.iter().any(|child| self.runs_a_body(child))
    }

    /// Drops everything that the statements may write, and with `called` also
    /// what the bodies that they call may write.
    fn forget_written(&self, nodes: &[StNode], called: bool, known: &mut Known) {
        for node in nodes {
            match (node.kind.as_str(), node.children.as_slice()) {
                ("assign" | "for", [target, ..]) => {
                    self.forget(known, self.target(target, Some(1)));
                }
                ("call", [name, arguments @ ..]) => {
                    if called && self.runs_a_body(node) {
                        self.forget_shared(known);
                    }
                    self.forget_call(node, name, arguments, false, known);
                }
                _ => {}
            }
            self.forget_written(&node.children, called, known);
        }
    }

    /// With `outputs` only what the call says that it writes.
    fn forget_call(
        &self,
        node: &StNode,
        name: &StNode,
        arguments: &[StNode],
        outputs: bool,
        known: &mut Known,
    ) {
        let call = self.calls.get(&place(node));
        let callee = call.map_or(name.value.as_str(), |call| call.callee.as_str());
        // The count of a block transfer is not looked at here.
        let items = width(callee, &[]);
        for (at, argument) in arguments.iter().enumerate() {
            let port = call.and_then(|call| call.arguments.iter().find(|p| p.index == at as i64));
            // An instruction without a result can write into its inputs, too.
            let read = outputs || call.is_some_and(|call| !call.result_types.is_empty());
            if read && port.is_some_and(|port| port.direction == "input") {
                continue;
            }
            let actual = actual(argument);
            if matches!(stripped(actual).kind.as_str(), "name" | "index" | "member") {
                self.forget(known, self.target(actual, items));
            }
        }
    }

    /// What stays true however often the statements have run.
    fn before_loop(&self, nodes: &[StNode], known: &Known) -> Known {
        let mut found = known.clone();
        self.forget_written(nodes, true, &mut found);
        found
    }

    /// Runs the body of a loop. Returns what is known where an `EXIT` left it.
    fn looped(&mut self, block: &StNode, known: Option<Known>) -> Option<Known> {
        self.exits.push(None);
        self.block(block, known);
        self.exits.pop().flatten()
    }

    fn statements(&mut self, nodes: &[StNode], mut known: Option<Known>) -> Option<Known> {
        for node in nodes {
            // What follows a RETURN or an EXIT does not run.
            known = self.statement(node, known?);
        }
        known
    }

    fn block(&mut self, node: &StNode, known: Option<Known>) -> Option<Known> {
        if node.kind == "block" {
            self.statements(&node.children, known)
        } else {
            self.statement(node, known?)
        }
    }

    fn statement(&mut self, node: &StNode, mut known: Known) -> Option<Known> {
        self.mark(node);
        if self.runs_a_body(node) {
            self.forget_shared(&mut known);
        }
        match (node.kind.as_str(), node.children.as_slice()) {
            // The call itself writes when its operands have been read.
            ("call_statement", [call]) if call.kind == "call" => {
                for argument in &call.children {
                    self.forget_outputs(argument, &mut known);
                }
            }
            _ => self.forget_outputs(node, &mut known),
        }
        match (node.kind.as_str(), node.children.as_slice()) {
            ("assign", [target, value]) => {
                let before = known.clone();
                let source = stripped(value);
                let value = match source.children.as_slice() {
                    [name, arguments @ ..]
                        if source.kind == "call" && self.gates_result(source) =>
                    {
                        let found = self.call(source, name, arguments, &before, &mut None);
                        self.after_call(source, target, found, &before)
                    }
                    _ => self.value(value, &before),
                };
                self.assign(target, value, Some(1), &before, &mut Some(&mut known));
                Some(known)
            }
            ("call_statement", [call]) => {
                let before = known.clone();
                match call.children.as_slice() {
                    [name, arguments @ ..] if call.kind == "call" => {
                        self.call(call, name, arguments, &before, &mut Some(&mut known));
                    }
                    _ => {
                        self.value(call, &before);
                    }
                }
                Some(known)
            }
            ("if", branches) => {
                let (mut rest, mut after) = (Some(known), None);
                for branch in branches {
                    match (branch.kind.as_str(), branch.children.as_slice()) {
                        ("if_branch" | "elsif_branch", [condition, block]) => {
                            let Some(mut before) = rest else { break };
                            self.settle(condition, &mut before);
                            self.value(condition, &before);
                            let inside = self.given(condition, true, &before);
                            let left = self.block(block, inside);
                            after = merged(after, left);
                            rest = self.given(condition, false, &before);
                        }
                        ("else_branch", [block]) => {
                            let left = self.block(block, rest.take());
                            after = merged(after, left);
                        }
                        _ => {}
                    }
                }
                merged(after, rest)
            }
            ("case", [selector, branches @ ..]) => {
                let chosen = self.value(selector, &known);
                let (mut after, mut other) = (None, true);
                for branch in branches {
                    match (branch.kind.as_str(), branch.children.as_slice()) {
                        ("case_branch", [labels, block]) => {
                            let labels = self.labels(labels);
                            let mut inside = known.clone();
                            if let (Some(chosen), Some(labels)) = (&chosen, labels) {
                                let narrow = narrowed(chosen, "EQ", &labels);
                                let Some(narrow) = narrow else { continue };
                                if let Some(operand) = self.named(selector) {
                                    inside.insert(operand.to_owned(), narrow);
                                }
                            }
                            let left = self.block(block, Some(inside));
                            after = merged(after, left);
                        }
                        ("else_branch", [block]) => {
                            other = false;
                            let left = self.block(block, Some(known.clone()));
                            after = merged(after, left);
                        }
                        _ => {}
                    }
                }
                if other {
                    after = merged(after, Some(known));
                }
                after
            }
            ("for", [variable, start, end, step, block]) => {
                self.count(variable, [start, end, step], block, &known)
            }
            ("while", [condition, block]) => {
                let before = self.before_loop(std::slice::from_ref(block), &known);
                self.value(condition, &before);
                let inside = self.given(condition, true, &before);
                let left = self.looped(block, inside);
                let done = self.given(condition, false, &before);
                merged(done, left)
            }
            ("repeat", [block, until]) => {
                let before = self.before_loop(std::slice::from_ref(block), &known);
                let left = self.looped(block, Some(before.clone()));
                self.value(until, &before);
                let done = self.given(until, true, &before);
                merged(done, left)
            }
            ("exit", _) => {
                if let Some(exit) = self.exits.last_mut() {
                    *exit = merged(exit.take(), Some(known));
                }
                None
            }
            ("return" | "continue", _) => None,
            ("block", nodes) => self.statements(nodes, Some(known)),
            (_, children) => {
                for child in children {
                    self.value(child, &known);
                }
                Some(known)
            }
        }
    }

    fn labels(&mut self, node: &StNode) -> Option<Range> {
        let nothing = Known::new();
        let mut found: Option<Range> = None;
        for label in &node.children {
            for value in if label.kind == "case_range" {
                label.children.as_slice()
            } else {
                std::slice::from_ref(label)
            } {
                let value = self.value(value, &nothing)?;
                found = Some(found.map_or_else(|| value.clone(), |all| all.join(&value)));
            }
        }
        found
    }

    /// Whether the statements may write the counter of the loop they are in.
    fn moves(&self, body: &[StNode], counter: &str) -> bool {
        let kept = |called| {
            let mut probe = Known::from([(counter.to_owned(), Range::point(0.0))]);
            self.forget_written(body, called, &mut probe);
            !probe.is_empty()
        };
        !kept(false) || (!kept(true) && self.world.written_elsewhere(counter))
    }

    fn count(
        &mut self,
        variable: &StNode,
        [start, end, step]: [&StNode; 3],
        block: &StNode,
        known: &Known,
    ) -> Option<Known> {
        let body = std::slice::from_ref(block);
        // Everything that runs again in every turn.
        let turned = [block, end, step].map(std::slice::from_ref);
        let mut before = self.before_loop(body, known);
        self.forget(&mut before, self.target(variable, Some(1)));
        let operand = self.named(variable).map(str::to_owned);
        let first = self.value(start, known);
        // The end is read again in every turn, so the body can move it.
        let last = self.value(end, &before);
        let step = match step.children.as_slice() {
            [by] if by.kind != "implicit_step" => self.value(by, &before),
            _ => Some(Range::point(1.0)),
        };
        let (Some(first), Some(last), Some(step)) = (first, last, step) else {
            self.assign(variable, None, Some(1), known, &mut None);
            let left = self.looped(block, Some(before.clone()));
            return merged(Some(before), left);
        };
        let up = |from: &Range, to: &Range| {
            let mut found = from.join(to);
            (found.lo, found.hi) = (from.lo, to.hi);
            (found.low, found.high) = (from.low.clone(), to.high.clone());
            (found.lo <= found.hi).then_some(found)
        };
        let either = |one: Option<Range>, two: Option<Range>| match (one, two) {
            (Some(one), Some(two)) => Some(one.join(&two)),
            (one, two) => one.or(two),
        };
        // Only a step above zero ends the loop above its end. Any other step,
        // zero as well, goes on while the counter is not below the end.
        let (rising, falling) = (step.hi > 0.0, step.lo <= 0.0);
        let mut counted = either(
            rising.then(|| up(&first, &last)).flatten(),
            falling.then(|| up(&last, &first)).flatten(),
        );
        let code = operand.as_deref().map_or("", |counter| self.code(counter));
        // Past the end of its type the counter starts from the other one.
        let next = |from: &Range| {
            from.plus(&step)
                .stored(if code.is_empty() { "A16" } else { code })
        };
        let turn = |next: &Range| {
            either(
                rising.then(|| next.below(&last, true)).flatten(),
                falling.then(|| next.above(&last, true)).flatten(),
            )
        };
        // The count is one step past its end when the loop is done.
        let mut done = first.clone();
        let moved = operand
            .as_deref()
            .filter(|counter| turned.iter().any(|nodes| self.moves(nodes, counter)));
        let moved = moved.and_then(|counter| self.world.load(counter, ""));
        // The next turn goes on from where the body put the counter.
        for from in [moved, counted.clone()].into_iter().flatten() {
            let next = next(&from);
            counted = either(counted, turn(&next));
            done = done.join(&next);
        }
        let mut left = None;
        if let Some(counted) = &counted {
            let mut inside = before.clone();
            self.world
                .store_as(operand.as_deref(), Some(counted.clone()));
            if let Some(operand) = &operand {
                inside.insert(operand.clone(), counted.clone());
            }
            left = self.looped(block, Some(inside));
        }
        self.world.store_as(operand.as_deref(), Some(done.clone()));
        if let Some(operand) = operand {
            before.insert(operand, done);
        }
        merged(Some(before), left)
    }
}
