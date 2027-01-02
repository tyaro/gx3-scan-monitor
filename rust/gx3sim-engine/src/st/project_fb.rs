use super::*;
use crate::memory::{Memory, Scalar, TransferValue};
use crate::fbd_aggregate::{AggregateMove, AggregateOperand};
use gx3sim_ir::st::{ActualSource, StArgumentBinding};
use std::collections::BTreeSet;
use std::sync::Arc;

pub(super) struct TextArrayMove {
    ports: Vec<(Arg, Arg)>,
    capacity: usize,
}

impl TextArrayMove {
    fn compile(from: &str, to: &str, shapes: &gx3sim_ir::fbd::Aggregates, capacity: usize) -> Result<Self> {
        let bounds = |operand: &str| -> Result<(i32, i32)> {
            let label = crate::memory::member_fields(operand).map_or(operand, |(_, leaf)| leaf);
            let (Some(9), dims, _) = shapes.declarations.get(label).ok_or("ST FB STRING array declaration missing")? else {
                return Err("ST FB STRING array type differs".into());
            };
            let [(first, count)] = dims.as_slice() else { return Err("ST FB STRING array rank differs".into()); };
            let last = first.checked_add(*count).and_then(|end| end.checked_sub(1)).ok_or("ST FB STRING array bounds overflow")?;
            if *count <= 0 { return Err("ST FB STRING array is empty".into()); }
            Ok((i32::try_from(*first).map_err(|_| "ST FB STRING array lower bound")?,
                i32::try_from(last).map_err(|_| "ST FB STRING array upper bound")?))
        };
        let (first, last) = bounds(from)?;
        if bounds(to)? != (first, last) || !(1..=255).contains(&capacity) {
            return Err("ST FB STRING array shape differs".into());
        }
        let ports = (first..=last).map(|i| Ok((Arg::parse(&element_key(from, i), "Ass", false)?,
            Arg::parse(&element_key(to, i), "Ass", true)?))).collect::<Result<_>>()?;
        Ok(Self { ports, capacity })
    }

    pub(super) fn run(&self, memory: &mut crate::memory::Memory) -> Result<()> {
        let values = self.ports.iter().map(|(from, _)| memory.read_text(from)).collect::<Result<Vec<_>>>()?;
        if values.iter().any(|bytes| bytes.len() > self.capacity) {
            return Err("ST FB STRING array element exceeds capacity".into());
        }
        let words = self.ports.iter().map(|(from, _)| memory.text_words(from, self.capacity)).collect::<Result<Vec<_>>>()?;
        for (((_, target), bytes), words) in self.ports.iter().zip(values).zip(words) {
            memory.write_text_with_limit(target, bytes, self.capacity)?;
            memory.settle_behind_text(target, &words)?;
        }
        Ok(())
    }
}

/// A port whose saved MIL calculates something before the call frame: the index of an array element,
/// or the whole input. The ports and the body may change what that calculation reads.
struct Calculated {
    span: Span,
    transfer: Transfer,
}

enum Transfer {
    Element {
        from: Address,
        to: Address,
        text: Option<usize>,
    },
    Value {
        from: Expression,
        to: Address,
    },
    /// The way back of a VAR_IN_OUT: its element is the one the input was copied from. The saved MIL
    /// calculates that index once, so this port only refers to the input's (counted in `before`).
    Back {
        from: Address,
        to: Address,
        input: usize,
    },
    /// The way back to an actual with an element as a plain index (`LIST[ORDER[2]]`). GX Works3 may run
    /// the body on the element itself, so when a body or a write-back changes that index, copying ends
    /// in another element. An output (`inout` false) may still move until it is written.
    Nested {
        from: Address,
        to: Address,
        text: Option<usize>,
        inout: bool,
    },
}

/// What `Transfer` calculates before the frame.
#[derive(Clone)]
enum Prepared {
    Element {
        from: Vec<chained::Held>,
        to: Vec<chained::Held>,
    },
    Value(TransferValue),
    /// The element a VAR_IN_OUT named before the call. An index out of range is `None`: the copy in
    /// reports it.
    Named(Option<Arg>),
    /// The calculation failed and the trial continues without this port.
    Skipped,
}

impl Calculated {
    /// `inputs` are the calculations of the ports on the other side of the call.
    fn prepare(&self, mem: &mut impl StMemory, inputs: &[Prepared]) -> Result<Prepared> {
        let calculate = || match &self.transfer {
            Transfer::Element { from, to, .. } => {
                let mem = mem.shared_memory()?;
                Ok(Prepared::Element {
                    from: from.calculated_indexes(mem)?,
                    to: to.calculated_indexes(mem)?,
                })
            }
            Transfer::Value { from, to } => {
                Ok(Prepared::Value(from.assignment_value(mem, Some(to))?))
            }
            Transfer::Nested { to, inout: true, .. } => {
                Ok(Prepared::Named(to.shared(mem.shared_memory()?).ok().map(|element| element.into_owned())))
            }
            Transfer::Nested { .. } => Ok(Prepared::Named(None)),
            Transfer::Back { input, .. } => match inputs.get(*input) {
                Some(Prepared::Element { from, to }) => Ok(Prepared::Element {
                    from: to.clone(),
                    to: from.clone(),
                }),
                Some(Prepared::Skipped) => Ok(Prepared::Skipped),
                _ => Err("ST FB IN_OUT input was not prepared".into()),
            },
        };
        let result: Result<Prepared> = fc_trace::statement(Some(self.span), calculate);
        match result {
            Err(error) if mem.skip_operation_error(&error, 0) => Ok(Prepared::Skipped),
            result => result,
        }
    }

    /// Returns the element a `Transfer::Nested` port was written to.
    fn run(&self, prepared: Prepared, mem: &mut impl StMemory) -> Result<Option<Arg>> {
        if let (Transfer::Nested { from, to, text, .. }, Prepared::Named(before)) = (&self.transfer, &prepared) {
            let element = self.unmoved(to, before.as_ref(), mem)?;
            fc_trace::statement(Some(self.span), || {
                let to = Address::Shared(element.clone());
                match text {
                    Some(capacity) => mem.copy_text(from, &to, *capacity),
                    None => mem.copy_value(from, &to),
                }
            })?;
            return Ok(Some(element));
        }
        fc_trace::statement(Some(self.span), || match (&self.transfer, prepared) {
            (Transfer::Element { from, to, text }, Prepared::Element { from: i, to: j }) => {
                let memory = mem.shared_memory()?;
                let from = Address::Shared(from.element_with(memory, &i)?);
                let to = Address::Shared(to.element_with(memory, &j)?);
                match text {
                    Some(capacity) => mem.copy_text(&from, &to, *capacity),
                    None => mem.copy_value(&from, &to),
                }
            }
            (Transfer::Back { from, to, .. }, Prepared::Element { from: i, to: j }) => {
                let memory = mem.shared_memory()?;
                let from = Address::Shared(from.element_with(memory, &i)?);
                let to = Address::Shared(to.element_with(memory, &j)?);
                mem.copy_value(&from, &to)
            }
            (Transfer::Value { to, .. }, Prepared::Value(value)) => mem.store_transfer(to, value),
            (_, Prepared::Skipped) => Ok(()),
            _ => Err("ST FB port was prepared differently".into()),
        })?;
        Ok(None)
    }

    /// The element an actual names now, which must be the one it named `before`.
    fn unmoved(&self, actual: &Address, before: Option<&Arg>, mem: &mut impl StMemory) -> Result<Arg> {
        fc_trace::statement(Some(self.span), || {
            let after = actual.shared(mem.shared_memory()?)?.into_owned();
            match before.filter(|before| before.label_name() != after.label_name()) {
                Some(before) => Err(format!(
                    "fb_argument_moved: the index of an FB argument changed during the call, from {} to {}",
                    before.label_name().unwrap_or_default(),
                    after.label_name().unwrap_or_default()
                )),
                None => Ok(after),
            }
        })
    }
}

/// The ports on one side of the call, in the saved order.
struct Ports(Vec<Step>);

struct Step {
    /// Where the last of its ports is saved.
    position: i64,
    moves: StProgram,
    port: Option<Calculated>,
}

impl Ports {
    fn new(
        mut moves: BTreeMap<i64, (Span, Statement)>,
        calculated: BTreeMap<i64, Calculated>,
    ) -> Self {
        let mut steps = Vec::with_capacity(calculated.len() + 1);
        for (position, port) in calculated {
            let later = moves.split_off(&position);
            steps.push(Step { position, moves: program(moves), port: Some(port) });
            moves = later;
        }
        let position = moves.last_key_value().map_or(0, |(position, _)| *position);
        steps.push(Step { position, moves: program(moves), port: None });
        Self(steps)
    }

    /// The same, with each move in a step of its own.
    fn one_by_one(moves: BTreeMap<i64, (Span, Statement)>, calculated: BTreeMap<i64, Calculated>) -> Self {
        let calculated = calculated.into_iter().map(|(position, port)| {
            ((position, false), Step { position, moves: program(BTreeMap::new()), port: Some(port) })
        });
        let moves = moves.into_iter().map(|(position, step)| {
            ((position, true), Step { position, moves: program(BTreeMap::from([(position, step)])), port: None })
        });
        let steps: BTreeMap<(i64, bool), Step> = calculated.chain(moves).collect();
        Self(steps.into_values().collect())
    }

    fn prepare(&self, mem: &mut impl StMemory, inputs: &[Prepared]) -> Result<Vec<Prepared>> {
        let ports = self.0.iter().filter_map(|step| step.port.as_ref());
        ports.map(|port| port.prepare(mem, inputs)).collect()
    }

    /// `check` follows each step, with its position.
    fn run<M: StMemory>(
        &self,
        prepared: Vec<Prepared>,
        mem: &mut M,
        edges: &mut [bool],
        mut check: impl FnMut(&mut M, i64) -> Result<()>,
    ) -> Result<()> {
        let mut prepared = prepared.into_iter();
        let mut written = Vec::new();
        for Step { position, moves, port } in &self.0 {
            moves.run(mem, edges)?;
            if let Some((port, prepared)) = port.as_ref().and_then(|port| Some((port, prepared.next()?))) {
                written.extend(port.run(prepared, mem)?.map(|element| (port, element)));
            }
            check(mem, *position)?;
        }
        // A later port may still have changed the index of one written before it.
        for (port, element) in written {
            if let Transfer::Nested { to, .. } = &port.transfer {
                port.unmoved(to, Some(&element), mem)?;
            }
        }
        Ok(())
    }
}

/// The actuals of the VAR_IN_OUT ports. Two of them naming one element is refused when a calculated
/// index is involved: the saved MIL copies each port in and out, so the last write-back would win,
/// while GX Works3 runs the body on the element itself and keeps both changes.
#[derive(Default)]
struct InOuts {
    /// With the port in `before` that prepares the index, if it is calculated.
    elements: Vec<(Option<usize>, Address)>,
    /// Whole arrays, by their saved keys.
    arrays: Vec<String>,
    structures: Vec<Arc<whole::WholeCells>>,
}

impl InOuts {
    /// Each structure is copied back whole, so an argument that names a part of it would lose what
    /// the body wrote, or undo it. That has not been compared with GX Works3.
    fn check_structures(&self, mem: &mut impl StMemory, inputs: &[Prepared]) -> Result<()> {
        if self.structures.is_empty() || self.structures.len() + self.elements.len() < 2 {
            return Ok(());
        }
        let mut names = BTreeSet::new();
        let mut devices: Vec<(String, u32, u32)> = Vec::new();
        let structures = self.structures.iter().map(|structure| structure.cells(mem)).collect::<Result<Vec<_>>>()?;
        let memory = mem.shared_memory()?;
        let mut arguments = structures;
        for (input, address) in &self.elements {
            let element = match input.map(|input| inputs.get(input)) {
                None => address.shared(memory)?.into_owned(),
                Some(Some(Prepared::Element { from, .. })) => address.element_with(memory, from)?,
                Some(Some(Prepared::Skipped)) => continue,
                Some(_) => return Err("ST FB IN_OUT input was not prepared".into()),
            };
            arguments.push(vec![element]);
        }
        for (index, cells) in arguments.iter().enumerate() {
            // Two scalars may name one cell, as before. Only the structures come first.
            let structure = index < self.structures.len();
            let overlap = |cell: &Arg| {
                cell.stored_label().is_some_and(|name| names.contains(name))
                    || memory.referenced_devices(cell).is_some_and(|(area, first, last)| {
                        devices.iter().any(|(other, start, end)| area == *other && first <= *end && *start <= last)
                    })
            };
            if let Some(cell) = cells.iter().find(|cell| overlap(cell)) {
                let name = cell.stored_label().unwrap_or_default();
                return Err(format!("fb_in_out_overlap: two VAR_IN_OUT arguments name {name}"));
            }
            if structure {
                names.extend(cells.iter().filter_map(|cell| cell.stored_label().map(str::to_owned)));
                devices.extend(cells.iter().filter_map(|cell| memory.referenced_devices(cell)));
            }
        }
        Ok(())
    }

    fn check(&self, mem: &mut impl StMemory, inputs: &[Prepared]) -> Result<()> {
        if self.elements.len() + self.arrays.len() < 2 || self.elements.iter().all(|(input, _)| input.is_none()) {
            return Ok(());
        }
        let memory = mem.shared_memory()?;
        let mut seen: Vec<(bool, Arg)> = Vec::with_capacity(self.elements.len());
        for (input, address) in &self.elements {
            let element = match input.map(|input| inputs.get(input)) {
                None => address.shared(memory)?.into_owned(),
                Some(Some(Prepared::Element { from, .. })) => address.element_with(memory, from)?,
                // This port copies nothing; the others still do.
                Some(Some(Prepared::Skipped)) => continue,
                Some(_) => return Err("ST FB IN_OUT input was not prepared".into()),
            };
            let same = |(calculated, other): &(bool, Arg)| {
                (*calculated || input.is_some())
                    && match (memory.referenced_devices(&element), memory.referenced_devices(other)) {
                        (Some((area, first, last)), Some((other, start, end))) => {
                            area == other && first <= end && start <= last
                        }
                        _ => element.label_name().is_some_and(|name| other.label_name() == Some(name)),
                    }
            };
            let whole = input.is_some()
                && element.label_name().is_some_and(|name| self.arrays.iter().any(|array| name.contains(array)));
            if whole || seen.iter().any(same) {
                let name = element.label_name().unwrap_or_default();
                return Err(format!("fb_in_out_overlap: two VAR_IN_OUT arguments name {name}"));
            }
            seen.push((input.is_some(), element));
        }
        Ok(())
    }
}

enum CallBody {
    St(StProgram),
    Ladder(crate::fb::Body),
}

/// An FB with a body in LD, for the ports of a call. Its statements are not there: the rows are compiled on their own.
fn ladder_body(name: &str, body: &gx3sim_ir::fbd::LdFbBody) -> Result<StBody> {
    serde_json::from_value(serde_json::json!({
        "name": name, "table": body.table, "version": gx3sim_ir::st::BODY_VERSION, "macro_type": body.macro_type == Some(true),
        "models": {"operator": "", "control": "", "call": "", "constant": "", "empty": "", "function": ""},
        "statements": [], "calls": null, "labels": [], "members": [], "devices": [], "shapes": {},
        "operators": {"status": "bound", "assignments": [], "operators": [], "constructs": [], "construct_operations": [], "control": null}
    }))
    .map_err(|error| format!("invalid LD FB body: {error}"))
}

/// The arrays and structures that the body of a macro type FB works on itself. An output that is copied after the body
/// may change the arrays of `arrays`, as in GX Works3. Nothing else may change after the body: a VAR_IN_OUT that is
/// written back must leave all of them as they are, and an output those of `texts` and `structures`. What GX Works3
/// does then has not been compared.
#[derive(Default)]
struct Direct {
    arrays: Vec<AggregateOperand>,
    /// The elements of the arrays of STRING.
    texts: Vec<Arg>,
    structures: Vec<Arc<whole::WholeCells>>,
    /// Where the VAR_IN_OUT ports that are copied are written back.
    write_backs: BTreeSet<i64>,
}

/// Whether nothing changed: `0.0` and `-0.0` differ, and a NaN is the same as itself.
fn same_value(one: &TransferValue, other: &TransferValue) -> bool {
    match (one, other) {
        (TransferValue::Scalar(Scalar::Float(one)), TransferValue::Scalar(Scalar::Float(other))) => {
            one.bits() == other.bits()
        }
        (TransferValue::Scalar(Scalar::LongReal(one)), TransferValue::Scalar(Scalar::LongReal(other))) => {
            one.to_bits() == other.to_bits()
        }
        _ => one == other,
    }
}

impl Direct {
    fn is_empty(&self) -> bool {
        self.arrays.is_empty() && self.texts.is_empty() && self.structures.is_empty()
    }

    /// The cells of the structures, then those of the arrays, with the number of the first.
    fn cells(&self, mem: &mut impl StMemory) -> Result<(Vec<Arg>, usize)> {
        let mut cells = Vec::new();
        for structure in &self.structures {
            cells.extend(structure.cells(mem)?);
        }
        let structures = cells.len();
        cells.extend(self.arrays.iter().flat_map(|array| array.cells().iter().cloned()));
        Ok((cells, structures))
    }
}

pub(super) struct Call {
    direct: Direct,
    in_outs: InOuts,
    before: Ports,
    body: CallBody,
    after: Ports,
}

fn program(moves: BTreeMap<i64, (Span, Statement)>) -> StProgram {
    let (positions, statements) = moves.into_values().unzip();
    StProgram {
        positions,
        statements,
        block_span: None,
        source: None,
    }
}

/// The operand that the body of a macro type FB uses in place of the argument: one variable, at a place
/// that depends on no other variable but `Z`. The other arguments are copied, as in an FB of the
/// subroutine type.
/// So is a retained output: its instance keeps the value over a CPU restart that clears the argument.
fn direct(scope: &Compiler<'_>, node: &StNode, code: &str, port: &StArgumentBinding) -> Result<Option<String>> {
    let written = with_constant_indexes(scope, node);
    let constant = written.is_some();
    let node = written.as_ref().unwrap_or(node);
    if port.formal_class == "VAR_OUTPUT_RETAIN"
        || !matches!(port.actual_source, ActualSource::Empty(_))
        || !matches!(node.kind.as_str(), "name" | "index" | "member" | "device_type")
        || chained::all_index_nodes(node)
            .is_some_and(|indexes| indexes.iter().any(|index| index.kind != "number"))
        || port.actual_operand.starts_with("c{")
    {
        return Ok(None);
    }
    // A label cell goes by its own key, which differs from the saved text of a constant index.
    let cell = match scope.address(node, code, false, (!constant).then_some(port.actual_operand.as_str()))?.0 {
        Address::Shared(actual) => Some(actual),
        Address::Chained(actual) => Some(actual.element(&mut crate::memory::Memory::default(), 0)?),
        _ => None,
    };
    if let Some(name) = cell.as_ref().and_then(Arg::label_name) {
        return Ok(Some(name.into()));
    }
    if constant {
        return Ok(None);
    }
    scope.bound_label(&port.actual_operand).map(Some)
}

/// The reference with its constant labels between brackets replaced by their values, if it has any.
fn with_constant_indexes(scope: &Compiler<'_>, node: &StNode) -> Option<StNode> {
    let labels = &scope.functions.section?.st.constant_labels;
    let [base, indexes @ ..] = node.children.as_slice() else {
        return None;
    };
    let mut written = node.clone();
    let mut found = false;
    if let Some(base) = with_constant_indexes(scope, base) {
        written.children[0] = base;
        found = true;
    }
    for (index, written) in indexes.iter().zip(&mut written.children[1..]) {
        if node.kind != "index" || index.kind != "name" {
            continue;
        }
        if let Some(value) = scope.name_binding(index).ok().and_then(|(label, _)| labels.get(label)) {
            (written.kind, written.value) = ("number".into(), value.clone());
            found = true;
        }
    }
    found.then_some(written)
}

/// Whether the body may change what this index reads before the argument is copied back.
fn moves(index: &StNode) -> bool {
    matches!(index.kind.as_str(), "name" | "index" | "member")
}

impl Call {
    pub(super) fn compile(
        scope: &mut Compiler<'_>,
        call: &StNode,
        binding: &StCallBinding,
    ) -> Result<Self> {
        let section = scope
            .functions
            .section
            .ok_or("ST nested FB context missing")?;
        if scope.fb_depth >= crate::fbd::MAX_CALL_DEPTH {
            return Err("ST nested FB call depth exceeded".into());
        }
        let (body, ladder) = match section.st.fb_body(&binding.fb_type)? {
            Some(body) => (body, false),
            None => {
                let body = section.ld_fbs.get(&binding.fb_type)
                    .ok_or_else(|| format!("ST nested FB body missing: {}", binding.fb_type))?;
                (ladder_body(&binding.fb_type, body)?, true)
            }
        };
        let Some((name, syntax)) = call.children.split_first() else {
            return Err("invalid ST nested FB call".into());
        };
        if body.table != binding.callee_table
            || body.name != binding.fb_type
            || section.fb_instances.get(&binding.fb_instance) != Some(&binding.fb_type)
            || binding.status != "bound"
            || !name.value.eq_ignore_ascii_case(&binding.callee)
            || syntax.len() != binding.arguments.len()
            || !binding.result_reads.is_empty()
            || !binding.eno_reads.is_empty()
        {
            return Err("ST nested FB declaration differs".into());
        }
        let instance = scope.bound_label(&binding.fb_instance)?;
        let classes = section
            .table_classes
            .get(&body.table)
            .ok_or("ST FB port declarations missing")?;
        let mut before = BTreeMap::new();
        let mut after = BTreeMap::new();
        let mut early = BTreeMap::new();
        let mut late = BTreeMap::new();
        let mut backs = Vec::new();
        let mut writebacks = Vec::new();
        let mut in_outs = InOuts::default();
        let mut whole = Direct::default();
        let mut structures = BTreeSet::new();
        // Elements whose place the body may change before they are copied back.
        let mut moving = BTreeSet::new();
        let mut arguments = BTreeMap::new();
        for (syntax, port) in syntax.iter().zip(&binding.arguments) {
            let ([node], [code, dest_code]) =
                (syntax.children.as_slice(), port.move_types.as_slice())
            else {
                return Err("invalid ST nested FB port".into());
            };
            if code != dest_code || (node.start, node.end) != (port.start, port.end) {
                return Err("ST nested FB port binding differs".into());
            }
            let member = format!(
                "I{{b=l{{id={instance}}}:m=l{{id=_lid/{}/{}}}}}",
                body.table, port.formal_row
            );
            let output = port.direction == "output";
            let inout = port.direction == "inout";
            let class = if output {
                "VAR_OUTPUT"
            } else if inout {
                "VAR_IN_OUT"
            } else {
                "VAR_INPUT"
            };
            if (!output && !inout && port.direction != "input")
                || !(port.formal_class == class || output && port.formal_class == "VAR_OUTPUT_RETAIN")
                || !classes
                    .iter()
                    .any(|(row, class)| *row == port.formal_row && class == &port.formal_class)
                || inout != port.post_move_position.is_some()
                || port.move_position <= binding.frame_start
                || port.move_position >= binding.frame_end
                || output != (port.move_position > binding.funcall_position)
            {
                return Err("invalid ST nested FB port direction or position".into());
            }
            // The CPU simulator of GX Works3 takes another element here, even when the body changes no index.
            if (output || inout) && chained::has_calculated_element_index(node) {
                return Err(format!(
                    "ST FB {class} argument whose index is an element with a calculated index is unsupported"
                ));
            }
            // Only the calculated index would be kept from before the call.
            if (output || inout) && chained::has_calculated_index(node) && chained::must_stay(node) {
                return Err(format!(
                    "ST FB {class} argument with a calculated index and another that the call may change is unsupported"
                ));
            }
            whole.write_backs.extend(port.post_move_position.filter(|_| inout));
            // A calculated index keeps its value from before the call, a variable does not.
            if inout && chained::all_index_nodes(node).is_some_and(|indexes| indexes.iter().any(|index| moves(index))) {
                moving.insert(whole::root(&port.actual_operand));
            }
            let text_capacity = || match (code.as_str(), port.string_capacity) {
                ("Ass", None) => Err("ST FB STRING capacity missing".to_owned()),
                ("Ass", capacity) => Ok(capacity),
                _ => Ok(None),
            };
            let direct = if body.macro_type && !matches!(code.as_str(), "Awa" | "Aba" | "Ast" | "Ass") {
                direct(scope, node, code, port)?
            } else {
                None
            };
            if let Some(actual) = direct {
                // The call leaves the member of the instance as it was.
                if inout {
                    in_outs.elements.push((None, scope.address(node, code, true, Some(&port.actual_operand))?.0));
                }
                arguments.insert(port.formal_row, actual);
                continue;
            }
            let transfer_out = |actual: Address, member: Address| -> Result<Statement> {
                if code == "Ass" {
                    Ok(Statement::TextMove(
                        actual,
                        Expression::Address(member),
                        port.string_capacity
                            .ok_or("ST FB STRING capacity missing")?,
                    ))
                } else {
                    Ok(Statement::Move(actual, Expression::Address(member)))
                }
            };
            let (transfer, writeback) = if matches!(code.as_str(), "Awa" | "Aba") {
                if scope.name_binding(node)?.0 != port.actual_operand {
                    return Err("ST nested FB array binding differs".into());
                }
                let actual = scope.bound_label(&port.actual_operand)?;
                let shapes = section
                    .aggregates
                    .as_ref()
                    .ok_or("ST nested FB array shapes missing")?;
                let transfer = |from, to| {
                    if let Some(capacity) = port.string_capacity {
                        TextArrayMove::compile(from, to, shapes, capacity).map(|mov| Statement::TextArray(Box::new(mov)))
                    } else {
                        AggregateMove::compile(from, to, code, shapes)
                            .map(|mov| Statement::Aggregate(Box::new(mov)))
                    }
                };
                if inout {
                    let array = &actual;
                    in_outs.arrays.push(if array.contains('{') { array.to_string() } else { format!("l{{id={array}}}") });
                }
                // The body of the macro type works on the array itself, as on a structure. The transfer checks the
                // declarations.
                if body.macro_type && port.formal_class != "VAR_OUTPUT_RETAIN" {
                    match transfer(&actual, &member)? {
                        Statement::TextArray(array) => whole.texts.extend(array.ports.into_iter().map(|(from, _)| from)),
                        _ => whole.arrays.push(AggregateOperand::compile(&actual, code, false, shapes)?),
                    }
                    arguments.insert(port.formal_row, actual);
                    continue;
                }
                let reverse = if output || inout {
                    Some(transfer(&member, &actual)?)
                } else {
                    None
                };
                if output {
                    (reverse.unwrap(), None)
                } else {
                    (transfer(&actual, &member)?, reverse)
                }
            } else if code == "Ast" {
                if chained::all_index_nodes(node)
                    .is_none_or(|indexes| indexes.iter().any(|index| index.kind != "number"))
                {
                    return Err("ST FB structure argument with an index that is not a constant is unsupported".into());
                }
                let mut callee = Compiler::new(&body, scope.labels, scope.functions, scope.call_stack)?;
                callee.instance = Some((&instance, &body.table));
                let (inward, outward, cells) = scope.whole_port(&callee, node, port, &body.table)?;
                let cells = Arc::new(cells);
                let itself = body.macro_type && port.formal_class != "VAR_OUTPUT_RETAIN";
                let itself = if itself { scope.structure_key(node)? } else { None };
                if itself.is_some() {
                    whole.structures.push(cells.clone());
                }
                if inout {
                    in_outs.structures.push(cells);
                    structures.insert(whole::root(&port.actual_operand));
                }
                // The body of the macro type works on the structure itself, but for a retained output as in
                // `direct`.
                if let Some(actual) = itself {
                    arguments.insert(port.formal_row, actual);
                    continue;
                }
                if output {
                    (Statement::Whole(Box::new(outward)), None)
                } else {
                    (Statement::Whole(Box::new(inward)), inout.then(|| Statement::Whole(Box::new(outward))))
                }
            } else if output && chained::has_calculated_index(node) {
                let transfer = Transfer::Element {
                    from: Address::Shared(Arg::parse(&member, code, false)?),
                    to: scope.reference(node, code, true)?,
                    text: text_capacity()?,
                };
                let span = (port.start, port.end);
                if late.insert(port.move_position, Calculated { span, transfer }).is_some() {
                    return Err("duplicate ST nested FB port position".into());
                }
                continue;
            } else if output {
                let actual = scope
                    .address(node, code, true, Some(&port.actual_operand))?
                    .0;
                let formal = Address::Shared(Arg::parse(&member, code, false)?);
                if chained::must_stay(node) {
                    let transfer = Transfer::Nested { from: formal, to: actual, text: text_capacity()?, inout: false };
                    writebacks.push((port.move_position, Calculated { span: (port.start, port.end), transfer }));
                    continue;
                }
                (transfer_out(actual, formal)?, None)
            } else {
                if inout && code == "Ass" {
                    return Err("ST FB STRING IN_OUT is unsupported".into());
                }
                if let Some(position) = port.post_move_position.filter(|_| chained::has_calculated_index(node)) {
                    // Both ways name the one saved index calculation, which a lookup takes away.
                    let (operators, calls) = (scope.operators.clone(), scope.calls.clone());
                    let to = scope.reference(node, code, true)?;
                    (scope.operators, scope.calls) = (operators.clone(), calls.clone());
                    let actual = scope.reference(node, code, true)?;
                    (scope.operators, scope.calls) = (operators, calls);
                    let from = Address::Shared(Arg::parse(&member, code, false)?);
                    backs.push((port.move_position, position, (port.start, port.end), from, to, actual));
                }
                let source = match &port.actual_source {
                    ActualSource::Empty(_)
                        if matches!(
                            node.kind.as_str(),
                            "name" | "index" | "member" | "device_type"
                        ) =>
                    {
                        // The reader has matched a calculated index with the saved temporary, whose
                        // name is all that `actual_operand` would say about it.
                        Expression::Address(if chained::has_calculated_index(node) {
                            scope.reference(node, code, false)?
                        } else {
                            scope
                                .address(node, code, false, Some(&port.actual_operand))?
                                .0
                        })
                    }
                    ActualSource::Empty(_) => scope.source(node, code, "constant", None)?,
                    ActualSource::Writer((position, _, _, _))
                        if *position < binding.frame_start && !inout =>
                    {
                        scope.source(node, code, "temporary", Some(*position))?
                    }
                    _ => return Err("invalid ST nested FB input expression".into()),
                };
                let formal = Arg::parse(&member, code, true)?;
                let element = chained::has_calculated_index(node);
                let written = matches!(&port.actual_source, ActualSource::Writer(_));
                if element || written && code != "Ass" {
                    let to = Address::Shared(formal);
                    let transfer = match source {
                        Expression::Address(from) if element => Transfer::Element {
                            from,
                            to,
                            text: text_capacity()?,
                        },
                        from => Transfer::Value { from, to },
                    };
                    let span = (port.start, port.end);
                    if early.insert(port.move_position, Calculated { span, transfer }).is_some() {
                        return Err("duplicate ST nested FB port position".into());
                    }
                    continue;
                }
                let transfer = if code == "Ass" {
                    Statement::TextMove(
                        Address::Shared(formal),
                        source,
                        port.string_capacity
                            .ok_or("ST FB STRING capacity missing")?,
                    )
                } else {
                    Statement::Move(Address::Shared(formal), source)
                };
                let reverse = if inout {
                    let actual = || scope.address(node, code, true, Some(&port.actual_operand));
                    in_outs.elements.push((None, actual()?.0));
                    let actual = actual()?.0;
                    let formal = Address::Shared(Arg::parse(&member, code, false)?);
                    match port.post_move_position {
                        Some(position) if chained::must_stay(node) => {
                            let transfer = Transfer::Nested { from: formal, to: actual, text: None, inout: true };
                            writebacks.push((position, Calculated { span: (port.start, port.end), transfer }));
                            None
                        }
                        _ => Some(transfer_out(actual, formal)?),
                    }
                } else {
                    None
                };
                (transfer, reverse)
            };
            let moves = if output { &mut after } else { &mut before };
            let span = (port.start, port.end);
            if moves.insert(port.move_position, (span, transfer)).is_some() {
                return Err("duplicate ST nested FB port position".into());
            }
            if let Some((position, transfer)) = port.post_move_position.zip(writeback) {
                if position <= binding.funcall_position
                    || position >= binding.frame_end
                    || after.insert(position, (span, transfer)).is_some()
                {
                    return Err("invalid ST nested FB writeback position".into());
                }
            }
        }
        if let Some(label) = moving.intersection(&structures).next() {
            return Err(format!(
                "ST FB VAR_IN_OUT arguments with a structure and a variable index into the same label are unsupported: {label}"
            ));
        }
        for (input, position, span, from, to, actual) in backs {
            let input = early.range(..input).count();
            in_outs.elements.push((Some(input), actual));
            writebacks.push((position, Calculated { span, transfer: Transfer::Back { from, to, input } }));
        }
        for (position, writeback) in writebacks {
            if position <= binding.funcall_position
                || position >= binding.frame_end
                || late.insert(position, writeback).is_some()
            {
                return Err("invalid ST nested FB writeback position".into());
            }
        }
        let prepared = if ladder {
            let compiler = scope.functions.ladder.as_ref();
            let (Some(compiler), Some(edge)) = (compiler, &mut scope.next_edge) else {
                return Err(format!("ST nested FB body missing: {}", binding.fb_type));
            };
            CallBody::Ladder(compiler.compile(&binding.fb_type, &instance, &arguments, edge, scope.fb_depth + 1)?)
        } else {
            let mut compiler = Compiler::new(&body, scope.labels, scope.functions, scope.call_stack)?;
            compiler.instance = Some((&instance, &body.table));
            compiler.arguments = arguments;
            compiler.fb_depth = scope.fb_depth + 1;
            compiler.next_edge = scope.next_edge;
            let prepared = compiler.compile_body(&body)?;
            scope.next_edge = compiler.next_edge;
            CallBody::St(prepared)
        };
        let after = if whole.is_empty() { Ports::new(after, late) } else { Ports::one_by_one(after, late) };
        Ok(Self {
            direct: whole,
            in_outs,
            before: Ports::new(before, early),
            body: prepared,
            after,
        })
    }

    pub(super) fn run(&self, mem: &mut impl StMemory, edges: &mut [bool]) -> Result<()> {
        let inputs = self.before.prepare(mem, &[])?;
        self.in_outs.check(mem, &inputs)?;
        self.in_outs.check_structures(mem, &inputs)?;
        let outputs = self.after.prepare(mem, &inputs)?;
        self.before.run(inputs, mem, edges, |_, _| Ok(()))?;
        match &self.body {
            CallBody::St(body) => body.run(mem, edges)?,
            CallBody::Ladder(body) => body.run(mem.shared_memory()?, edges)?,
        }
        if self.direct.is_empty() {
            return self.after.run(outputs, mem, edges, |_, _| Ok(()));
        }
        let (cells, structures) = self.direct.cells(mem)?;
        let read = |mem: &Memory| cells.iter().map(|cell| mem.read_transfer(cell)).collect::<Result<Vec<_>>>();
        let read_texts = |mem: &Memory| self.direct.texts.iter().map(|cell| mem.text_storage(cell)).collect::<Result<Vec<_>>>();
        let mut kept = read(mem.shared_memory()?)?;
        let kept_texts = read_texts(mem.shared_memory()?)?;
        self.after.run(outputs, mem, edges, |mem, position| {
            let mem = mem.shared_memory()?;
            let now = read(mem)?;
            // As in the CPU simulator of GX Works3, an output that is copied may end in an array that the body works on:
            // what it writes there stays. The others have not been compared.
            let refused = if self.direct.write_backs.contains(&position) { cells.len() } else { structures };
            let changed = cells.iter().zip(kept.iter().zip(&now)).take(refused).find(|(_, (kept, now))| !same_value(kept, now));
            let texts = read_texts(mem)?;
            let changed_text = self.direct.texts.iter().zip(kept_texts.iter().zip(&texts)).find(|(_, (kept, now))| kept != now);
            let Some(cell) = changed.map(|(cell, _)| cell).or(changed_text.map(|(cell, _)| cell)) else {
                kept = now;
                return Ok(());
            };
            let cell = std::slice::from_ref(cell);
            let name = mem.shared_cell(cell, cell).unwrap_or_default();
            Err(format!("fb_direct_argument_overlap: a macro FB works on {name} itself, and another argument is copied back to it"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Memory;
    use crate::st_expression::BinaryOp;

    const LIST: &str = "_lid/1/1";
    const SPAN: Span = (0, 0);

    fn device(name: &str) -> Address {
        Address::Shared(Arg::parse(name, "A16s", true).unwrap())
    }

    fn element(index: Expression) -> Address {
        Address::Indexed {
            base: LIST.into(),
            code: "A16s",
            index: Box::new(index),
            first: 0,
            count: 10,
        }
    }

    fn next(name: &str) -> Expression {
        Expression::Binary(
            BinaryOp::IntAdd,
            Box::new(Expression::Address(device(name))),
            Box::new(Expression::Literal(Scalar::Int(1))),
        )
    }

    fn set(memory: &mut Memory, address: &Address, value: i64) {
        memory.store(address, Scalar::Int(value)).unwrap();
    }

    /// The body works on D10 to D12 itself and writes 7 to D11. The ports after it are copied back.
    #[test]
    fn a_port_copied_back_must_not_change_what_the_body_works_on() {
        let moves = |list: &[(&str, i64)]| -> BTreeMap<i64, (Span, Statement)> {
            let step = |&(to, value): &(&str, i64)| (SPAN, Statement::Move(device(to), Expression::Literal(Scalar::Int(value))));
            (1..).zip(list.iter().map(step)).collect()
        };
        let run = |after: BTreeMap<i64, (Span, Statement)>, calculated| {
            let mut memory = Memory::default();
            (10..13).for_each(|i| set(&mut memory, &device(&format!("D{i}")), i));
            let cells = (10..13).map(|i| Arg::parse(&format!("D{i}"), "A16s", false).unwrap()).collect();
            let call = Call {
                direct: Direct { structures: vec![whole::WholeCells::fixed(cells).into()], ..Default::default() },
                in_outs: InOuts::default(),
                before: Ports::new(BTreeMap::new(), BTreeMap::new()),
                body: CallBody::St(program(moves(&[("D11", 7)]))),
                after: Ports::one_by_one(after, calculated),
            };
            call.run(&mut memory, &mut []).map(|()| memory.load(&device("D11")).unwrap())
        };
        assert_eq!(run(moves(&[("D9", 1), ("D13", 1)]), BTreeMap::new()), Ok(Scalar::Int(7)));
        let double = Statement::Move(Address::Shared(Arg::parse("D9", "A32s", true).unwrap()), Expression::Literal(Scalar::Int(65536)));
        let transfer = Transfer::Value { from: Expression::Literal(Scalar::Int(3)), to: device("D10") };
        for (after, calculated) in [
            (moves(&[("D11", 11)]), BTreeMap::new()),
            // A later port puts the value back.
            (moves(&[("D11", 11), ("D11", 7)]), BTreeMap::new()),
            // The second word of a double word.
            (BTreeMap::from([(1, (SPAN, double))]), BTreeMap::new()),
            (moves(&[("D20", 1), ("D21", 1)]), BTreeMap::from([(3, Calculated { span: SPAN, transfer })])),
        ] {
            let error = run(after, calculated).unwrap_err();
            assert!(error.contains("fb_direct_argument_overlap"), "{error}");
        }
    }

    /// The body works on LIST itself and writes 7 to LIST[1]. The output copied first changes that to 8, and the
    /// VAR_IN_OUT written back after it is compared with what the output left.
    #[test]
    fn a_write_back_after_a_copied_output_is_compared_with_what_the_output_left() {
        let item = |i| element(Expression::Literal(Scalar::Int(i)));
        let step = |to, value| (SPAN, Statement::Move(to, Expression::Literal(Scalar::Int(value))));
        let shapes = gx3sim_ir::fbd::Aggregates {
            declarations: BTreeMap::from([(LIST.to_owned(), (Some(2), vec![(0, 10)], None))]),
            structures: BTreeMap::new(),
        };
        let run = |to, value| {
            let mut memory = Memory::default();
            (0..10).for_each(|i| set(&mut memory, &item(i), i));
            let call = Call {
                direct: Direct {
                    arrays: vec![AggregateOperand::compile(LIST, "Awa", false, &shapes).unwrap()],
                    write_backs: BTreeSet::from([2]),
                    ..Default::default()
                },
                in_outs: InOuts::default(),
                before: Ports::new(BTreeMap::new(), BTreeMap::new()),
                body: CallBody::St(program(BTreeMap::from([(1, step(item(1), 7))]))),
                after: Ports::one_by_one(BTreeMap::from([(1, step(item(1), 8)), (2, step(to, value))]), BTreeMap::new()),
            };
            call.run(&mut memory, &mut []).map(|()| [item(1), item(2), device("D9")].map(|at| memory.load(&at).unwrap()))
        };
        // Another place, and what the element already has.
        assert_eq!(run(device("D9"), 5), Ok([8, 2, 5].map(Scalar::Int)));
        assert_eq!(run(item(1), 8), Ok([8, 2, 0].map(Scalar::Int)));
        // The element of the output, back to what the body wrote too, and another one.
        for (to, value) in [(item(1), 9), (item(1), 7), (item(2), 5)] {
            let error = run(to, value).unwrap_err();
            assert!(error.contains("fb_direct_argument_overlap"), "{error}");
        }
    }

    /// `Inst(Pos := D1, Value := LIST[Inst.Pos + 1], Other := Inst.Pos + 1)` with Inst.Pos at D0.
    #[test]
    fn calculated_inputs_use_the_values_before_the_ports_are_copied() {
        let mut memory = Memory::default();
        for i in 0..10 {
            set(&mut memory, &element(Expression::Literal(Scalar::Int(i))), 100 + i);
        }
        set(&mut memory, &device("D0"), 2);
        set(&mut memory, &device("D1"), 5);
        let moves = BTreeMap::from([(
            1,
            (SPAN, Statement::Move(device("D0"), Expression::Address(device("D1")))),
        )]);
        let port = |transfer| Calculated { span: SPAN, transfer };
        let ports = Ports::new(
            moves,
            BTreeMap::from([
                (2, port(Transfer::Element { from: element(next("D0")), to: device("D2"), text: None })),
                (3, port(Transfer::Value { from: next("D0"), to: device("D3") })),
            ]),
        );
        let prepared = ports.prepare(&mut memory, &[]).unwrap();
        ports.run(prepared, &mut memory, &mut [], |_, _| Ok(())).unwrap();
        let shown = ["D0", "D2", "D3"].map(|name| memory.load(&device(name)).unwrap());
        assert_eq!(shown, [5, 103, 3].map(Scalar::Int));
    }

    /// `Inst(OutA => LIST[D0 + 1], OutB => LIST[D0])` where the body changes D0 from 4 to 7.
    #[test]
    fn a_calculated_output_index_is_read_before_the_body_and_a_plain_one_after_it() {
        let mut memory = Memory::default();
        set(&mut memory, &device("D0"), 4);
        set(&mut memory, &device("D1"), 11);
        set(&mut memory, &device("D2"), 22);
        let plain = element(Expression::Address(device("D0")));
        let moves = BTreeMap::from([(
            2,
            (SPAN, Statement::Move(plain, Expression::Address(device("D2")))),
        )]);
        let transfer = Transfer::Element { from: device("D1"), to: element(next("D0")), text: None };
        let ports = Ports::new(moves, BTreeMap::from([(1, Calculated { span: SPAN, transfer })]));
        let prepared = ports.prepare(&mut memory, &[]).unwrap();
        set(&mut memory, &device("D0"), 7);
        ports.run(prepared, &mut memory, &mut [], |_, _| Ok(())).unwrap();
        let shown = [5, 7].map(|i| {
            memory.load(&element(Expression::Literal(Scalar::Int(i)))).unwrap()
        });
        assert_eq!(shown, [11, 22].map(Scalar::Int));
    }

    /// `Inst(OutA => LIST[LIST[D0 + 1]], OutB => LIST[LIST[D0]])` where the body changes D0 from 4 to 7
    /// and every element used as an index: only the operation is held from before the call.
    #[test]
    fn an_element_used_as_an_index_is_read_after_the_body_with_its_calculated_index_from_before() {
        let mut memory = Memory::default();
        set(&mut memory, &device("D0"), 4);
        let nested = |index| element(Expression::Address(element(index)));
        let calculated = nested(next("D0"));
        let plain = nested(Expression::Address(device("D0")));
        let held = calculated.calculated_indexes(&mut memory).unwrap();
        assert_eq!(held, [chained::Held::Element(vec![chained::Held::Value(5)])]);
        assert_eq!(plain.calculated_indexes(&mut memory).unwrap(), [chained::Held::Plain]);
        set(&mut memory, &device("D0"), 7);
        for (at, value) in [(5, 1), (7, 2), (8, 3)] {
            set(&mut memory, &element(Expression::Literal(Scalar::Int(at))), value);
        }
        let name = |arg: Arg| arg.label_name().map(str::to_owned);
        let after = calculated.element_with(&mut memory, &held).unwrap();
        assert_eq!(name(after), Some(crate::memory::element_key(LIST, 1)));
        let after = plain.element_with(&mut memory, &[chained::Held::Plain]).unwrap();
        assert_eq!(name(after), Some(crate::memory::element_key(LIST, 2)));
    }

    /// `Inst(A := LIST[D0 + 1], B := LIST[D1 + 1])`, `Inst(A := LIST[D0 + 1], B := LIST[5])` and the like.
    #[test]
    fn in_out_arguments_with_a_calculated_index_must_not_overlap() {
        let mut memory = Memory::default();
        let calculated = |name| Transfer::Element { from: element(next(name)), to: device("D9"), text: None };
        let mut check = |second: i64, other: Option<i64>, arrays: Vec<String>| {
            set(&mut memory, &device("D0"), 4);
            set(&mut memory, &device("D1"), second);
            let ports = BTreeMap::from([
                (1, Calculated { span: SPAN, transfer: calculated("D0") }),
                (2, Calculated { span: SPAN, transfer: calculated("D1") }),
            ]);
            let inputs = Ports::new(BTreeMap::new(), ports).prepare(&mut memory, &[]).unwrap();
            let mut elements = vec![(Some(0), element(next("D0"))), (Some(1), element(next("D1")))];
            elements.extend(other.map(|i| (None, element(Expression::Literal(Scalar::Int(i))))));
            InOuts { elements, arrays, ..InOuts::default() }.check(&mut memory, &inputs)
        };
        assert!(check(6, None, vec![]).is_ok());
        assert!(check(4, None, vec![]).unwrap_err().starts_with("fb_in_out_overlap"));
        assert!(check(6, Some(8), vec![]).is_ok());
        assert!(check(6, Some(5), vec![]).unwrap_err().starts_with("fb_in_out_overlap"));
        assert!(check(6, None, vec!["l{id=_lid/1/10}".into()]).is_ok());
        assert!(check(6, None, vec![format!("l{{id={LIST}}}")]).is_err());
    }

    /// `Inst(A := STORE[1], B := STORE[2])`, `Inst(A := STORE[1], B := STORE[1].ID)` and the like.
    #[test]
    fn a_structure_and_another_in_out_argument_must_not_overlap() {
        let member = |i: i32, row: i32| {
            Arg::parse(&format!("I{{b=A{{a=l{{id=_lid/2/1}}:i=[c{{s=K_1:v={i}:t={i}:si=s}}]}}:m=pl{{id=_lid/3/{row}}}}}"), "A16", true).unwrap()
        };
        let bit = |i: i32, row: i32| {
            Arg::parse(&format!("M{{b=I{{b=A{{a=l{{id=_lid/2/1}}:i=[c{{s=K_1:v={i}:t={i}:si=s}}]}}:m=pl{{id=_lid/3/{row}}}}}:m=c{{s=Dots:v=3}}}}"), "Abl", true).unwrap()
        };
        let whole = |i: i32| Arc::new(whole::WholeCells::fixed(vec![member(i, 1), member(i, 2)]));
        let check = |structures: Vec<Arc<whole::WholeCells>>, scalars: Vec<Arg>| {
            let elements = scalars.into_iter().map(|cell| (None, Address::Shared(cell))).collect();
            InOuts { elements, structures, ..InOuts::default() }.check_structures(&mut Memory::default(), &[])
        };
        assert!(check(vec![whole(1), whole(2)], vec![]).is_ok());
        assert!(check(vec![whole(1)], vec![member(2, 1), member(2, 1)]).is_ok());
        // `Inst(A := STORE[1], B := STORE[D0 + 1].ID)`: the element is the one before the call.
        let calculated = |i| {
            let from = Address::Shared(member(i, 1));
            let port = Calculated { span: SPAN, transfer: Transfer::Element { from, to: device("D9"), text: None } };
            let mut memory = Memory::default();
            set(&mut memory, &Address::Shared(member(i, 1)), 7);
            let inputs = Ports::new(BTreeMap::new(), BTreeMap::from([(1, port)])).prepare(&mut memory, &[]).unwrap();
            let in_outs = InOuts {
                elements: vec![(Some(0), Address::Shared(member(i, 1)))],
                structures: vec![whole(1)],
                ..InOuts::default()
            };
            in_outs.check(&mut memory, &inputs).and_then(|()| in_outs.check_structures(&mut memory, &inputs))
        };
        assert!(calculated(2).is_ok());
        assert!(calculated(1).unwrap_err().starts_with("fb_in_out_overlap"));
        // A variable index may name another element after the body has run.
        let index = |kind: &str| StNode { kind: kind.into(), start: 0, end: 1, value: "Pos".into(), children: vec![] };
        assert!(moves(&index("name")) && moves(&index("member")));
        assert!(!moves(&index("number")) && !moves(&index("binary")));
        for overlapping in [
            check(vec![whole(1), whole(1)], vec![]),
            check(vec![whole(1), whole(2)], vec![member(2, 2)]),
            check(vec![whole(1)], vec![bit(1, 2)]),
            // A part of the other structure.
            check(vec![whole(1), whole::WholeCells::fixed(vec![member(1, 2)]).into()], vec![]),
        ] {
            assert!(overlapping.unwrap_err().starts_with("fb_in_out_overlap"));
        }
    }

    /// `Inst(A => LIST[2], B => LIST[LIST[2]])` with LIST[2] = 3 and the ports at D1 and D2, B also as a
    /// VAR_IN_OUT: the element of B must stay the same, for an output from the time it is written.
    #[test]
    fn an_argument_must_not_move_with_an_element_used_as_its_index() {
        let at = |i| element(Expression::Literal(Scalar::Int(i)));
        let run = |inout: bool, write_position: i64, body: i64, first: i64| {
            let mut memory = Memory::default();
            set(&mut memory, &at(2), 3);
            let to = element(Expression::Address(at(2)));
            let transfer = Transfer::Nested { from: device("D2"), to, text: None, inout };
            let write = Statement::Move(at(2), Expression::Address(device("D1")));
            let after = Ports::new(
                BTreeMap::from([(write_position, (SPAN, write))]),
                BTreeMap::from([(2, Calculated { span: SPAN, transfer })]),
            );
            let prepared = after.prepare(&mut memory, &[]).unwrap();
            set(&mut memory, &at(2), body);
            set(&mut memory, &device("D1"), first);
            set(&mut memory, &device("D2"), 140);
            after.run(prepared, &mut memory, &mut [], |_, _| Ok(())).map(|()| [3, 4].map(|i| memory.load(&at(i)).unwrap()))
        };
        let moved = |result: Result<_>| result.unwrap_err().starts_with("fb_argument_moved");
        for (inout, write_position) in [(true, 1), (true, 3), (false, 1), (false, 3)] {
            assert_eq!(run(inout, write_position, 3, 3).unwrap(), [140, 0].map(Scalar::Int));
            assert!(run(inout, write_position, 3, 10).unwrap_err().contains("index_out_of_range"));
        }
        assert!(moved(run(true, 1, 3, 4)) && moved(run(true, 3, 3, 4)));
        assert!(moved(run(true, 1, 4, 4)) && moved(run(true, 3, 4, 4)));
        // The body or an earlier output may change the index of an output, a later one may not.
        assert_eq!(run(false, 1, 3, 4).unwrap(), [0, 140].map(Scalar::Int));
        assert_eq!(run(false, 3, 4, 4).unwrap(), [0, 140].map(Scalar::Int));
        assert!(moved(run(false, 3, 3, 4)));
    }

    /// A calculated index that failed and was skipped leaves the later ports to be compared.
    #[test]
    fn a_skipped_in_out_argument_does_not_end_the_overlap_check() {
        let mut memory = Memory::default();
        let mut check = |second: i64, third: i64| {
            let index = |i| Prepared::Element { from: vec![chained::Held::Value(i)], to: vec![] };
            let inputs = [Prepared::Skipped, index(second), index(third)];
            let elements = (0..3).map(|input| (Some(input), element(next("D0")))).collect();
            InOuts { elements, ..InOuts::default() }.check(&mut memory, &inputs)
        };
        assert!(check(5, 6).is_ok());
        assert!(check(5, 5).unwrap_err().starts_with("fb_in_out_overlap"));
    }

    /// `Inst(IO := LIST[D0 + 1])` where the body changes D0 from 4 to 7: LIST[5] goes in and comes back.
    #[test]
    fn a_calculated_in_out_index_names_one_element_both_ways() {
        let mut memory = Memory::default();
        for i in 0..10 {
            set(&mut memory, &element(Expression::Literal(Scalar::Int(i))), 100 + i);
        }
        set(&mut memory, &device("D0"), 4);
        let ports = |position, transfer| {
            Ports::new(BTreeMap::new(), BTreeMap::from([(position, Calculated { span: SPAN, transfer })]))
        };
        let before = ports(1, Transfer::Element { from: element(next("D0")), to: device("D1"), text: None });
        let after = ports(2, Transfer::Back { from: device("D1"), to: element(next("D0")), input: 0 });
        let inputs = before.prepare(&mut memory, &[]).unwrap();
        let outputs = after.prepare(&mut memory, &inputs).unwrap();
        before.run(inputs, &mut memory, &mut [], |_, _| Ok(())).unwrap();
        assert_eq!(memory.load(&device("D1")).unwrap(), Scalar::Int(105));
        set(&mut memory, &device("D0"), 7);
        set(&mut memory, &device("D1"), 33);
        after.run(outputs, &mut memory, &mut [], |_, _| Ok(())).unwrap();
        let shown = [5, 8].map(|i| memory.load(&element(Expression::Literal(Scalar::Int(i)))).unwrap());
        assert_eq!(shown, [33, 108].map(Scalar::Int));
    }
}
