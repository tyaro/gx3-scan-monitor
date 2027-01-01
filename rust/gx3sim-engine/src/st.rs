//! Prepared ST program statements over the same memory as LD/FBD. All name
//! lookups and checks of source ranges against saved MIL happen at compile time.
pub(crate) mod bit_array;
mod case;
mod clock;
mod control;
pub(crate) mod chained;
mod for_loop;
pub(crate) mod frame;
mod native_fb;
pub(crate) mod order;
mod project_fb;
mod timer_coil;
pub(crate) mod whole;
use crate::fb::bind_operand;
use crate::fc_trace;
use crate::memory::{element_key, is_saved_element, Arg, Scalar};
use crate::real::Real32;
use crate::st_expression::Expression;
use frame::{Address, Functions, StMemory};
use gx3sim_ir::fbd::StContext;
use gx3sim_ir::st::{
    StAssignmentBinding, StBody, StCallBinding, StConditionBinding, StNode, StOperatorBinding,
    StSheet,
};
use gx3sim_ir::{LabelShape, LabelShapes};
use std::collections::{BTreeMap, HashMap};

type Result<T> = std::result::Result<T, String>;
type Span = (i64, i64);
pub(crate) const LOOP_LIMIT: usize = 100_000;

fn array_element_code(declaration: Option<i64>, code: &str) -> Option<&'static str> {
    match (declaration, code) {
        (Some(1), "Abl") => Some("Abl"),
        (Some(6), "Ar32") => Some("Ar32"),
        (Some(2 | 4), "A16") => Some("A16"),
        (Some(2), "A16u") => Some("A16u"),
        (Some(3), "A32") => Some("A32"),
        (Some(3), "A32u") => Some("A32u"),
        (Some(7), "Ar64") => Some("Ar64"),
        (Some(4), "A16s") => Some("A16s"),
        (Some(5), "A32s") => Some("A32s"),
        (Some(5), "A32") => Some("A32"),
        (Some(9), "Ass") => Some("Ass"),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Next,
    Exit,
    Return,
}

enum Statement {
    /// Calls that may change what the rest of the statement reads, in the saved order, and then the statement.
    Ordered(Vec<order::Step>, Box<Statement>),
    ProjectFb(Box<project_fb::Call>),
    Aggregate(Box<crate::fbd_aggregate::AggregateMove>),
    TextArray(Box<project_fb::TextArrayMove>),
    Whole(Box<whole::WholeMove>),
    BitArray(Box<bit_array::Call>),
    BlockTransfer(Box<chained::BlockTransfer>),
    ClockRead(Box<clock::ClockRead>),
    TimerCoil(Box<timer_coil::TimerCoil>),
    Control(Box<control::Control>),
    TextMove(Address, Expression, usize),
    Library(Box<native_fb::Call>),
    Exit,
    Return,
    Repeat {
        condition: Expression,
        body: StProgram,
    },
    Move(Address, Expression),
    Convert {
        source: Expression,
        target: Address,
        conversion: Transfer,
    },
    PulseMove {
        enable: Address,
        source: Address,
        target: Address,
        edge: usize,
    },
    BitOutput {
        source: Expression,
        target: Address,
        action: BitAction,
    },
    Interrupts {
        condition: Expression,
        enable: bool,
    },
    WordCase(case::WordCase),
    For(Box<for_loop::WordLoop>),
    Elided,
    If {
        branches: Vec<(Expression, StProgram)>,
        otherwise: StProgram,
    },
    While {
        condition: Expression,
        body: StProgram,
    },
}

enum Transfer {
    WidenUnsigned,
    Narrow,
    SignedWord,
    RealToWord,
}

enum BitAction {
    /// RST of a number.
    Zero,
    Pulse(usize),
    Set(bool),
}

/// Whether a RETURN is in the statement.
pub(crate) fn returns(node: &StNode) -> bool {
    node.kind == "return" || node.children.iter().any(returns)
}

#[derive(Default)]
pub(crate) struct StProgram {
    statements: Vec<Statement>,
    positions: Vec<Span>,
    block_span: Option<Span>,
    /// Set on the whole body of a POU, to name the line where a scan stops.
    source: Option<Source>,
}

/// The POU name and the character offset of each of its lines.
struct Source {
    name: String,
    lines: Vec<i64>,
}

thread_local! {
    /// The start of the innermost statement whose error is on its way out of its POU. It is only
    /// touched when a statement fails, so a scan without errors pays nothing for it.
    static FAILED: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// Remember where an error happened, unless a statement inside this one already did.
fn failed_at(span: Option<Span>) {
    if FAILED.get().is_none() {
        FAILED.set(span.map(|(start, _)| start));
    }
}

impl Source {
    /// `MAIN 3行目: reason`. In a nested call the caller's own line comes first.
    fn locate(&self, reason: String) -> String {
        match FAILED.take().and_then(|offset| gx3sim_ir::st::line_at(&self.lines, offset)) {
            Some(line) => format!("{} {line}行目: {reason}", self.name),
            None => reason,
        }
    }
}

pub(crate) enum ProjectCalls<'a, 'ir> {
    Scheduled(&'a mut crate::fb::Compiler<'ir>),
    Inline {
        compiler: Option<&'a mut crate::fb::Compiler<'ir>>,
        enclosing: Option<(&'a str, &'a str)>,
    },
}

impl StProgram {
    pub(crate) fn compile(
        sheet: &StSheet,
        labels: &LabelShapes,
        next_edge: &mut usize,
        section: Option<&gx3sim_ir::fbd::FbdSection>,
        mut calls: ProjectCalls<'_, '_>,
    ) -> Result<Self> {
        let body = sheet.body.as_ref().ok_or_else(|| {
            format!(
                "ST sheet {:?}: {}",
                sheet.key,
                sheet.stop.as_deref().unwrap_or("st_body_unavailable")
            )
        })?;
        let mut functions = Functions::new(section.map(|s| &s.st));
        functions.section = section;
        functions.ladder = match &calls {
            ProjectCalls::Scheduled(compiler) => Some(compiler.ladder()),
            ProjectCalls::Inline { compiler, .. } => compiler.as_ref().map(|compiler| compiler.ladder()),
        };
        if let Some(bindings) = &body.calls {
            for call in &bindings.calls {
                if call.callee_origin != "project"
                    || functions.compiled.contains_key(&call.callee_pou)
                {
                    continue;
                }
                let compiled = if let Some((section, body)) =
                    section.and_then(|s| s.functions.get(&call.callee_pou).map(|body| (s, body)))
                {
                    if body.table != call.callee_table
                        || !body.name.eq_ignore_ascii_case(&call.callee)
                    {
                        return Err(format!("ST function declaration differs: {}", call.callee));
                    }
                    let compiler = match &mut calls {
                        ProjectCalls::Scheduled(compiler) => Some(&mut **compiler),
                        ProjectCalls::Inline { compiler, .. } => compiler.as_deref_mut(),
                    };
                    Some(crate::fb::FunctionBody::Fbd(
                        crate::fbd::UserFunction::compile(
                            &call.callee_pou,
                            body,
                            labels,
                            section,
                            0,
                            &mut crate::fbd::CompileContext::Standalone(compiler),
                        )?,
                    ))
                } else {
                    match &mut calls {
                        ProjectCalls::Scheduled(compiler)
                            if section
                                .is_some_and(|s| s.ld_functions.contains_key(&call.callee_pou)) =>
                        {
                            Some(crate::fb::FunctionBody::Ld(
                                compiler
                                    .compile_ld_function(&call.callee_pou, &call.callee_table)?,
                            ))
                        }
                        _ => None,
                    }
                };
                if let Some(body) = compiled {
                    functions.compiled.insert(
                        call.callee_pou.clone(),
                        (call.callee_table.clone(), std::sync::Arc::new(body)),
                    );
                }
            }
        }
        let mut compiler = Compiler::new(body, labels, &functions, &[])?;
        if let ProjectCalls::Inline {
            enclosing: Some((table, instance)),
            ..
        } = calls
        {
            if body.table != table {
                return Err("inline ST has a different FB declaration table".into());
            }
            compiler.instance = Some((instance, table));
        }
        compiler.next_edge = Some(*next_edge);
        let result = compiler.compile_body(body)?;
        *next_edge = compiler.next_edge.unwrap();
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compile_instance(
        body: &StBody,
        labels: &LabelShapes,
        instance: &str,
        next_edge: &mut usize,
        section: &gx3sim_ir::fbd::FbdSection,
        ladder: crate::fb::Ladder<'_>,
        arguments: BTreeMap<i64, String>,
        depth: usize,
    ) -> Result<Self> {
        let mut functions = Functions::new(Some(&section.st));
        functions.section = Some(section);
        functions.ladder = Some(ladder);
        let mut compiler = Compiler::new(body, labels, &functions, &[])?;
        compiler.instance = Some((instance, &body.table));
        compiler.arguments = arguments;
        compiler.fb_depth = depth;
        compiler.next_edge = Some(*next_edge);
        let result = compiler.compile_body(body)?;
        *next_edge = compiler.next_edge.unwrap();
        Ok(result)
    }

    pub(crate) fn compile_function(
        body: &StBody,
        labels: &LabelShapes,
        classes: &[(i64, String)],
        writes: &[(i64, String)],
        context: Option<&StContext>,
    ) -> Result<Self> {
        let functions = Functions::new(context);
        let mut compiler = Compiler::new(body, labels, &functions, &[])?;
        for (row, class) in classes {
            if (class.eq_ignore_ascii_case("VAR_INPUT") || class.eq_ignore_ascii_case("VAR_IN_OUT"))
                && !writes.iter().any(|(actual, _)| actual == row)
            {
                return Err(format!("unsupported ST function unbound input {row}"));
            }
        }
        compiler.compile_body(body)
    }

    pub(crate) fn run(&self, mem: &mut impl StMemory, edges: &mut [bool]) -> Result<()> {
        self.run_traced(mem, edges, None)
    }

    pub(crate) fn run_traced(
        &self,
        mem: &mut impl StMemory,
        edges: &mut [bool],
        trace: Option<usize>,
    ) -> Result<()> {
        let flow = fc_trace::with_call(trace, || self.run_block(mem, edges)).map_err(|reason| {
            match &self.source {
                Some(source) => source.locate(reason),
                // The ports of an FB call, whose statements lie in the calling POU.
                None => reason,
            }
        });
        match flow? {
            Flow::Next | Flow::Return => Ok(()),
            Flow::Exit => Err("EXIT outside ST loop".into()),
        }
    }

    fn run_block(&self, mem: &mut impl StMemory, edges: &mut [bool]) -> Result<Flow> {
        for (index, statement) in self.statements.iter().enumerate() {
            let mut execute = || -> Result<Flow> {
                let statement = match statement {
                    Statement::Ordered(steps, statement) => {
                        order::run(steps, mem)?;
                        statement.as_ref()
                    }
                    statement => statement,
                };
                Ok(match statement {
                    Statement::Ordered(..) => return Err("nested ST order".into()),
                    Statement::ProjectFb(call) => {
                        call.run(mem, edges)?;
                        Flow::Next
                    }
                    Statement::Aggregate(transfer) => {
                        transfer.run(mem.shared_memory()?)?;
                        Flow::Next
                    }
                    Statement::TextArray(transfer) => {
                        transfer.run(mem.shared_memory()?)?;
                        Flow::Next
                    }
                    Statement::Whole(transfer) => {
                        transfer.run(mem)?;
                        Flow::Next
                    }
                    Statement::BitArray(call) => {
                        call.run(mem)?;
                        Flow::Next
                    }
                    Statement::BlockTransfer(call) => {
                        call.run(mem)?;
                        Flow::Next
                    }
                    Statement::TimerCoil(call) => {
                        call.run(mem)?;
                        Flow::Next
                    }
                    Statement::Control(call) => {
                        call.run(mem)?;
                        Flow::Next
                    }
                    Statement::ClockRead(call) => {
                        call.run(mem)?;
                        Flow::Next
                    }
                    Statement::Library(call) => {
                        call.run(mem)?;
                        Flow::Next
                    }
                    Statement::Exit => {
                        fc_trace::branch("EXIT", "taken", None, None);
                        Flow::Exit
                    }
                    Statement::Return => {
                        fc_trace::branch("RETURN", "taken", None, None);
                        Flow::Return
                    }
                    Statement::TextMove(target, source, capacity) => {
                        fc_trace::observe_write(
                            mem,
                            |mem| fc_trace::Reading::text(mem.load_text(target)),
                            |mem| source.store_text(target, mem, *capacity),
                        )?;
                        Flow::Next
                    }
                    Statement::Move(target, Expression::Address(source)) => {
                        mem.copy_value(source, target)?;
                        Flow::Next
                    }
                    Statement::Move(target, source) => {
                        source.assign(mem, target)?;
                        Flow::Next
                    }
                    Statement::Convert {
                        source,
                        target,
                        conversion,
                    } => {
                        let input = source.read(mem)?;
                        let value = match conversion {
                            Transfer::WidenUnsigned => Scalar::LongReal(input.integer()? as f64),
                            Transfer::Narrow => Scalar::Float(Real32::new(input.long_real()?)?),
                            Transfer::SignedWord => {
                                Scalar::Float(Real32::new(f64::from(input.integer()? as i16))?)
                            }
                            Transfer::RealToWord => {
                                Scalar::Int(i64::from(input.real()?.to_signed("A16s")? as u16))
                            }
                        };
                        mem.store(target, value)?;
                        Flow::Next
                    }
                    Statement::PulseMove {
                        enable,
                        source,
                        target,
                        edge,
                    } => {
                        // The call's two MIL input moves precede its edge check.
                        let enabled = mem.load(enable)?.bit()?;
                        let value = mem.load(source)?;
                        let previous = std::mem::replace(&mut edges[*edge], enabled);
                        if enabled && !previous {
                            mem.store(target, value)?;
                        }
                        Flow::Next
                    }
                    Statement::BitOutput {
                        source,
                        target,
                        action,
                    } => {
                        let current = source.read(mem)?.bit()?;
                        match action {
                            BitAction::Pulse(edge) => {
                                let previous = std::mem::replace(&mut edges[*edge], current);
                                mem.store(target, Scalar::Bool(current && !previous))?;
                            }
                            BitAction::Set(on) if current => {
                                mem.store(target, Scalar::Bool(*on))?
                            }
                            BitAction::Zero if current => mem.store(target, Scalar::Int(0))?,
                            BitAction::Set(_) | BitAction::Zero => {}
                        }
                        Flow::Next
                    }
                    Statement::Interrupts { condition, enable } => {
                        if condition.read(mem)?.bit()? {
                            mem.shared_memory()?.interrupts_enabled = *enable;
                        }
                        Flow::Next
                    }
                    Statement::WordCase(case) => case.run(mem, edges)?,
                    Statement::For(sequence) => sequence.run(mem, edges)?,
                    Statement::Elided => Flow::Next,
                    Statement::If {
                        branches,
                        otherwise,
                    } => {
                        let mut chosen = otherwise;
                        let mut taken = false;
                        for (arm, (condition, branch)) in branches.iter().enumerate() {
                            let matched = condition
                                .read(mem)
                                .and_then(|value| value.bit())
                                .inspect_err(|_| failed_at(branch.block_span))?;
                            fc_trace::statement(branch.block_span, || {
                                fc_trace::branch(
                                    "IF",
                                    if matched { "taken" } else { "false" },
                                    Some(arm + 1),
                                    None,
                                )
                            });
                            if matched {
                                chosen = branch;
                                taken = true;
                                break;
                            }
                        }
                        if !taken {
                            fc_trace::statement(
                                otherwise.block_span.or(self.positions.get(index).copied()),
                                || {
                                    fc_trace::branch(
                                        "IF",
                                        if otherwise.block_span.is_some()
                                            || !otherwise.statements.is_empty()
                                        {
                                            "else"
                                        } else {
                                            "no_match"
                                        },
                                        None,
                                        None,
                                    )
                                },
                            );
                        }
                        chosen.run_block(mem, edges)?
                    }
                    Statement::While { condition, body } => {
                        run_loop(condition, body, false, mem, edges)?
                    }
                    Statement::Repeat { condition, body } => {
                        run_loop(condition, body, true, mem, edges)?
                    }
                })
            };
            let flow = match fc_trace::statement(self.positions.get(index).copied(), &mut execute) {
                Ok(flow) => flow,
                Err(error) if mem.skip_operation_error(&error, index + 1) => {
                    FAILED.set(None);
                    continue;
                }
                Err(error) => {
                    failed_at(self.positions.get(index).copied());
                    return Err(error);
                }
            };
            if flow != Flow::Next {
                return Ok(flow);
            }
        }
        Ok(Flow::Next)
    }
}

fn run_loop(
    condition: &Expression,
    body: &StProgram,
    repeat: bool,
    mem: &mut impl StMemory,
    edges: &mut [bool],
) -> Result<Flow> {
    for _ in 0..LOOP_LIMIT {
        if !repeat {
            let matched = condition.read(mem)?.bit()?;
            fc_trace::branch("WHILE", if matched { "enter" } else { "end" }, None, None);
            if !matched {
                return Ok(Flow::Next);
            }
        } else {
            fc_trace::branch("REPEAT", "enter", None, None);
        }
        match body.run_block(mem, edges)? {
            Flow::Return => return Ok(Flow::Return),
            Flow::Exit => {
                fc_trace::branch(if repeat { "REPEAT" } else { "WHILE" }, "exit", None, None);
                return Ok(Flow::Next);
            }
            Flow::Next => {}
        }
        if repeat {
            let matched = condition.read(mem)?.bit()?;
            fc_trace::branch("UNTIL", if matched { "true" } else { "false" }, None, None);
            if matched {
                return Ok(Flow::Next);
            }
        }
    }
    let kind = if repeat { "REPEAT" } else { "WHILE" };
    Err(format!("loop_limit: {kind} {LOOP_LIMIT}"))
}

impl Compiler<'_> {
    fn compile_body(&mut self, body: &StBody) -> Result<StProgram> {
        let mut result = self.statements(&body.statements).map_err(|reason| {
            match self.failed.and_then(|offset| body.line(offset)) {
                Some(line) => format!("{} {line}行目: {reason}", body.name),
                None => format!("{}: {reason}", body.name),
            }
        })?;
        if !self.moves.is_empty()
            || !self.conditions.is_empty()
            || !self.operators.is_empty()
            || !self.calls.is_empty()
            || !self.transfers.is_empty()
            || !self.constructs.is_empty()
        {
            return Err(format!("{}: unused ST binding", body.name));
        }
        result.source = Some(Source { name: body.name.clone(), lines: body.lines.clone() });
        Ok(result)
    }
}

pub(crate) struct Compiler<'a> {
    functions: &'a Functions<'a>,
    call_stack: &'a [String],
    fb_depth: usize,
    // The Python leaf resolver checks the recorded device span before label spans.
    names: HashMap<Span, (&'a str, &'static str)>,
    moves: HashMap<Span, &'a StAssignmentBinding>,
    conditions: HashMap<Span, &'a StConditionBinding>,
    operators: HashMap<Span, &'a StOperatorBinding>,
    calls: HashMap<Span, &'a StCallBinding>,
    transfers: HashMap<Span, &'a gx3sim_ir::st::StControlTransfer>,
    constructs: HashMap<Span, &'a gx3sim_ir::st::StConstructBinding>,
    instance: Option<(&'a str, &'a str)>,
    /// In the body of a macro type FB, the operands of the call by declaration row.
    arguments: BTreeMap<i64, String>,
    next_edge: Option<usize>,
    /// Where the innermost statement that could not be compiled begins.
    failed: Option<i64>,
    order: order::Slots,
    labels: &'a LabelShapes,
    arrays: &'a BTreeMap<String, LabelShape>,
    string32_labels: &'a [String],
    string_limits: &'a BTreeMap<String, usize>,
}

impl<'a> Compiler<'a> {
    fn new(
        body: &'a StBody,
        labels: &'a LabelShapes,
        functions: &'a Functions<'a>,
        call_stack: &'a [String],
    ) -> Result<Self> {
        let operators = &body.operators;
        let has_statements = body.statements.iter().any(|node| node.kind != "empty");
        if has_statements && operators.status != "bound" {
            return Err(format!(
                "unsupported ST operator binding status {}",
                operators.status
            ));
        }
        if !operators.construct_operations.is_empty() {
            return Err("unsupported ST operator/construct binding".into());
        }
        if let Some(calls) = &body.calls {
            if !calls.implicit_calls.is_empty() || !calls.implicit_frames.is_empty() {
                return Err("unsupported ST call or temporary".into());
            }
        }
        let mut compiler = Self {
            functions,
            call_stack,
            fb_depth: 0,
            names: HashMap::new(),
            moves: HashMap::new(),
            conditions: HashMap::new(),
            operators: HashMap::new(),
            calls: HashMap::new(),
            transfers: HashMap::new(),
            constructs: HashMap::new(),
            instance: None,
            arguments: BTreeMap::new(),
            next_edge: None,
            failed: None,
            order: Default::default(),
            labels,
            arrays: &body.shapes,
            string32_labels: &body.string32_labels,
            string_limits: &body.string_limits,
        };
        for (table, kind) in [
            (&body.labels, "label"),
            (&body.members, "member"),
            (&body.devices, "device"),
        ] {
            for (start, end, operand) in table {
                compiler
                    .names
                    .insert((*start, *end), (operand.as_str(), kind));
            }
        }
        for binding in &operators.constructs {
            if !matches!(
                binding.role.as_str(),
                "case_label" | "for_step" | "for_limit"
            ) || compiler
                .constructs
                .insert((binding.start, binding.end), binding)
                .is_some()
            {
                return Err(format!(
                    "unsupported or duplicate ST construct {}",
                    binding.role
                ));
            }
        }
        for binding in &operators.assignments {
            if compiler
                .moves
                .insert((binding.start, binding.end), binding)
                .is_some()
            {
                return Err("duplicate ST assignment binding".into());
            }
        }
        for binding in &operators.operators {
            if compiler
                .operators
                .insert((binding.start, binding.end), binding)
                .is_some()
            {
                return Err("duplicate ST operator binding".into());
            }
        }
        if let Some(calls) = &body.calls {
            for binding in &calls.calls {
                if compiler
                    .calls
                    .insert((binding.start, binding.end), binding)
                    .is_some()
                {
                    return Err("duplicate ST call binding".into());
                }
            }
        }
        if let Some(control) = &operators.control {
            if has_statements && (control.status != "bound" || control.accumulator.status != "on")
                || !control.accumulator.conditional.is_empty()
            {
                return Err("unsupported ST accumulator state".into());
            }
            for binding in &control.transfers {
                if !matches!(binding.role.as_str(), "case_selector" | "for_init")
                    || compiler
                        .transfers
                        .insert((binding.start, binding.end), binding)
                        .is_some()
                {
                    return Err(format!(
                        "unsupported or duplicate ST control transfer {}",
                        binding.role
                    ));
                }
            }
            for binding in &control.conditions {
                if compiler
                    .conditions
                    .insert((binding.start, binding.end), binding)
                    .is_some()
                {
                    return Err("duplicate ST condition binding".into());
                }
            }
        }
        Ok(compiler)
    }

    fn statements(&mut self, nodes: &[StNode]) -> Result<StProgram> {
        let mut statements = Vec::new();
        let mut positions = Vec::new();
        for node in nodes {
            if node.kind == "empty" && node.children.is_empty() {
                continue;
            }
            let statement = self.statement(node).inspect_err(|_| {
                self.failed.get_or_insert(node.start);
            })?;
            statements.push(statement);
            positions.push((node.start, node.end));
        }
        Ok(StProgram {
            statements,
            positions,
            block_span: None,
            source: None,
        })
    }

    fn statement(&mut self, node: &StNode) -> Result<Statement> {
        let (source, own_call) = match (node.kind.as_str(), node.children.as_slice()) {
            ("assign", [_, source]) => (Some(crate::st_expression::strip_parens(source)?), None),
            ("call_statement", [call]) => (None, Some(call)),
            _ => return self.unordered_statement(node),
        };
        if !self.changes_operands(node, own_call)? {
            return self.unordered_statement(node);
        }
        self.begin_order(source);
        let statement = self.unordered_statement(node);
        let steps = self.end_order();
        let (statement, steps) = (statement?, steps?);
        Ok(if steps.is_empty() { statement } else { Statement::Ordered(steps, Box::new(statement)) })
    }

    fn unordered_statement(&mut self, node: &StNode) -> Result<Statement> {
        Ok(match node.kind.as_str() {
            "assign" => self.assignment(node)?,
            "if" => self.if_statement(node)?,
            "call_statement" => self.call_statement(node)?,
            "case" => Statement::WordCase(self.word_case(node)?),
            "for" => Statement::For(Box::new(self.word_loop(node)?)),
            "exit" if node.children.is_empty() => Statement::Exit,
            "return" if node.children.is_empty() => Statement::Return,
            "repeat" => {
                let [block, until] = node.children.as_slice() else {
                    return Err("invalid ST REPEAT".into());
                };
                Statement::Repeat {
                    body: self.block(block)?,
                    condition: self.condition(node, "repeat", until)?,
                }
            }
            "while" => self.while_statement(node)?,
            _ => {
                return Err(format!(
                    "unsupported ST statement {} at {}..{}",
                    node.kind, node.start, node.end
                ))
            }
        })
    }

    fn assignment(&mut self, node: &StNode) -> Result<Statement> {
        let binding = self
            .moves
            .remove(&(node.start, node.end))
            .ok_or("assignment_unbound")?;
        let [target, source] = node.children.as_slice() else {
            return Err("invalid ST assignment".into());
        };
        if binding.source_kind == "bit_array" {
            let call = self
                .calls
                .remove(&(source.start, source.end))
                .ok_or("ST bit array call unbound")?;
            return Ok(Statement::BitArray(Box::new(bit_array::Call::compile(
                self, binding, node, target, source, call,
            )?)));
        }
        if let ("transfer", "MOV", [src, dest]) =
            (binding.status.as_str(), binding.operation.as_str(), binding.operand_types.as_slice())
        {
            if whole::is_whole(src) && src == dest {
                return Ok(Statement::Whole(Box::new(self.whole_assignment(target, source, src)?)));
            }
        }
        let (code, source) = match (binding.status.as_str(), binding.operand_types.as_slice()) {
            ("elided", [])
                if binding.operation.is_empty()
                    && binding.position == 0
                    && target.kind == "name"
                    && source.kind == "name"
                    && self.name_binding(target)? == self.name_binding(source)? =>
            {
                return Ok(Statement::Elided);
            }
            ("transfer", [src, dest]) if binding.operation == "MOV" && src == dest => {
                if source.kind == "call" {
                    let call = self
                        .calls
                        .get(&(source.start, source.end))
                        .ok_or("ST call binding missing")?;
                    if binding.source_kind == "call_result" {
                        let [(pos, operand)] = call.result_reads.as_slice() else {
                            return Err("ST direct call result missing".into());
                        };
                        if *pos != binding.position
                            || !call.result_uses.is_empty()
                            || call.result_types.as_slice() != [binding.operand_types.as_slice()]
                        {
                            return Err("ST direct call result differs from assignment".into());
                        }
                        if chained::index_nodes(target).is_some() {
                            if self.name_binding(target)?.0 != operand {
                                return Err("ST direct call result differs from assignment".into());
                            }
                        } else if let ("index", [_, index]) = (target.kind.as_str(), target.children.as_slice()) {
                            if !matches!(index.kind.as_str(), "number" | "name") {
                                if !self.is_saved_as(target, operand)? {
                                    return Err("ST direct call result array differs from assignment".into());
                                }
                            } else {
                                self.address(target, dest, true, Some(operand))?;
                            }
                        } else {
                            self.address(target, dest, true, Some(operand))?;
                        }
                    } else if !matches!(call.result_uses.as_slice(), [(position, op, start, end)]
                        if (*position, op.as_str(), *start, *end) == (binding.position, "MOV", node.start, node.end))
                    {
                        return Err("ST call result use differs from assignment".into());
                    }
                }
                (dest, self.source(source, src, &binding.source_kind, None)?)
            }
            ("coil", [dest])
                if dest == "Abl"
                    && binding.operation == "OUT"
                    && binding.source_kind == "condition" =>
            {
                let source = crate::st_expression::strip_parens(source)?;
                let op = self
                    .operators
                    .get(&(source.start, source.end))
                    .ok_or("ST coil condition missing")?;
                if op.result != "condition" || op.position >= binding.position {
                    return Err("ST coil condition differs from assignment".into());
                }
                (
                    dest,
                    self.source(source, dest, "condition", Some(op.position))?,
                )
            }
            ("fused", [_, dest] | [_, _, dest]) => {
                let source = crate::st_expression::strip_parens(source)?;
                let op = self
                    .operators
                    .get(&(source.start, source.end))
                    .ok_or("ST fused operator missing")?;
                if op.operation != binding.operation || op.operand_types != binding.operand_types {
                    return Err("ST fused assignment binding differs".into());
                }
                (
                    dest,
                    self.source(source, dest, "assignment_target", Some(binding.position))?,
                )
            }
            _ => {
                return Err(format!(
                    "unsupported ST assignment {} {:?}",
                    binding.operation, binding.operand_types
                ))
            }
        };
        let dest = self.reference(target, code, true)?;
        if code == "Ass" {
            let label = match (target.kind.as_str(), target.children.as_slice()) {
                ("index", [base, _]) => base,
                _ => target,
            };
            let (raw, _) = self.name_binding(label)?;
            return Ok(Statement::TextMove(
                dest, source, self.string_capacity(raw).ok_or("unknown STRING capacity")?,
            ));
        }
        Ok(Statement::Move(dest, source))
    }

    fn call_statement(&mut self, node: &StNode) -> Result<Statement> {
        let [call] = node.children.as_slice() else {
            return Err("invalid ST call statement".into());
        };
        let binding = self
            .calls
            .remove(&(call.start, call.end))
            .ok_or("ST call binding missing")?;
        if binding.callee_origin == "native_fb" {
            return Ok(Statement::Library(Box::new(native_fb::Call::compile(
                self, call, binding,
            )?)));
        }
        if binding.callee_origin == "project_fb" {
            return Ok(Statement::ProjectFb(Box::new(project_fb::Call::compile(
                self, call, binding,
            )?)));
        }
        match binding.callee.to_ascii_uppercase().as_str() {
            "PLS" => {
                let edge = self.take_edge()?;
                self.bit_output(call, binding, BitAction::Pulse(edge))
            }
            "SET" => self.bit_output(call, binding, BitAction::Set(true)),
            "RST" => self.bit_output(call, binding, BitAction::Set(false)),
            name @ ("EI" | "DI") => self.interrupts(call, binding, name == "EI"),
            "BMOV" | "FMOV" => Ok(Statement::BlockTransfer(Box::new(
                self.block_transfer(call, binding)?,
            ))),
            "OUT_T" | "OUT_C" => Ok(Statement::TimerCoil(Box::new(self.timer_coil(call, binding)?))),
            "PID" | "PIDINIT" | "PIDCONT" | "PIDSTOP" | "PIDRUN" | "PIDPRMW" | "S_PIDINIT" | "S_PIDCONT"
            | "S_PIDSTOP" | "S_PIDRUN" | "S_PIDPRMW" => {
                Ok(Statement::Control(Box::new(self.control(call, binding)?)))
            }
            "DATERD" => Ok(Statement::ClockRead(Box::new(self.clock_read(call, binding)?))),
            _ => self.conversion(call, binding),
        }
        .inspect(|_| debug_assert!(crate::support::st_instruction(&binding.callee), "{}", binding.callee))
    }

    fn take_edge(&mut self) -> Result<usize> {
        let edge = self.next_edge.ok_or("function_edge_memory_not_modelled")?;
        self.next_edge = Some(edge.checked_add(1).ok_or("edge index overflow")?);
        Ok(edge)
    }

    fn bit_output(
        &mut self,
        call: &StNode,
        binding: &StCallBinding,
        action: BitAction,
    ) -> Result<Statement> {
        let ([callee, input, output], [input_binding, output_binding]) =
            (call.children.as_slice(), binding.arguments.as_slice())
        else {
            return Err("invalid ST bit output arguments".into());
        };
        let [target] = output.children.as_slice() else {
            return Err("invalid ST bit output arguments".into());
        };
        let source = self.enable(call, callee, input, binding, input_binding)?;
        let (code, action) = match (output_binding.move_types.first().map(String::as_str), action) {
            (Some(code @ ("A16" | "A32")), BitAction::Set(false)) => (code, BitAction::Zero),
            (_, action) => ("Abl", action),
        };
        if (output_binding.start, output_binding.end) != (output.start, output.end)
            || output_binding.formal_row != 1
            || output_binding.direction != "output"
            || output_binding.move_types.iter().ne([code, code])
            || output_binding.actual_operand != self.name_binding(target)?.0
        {
            return Err("ST bit output argument binding differs".into());
        }
        let (dest, _) = self.address(target, code, true, None)?;
        Ok(Statement::BitOutput {
            source,
            target: dest,
            action,
        })
    }

    fn interrupts(&mut self, call: &StNode, binding: &StCallBinding, enable: bool) -> Result<Statement> {
        let ([callee, input], [input_binding]) = (call.children.as_slice(), binding.arguments.as_slice()) else {
            return Err("invalid ST interrupt arguments".into());
        };
        let condition = self.enable(call, callee, input, binding, input_binding)?;
        Ok(Statement::Interrupts { condition, enable })
    }

    /// The condition (EN) of an instruction called as a statement.
    fn enable(
        &mut self,
        call: &StNode,
        callee: &StNode,
        input: &StNode,
        binding: &StCallBinding,
        input_binding: &gx3sim_ir::st::StArgumentBinding,
    ) -> Result<Expression> {
        let [source] = input.children.as_slice() else {
            return Err("invalid ST bit output arguments".into());
        };
        if call.kind != "call"
            || callee.kind != "name"
            || !callee.value.eq_ignore_ascii_case(&binding.callee)
            || binding.status != "bound"
            || binding.callee_origin != "external"
            || !binding.result_reads.is_empty()
            || !binding.eno_reads.is_empty()
        {
            return Err("unsupported ST bit output frame".into());
        }
        let written = crate::st_expression::strip_parens(source)?;
        let computed = match &input_binding.actual_source {
            gx3sim_ir::st::ActualSource::Writer((position, operation, start, end))
                if input_binding.actual_operand.starts_with("tl{")
                    && *position < input_binding.move_position
                    && crate::st_expression::names_value((*start, *end), source, written)
                    && self.operators.get(&(written.start, written.end)).is_some_and(|op| {
                        op.position == *position && &op.operation == operation
                    }) =>
            {
                Some(*position)
            }
            gx3sim_ir::st::ActualSource::Empty(_) => None,
            _ => return Err("ST bit output enable writer differs".into()),
        };
        let (raw_input, kind) = if computed.is_some() {
            (input_binding.actual_operand.as_str(), "temporary")
        } else if source.kind == "bool" {
            let raw = if source.value.eq_ignore_ascii_case("TRUE") {
                "SM400"
            } else {
                "SM401"
            };
            (raw, "bool_device")
        } else {
            self.name_binding(source)?
        };
        if (input_binding.start, input_binding.end) != (input.start, input.end)
            || input_binding.formal_row != -2
            || input_binding.direction != "input"
            || input_binding.move_types.as_slice() != ["Abl", "Abl"]
            || input_binding.actual_operand != raw_input
        {
            return Err("ST bit output argument binding differs".into());
        }
        self.source(source, "Abl", kind, computed)
    }

    fn conversion(&mut self, call: &StNode, binding: &StCallBinding) -> Result<Statement> {
        let [callee, enable, input, output] = call.children.as_slice() else {
            return Err("unsupported ST conversion arguments".into());
        };
        let ([en], [source], [target]) = (
            enable.children.as_slice(),
            input.children.as_slice(),
            output.children.as_slice(),
        ) else {
            return Err("invalid ST conversion arguments".into());
        };
        if call.kind != "call"
            || callee.kind != "name"
            || !callee.value.eq_ignore_ascii_case(&binding.callee)
            || binding.status != "bound"
            || binding.callee_origin != "external"
            || !binding.result_reads.is_empty()
            || !binding.eno_reads.is_empty()
        {
            return Err("unsupported ST conversion frame".into());
        }
        let (source_code, target_code, conversion) = match binding.callee.as_str() {
            "UDINT2DBL" => ("A32", "Ar64", Some(Transfer::WidenUnsigned)),
            "DBL2FLT" => ("Ar64", "Ar32", Some(Transfer::Narrow)),
            "INT2FLT" => ("A16", "Ar32", Some(Transfer::SignedWord)),
            "FLT2INT" => ("Ar32", "A16", Some(Transfer::RealToWord)),
            "EMOVP" => ("Ar32", "Ar32", None),
            _ => return Err(format!("unsupported ST conversion {}", binding.callee)),
        };
        let [enable_binding, input_binding, output_binding] = binding.arguments.as_slice() else {
            return Err("invalid ST conversion bindings".into());
        };
        let enable_raw = if conversion.is_none() {
            self.name_binding(en)?.0
        } else if en.kind == "bool" && en.value.eq_ignore_ascii_case("TRUE") {
            "SM400"
        } else {
            return Err("unsupported ST conversion frame".into());
        };
        if enable_binding.actual_operand != enable_raw {
            return Err("ST conversion enable differs".into());
        }
        for (actual, syntax, row, direction, code) in [
            (enable_binding, enable, -2, "input", "Abl"),
            (input_binding, input, 1, "input", source_code),
            (output_binding, output, 2, "output", target_code),
        ] {
            if (actual.start, actual.end) != (syntax.start, syntax.end)
                || actual.formal_row != row
                || actual.direction != direction
                || actual.move_types.as_slice() != [code, code]
            {
                return Err("ST conversion argument binding differs".into());
            }
        }
        let (output, _) = self.address(
            target,
            target_code,
            true,
            Some(&output_binding.actual_operand),
        )?;
        let written = crate::st_expression::strip_parens(source)?;
        let source = match &input_binding.actual_source {
            gx3sim_ir::st::ActualSource::Empty(_) => Expression::Address(
                self.address(
                    source,
                    source_code,
                    false,
                    Some(&input_binding.actual_operand),
                )?
                .0,
            ),
            gx3sim_ir::st::ActualSource::Writer((position, operation, start, end))
                if crate::st_expression::names_value((*start, *end), source, written)
                    && *position < binding.frame_start
                    && input_binding.actual_operand.starts_with("tl{")
                    && self
                        .operators
                        .get(&(written.start, written.end))
                        .is_some_and(|op| {
                            op.position == *position && op.operation == *operation
                        }) =>
            {
                self.source(source, source_code, "temporary", Some(*position))?
            }
            _ => return Err("ST conversion input binding differs".into()),
        };
        let Some(conversion) = conversion else {
            let (enable, _) = self.address(en, "Abl", false, Some(enable_raw))?;
            let Expression::Address(source) = source else {
                return Err("unsupported ST pulse move source".into());
            };
            return Ok(Statement::PulseMove {
                enable,
                source,
                target: output,
                edge: self.take_edge()?,
            });
        };
        Ok(Statement::Convert {
            source,
            target: output,
            conversion,
        })
    }

    fn block(&mut self, node: &StNode) -> Result<StProgram> {
        if node.kind != "block" {
            return Err("invalid ST branch block".into());
        }
        let mut block = self.statements(&node.children)?;
        block.block_span = Some((node.start, node.end));
        Ok(block)
    }

    fn if_statement(&mut self, node: &StNode) -> Result<Statement> {
        let mut branches = Vec::new();
        let mut otherwise = StProgram::default();
        for (i, branch) in node.children.iter().enumerate() {
            match (branch.kind.as_str(), branch.children.as_slice()) {
                ("if_branch" | "elsif_branch", [condition, block])
                    if (i == 0) == (branch.kind == "if_branch") =>
                {
                    let condition = self.condition(node, "if", condition)?;
                    let mut body = self.block(block)?;
                    body.block_span = Some((branch.start, branch.end));
                    branches.push((condition, body));
                }
                ("else_branch", [block]) if i > 0 && i + 1 == node.children.len() => {
                    otherwise = self.block(block)?;
                    otherwise.block_span = Some((branch.start, branch.end));
                }
                _ => return Err("invalid ST IF branch".into()),
            }
        }
        if branches.is_empty() {
            return Err("invalid ST IF without condition".into());
        }
        Ok(Statement::If {
            branches,
            otherwise,
        })
    }

    fn while_statement(&mut self, node: &StNode) -> Result<Statement> {
        let [condition, block] = node.children.as_slice() else {
            return Err("invalid ST WHILE".into());
        };
        let condition = self.condition(node, "while", condition)?;
        let body = self.block(block)?;
        Ok(Statement::While { condition, body })
    }

    fn condition(&mut self, statement: &StNode, role: &str, node: &StNode) -> Result<Expression> {
        let binding = self
            .conditions
            .remove(&(node.start, node.end))
            .ok_or("condition_unbound")?;
        if binding.role != role
            || binding.status != "bound"
            || binding.operand_type != "Abl"
            || (binding.statement_start, binding.statement_end) != (statement.start, statement.end)
        {
            return Err(format!("control_unbound: {role}"));
        }
        if binding.source_kind == "condition"
            && (binding.load <= 0
                || binding.load >= binding.marker
                || binding.writer != binding.load)
        {
            return Err(format!("invalid ST direct condition: {role}"));
        }
        let writer = matches!(binding.source_kind.as_str(), "temporary" | "condition")
            .then_some(binding.writer);
        self.source(node, "Abl", &binding.source_kind, writer)
    }

    fn source(
        &mut self,
        node: &StNode,
        code: &str,
        kind: &str,
        writer: Option<i64>,
    ) -> Result<Expression> {
        if !self.ordering() && self.changes_operands(node, None)? {
            self.begin_order(None);
            let value = self.source(node, code, kind, writer);
            let steps = self.end_order();
            return Ok(Expression::Ordered(steps?, Box::new(value?)));
        }
        let mut operators = std::mem::take(&mut self.operators);
        let mut calls = std::mem::take(&mut self.calls);
        let result =
            Expression::compile(node, code, kind, writer, &mut operators, &mut calls, self);
        self.operators = operators;
        self.calls = calls;
        result
    }

    fn call_input(
        &mut self,
        node: &StNode,
        code: &str,
        binding: &gx3sim_ir::st::StArgumentBinding,
    ) -> Result<Expression> {
        let mut operators = std::mem::take(&mut self.operators);
        let mut calls = std::mem::take(&mut self.calls);
        let result =
            Expression::call_input(node, code, binding, &mut operators, &mut calls, self);
        self.operators = operators;
        self.calls = calls;
        result
    }

    /// An address that may have calculated indexes.
    fn reference(&mut self, node: &StNode, code: &str, target: bool) -> Result<Address> {
        let mut operators = std::mem::take(&mut self.operators);
        let mut calls = std::mem::take(&mut self.calls);
        let result = Expression::indexed(node, code, &mut operators, &mut calls, self);
        self.operators = operators;
        self.calls = calls;
        match result? {
            Some(address) => Ok(address),
            None => Ok(self.address(node, code, target, None)?.0),
        }
    }

    pub(crate) fn name_binding(&self, node: &StNode) -> Result<(&'a str, &'static str)> {
        self.names
            .get(&(node.start, node.end))
            .copied()
            .ok_or_else(|| {
                format!(
                    "name_unresolved: {} at {}..{}",
                    node.value, node.start, node.end
                )
            })
    }

    fn member_address(
        &self,
        node: &StNode,
        code: &str,
        target: bool,
        expected: Option<&str>,
    ) -> Result<(Address, &'static str)> {
        let (raw, kind) = self.name_binding(node)?;
        let mut base = node;
        while base.kind == "member" {
            let [child] = base.children.as_slice() else {
                return Err("invalid ST member chain".into());
            };
            base = child;
        }
        if kind != "member"
            || base.kind != "name"
            || !base.children.is_empty()
            // A bit of a function's own scalar word, which has no cell among its labels.
            || self.in_function() && raw.starts_with("M{b=l{")
            || expected.is_some_and(|operand| operand != raw)
            || !(raw.starts_with("I{") || raw.starts_with("M{"))
        {
            return Err("invalid ST member binding".into());
        }
        if raw.starts_with("M{") {
            let bit = u8::from_str_radix(&node.value, 16).map_err(|_| "invalid ST word bit")?;
            if !(raw.starts_with("M{b=l{id=_lid/") || raw.starts_with("M{b=I{"))
                || !raw.ends_with(&format!(":m=c{{s=Dots:v={bit}}}}}"))
            {
                return Err("ST word bit differs from saved operand".into());
            }
        }
        let bound = self.bound_label(raw)?;
        let arg = match Arg::timer_member(&bound, code, target, self.labels)? {
            Some(arg) => arg,
            None => Arg::parse(&bound, code, target)?,
        };
        Ok((Address::Shared(arg), "label"))
    }

    pub(crate) fn address(
        &self,
        node: &StNode,
        code: &str,
        target: bool,
        expected: Option<&str>,
    ) -> Result<(Address, &'static str)> {
        if node.kind == "device_type" {
            let [name] = node.children.as_slice() else {
                return Err("invalid ST typed device".into());
            };
            if !matches!(
                (node.value.to_ascii_uppercase().as_str(), code),
                ("ED", "Ar64")
                    | ("E", "Ar32")
                    | ("D", "A32" | "A32s")
                    | ("U", "A16")
                    | ("UD", "A32" | "A32u")
            ) || name.kind != "name"
                || self.name_binding(node)? != self.name_binding(name)?
                || self.name_binding(node)?.1 != "device"
            {
                return Err("invalid ST typed device binding".into());
            }
            return self.address(name, code, target, expected);
        }
        if let Some(indexes) = chained::index_nodes(node) {
            let raw = self.name_binding(node)?.0;
            Arg::timer_member(raw, code, target, self.labels)?;
            if expected.is_some_and(|operand| operand != raw) {
                return Err("ST call operand differs".into());
            }
            let indexes = indexes
                .into_iter()
                .map(|index| {
                    self.plain_index(index)?
                        .ok_or_else(|| "unsupported calculated ST index here".to_owned())
                })
                .collect::<Result<_>>()?;
            return Ok((self.chained_address(node, code, indexes)?, "label"));
        }
        if node.kind == "member" {
            return self.member_address(node, code, target, expected);
        }
        if node.kind == "index" {
            let [base, index] = node.children.as_slice() else {
                return Err("unsupported ST array reference".into());
            };
            if base.kind != "name"
                || !base.children.is_empty()
                || !(matches!(index.kind.as_str(), "number" | "name") && index.children.is_empty()
                    || chained::is_reference(index))
            {
                return Err("unsupported ST array reference".into());
            }
            let (raw, kind) = self.name_binding(base)?;
            let Some((declaration, dimensions)) = self.arrays.get(raw) else {
                return Err(format!("array_shape_unmodelled: {raw}"));
            };
            let code = array_element_code(*declaration, code)
                .ok_or_else(|| format!("array_shape_unmodelled: {raw} as {code}"))?;
            let [(first, count)] = dimensions.as_slice() else {
                return Err(format!("array_shape_unmodelled: {raw}"));
            };
            if kind != "label" || !raw.starts_with("_lid/") {
                return Err(format!("invalid ST array binding {raw}"));
            }
            if index.kind != "number" {
                if let Some(saved) = expected {
                    if !self.is_saved_as(node, saved)? {
                        return Err("unsupported ST indexed call operand".into());
                    }
                }
                let index = self.address(index, self.index_code(index)?, false, None)?.0;
                return Ok((
                    self.indexed_address(raw, code, *first, *count, Expression::Address(index))?,
                    kind,
                ));
            }
            let index = index
                .value
                .parse::<i32>()
                .map_err(|_| "invalid ST array index")?;
            if !i64::from(index)
                .checked_sub(*first)
                .is_some_and(|offset| (0..*count).contains(&offset))
            {
                return Err(format!("index_out_of_range: {raw}[{index}]"));
            }
            // Call MIL may omit the decimal display text. Address memory by
            // the same canonical element key as FBD aggregate MOV and Python.
            if expected.is_some_and(|saved| !is_saved_element(saved, raw, index.into())) {
                return Err("ST call operand differs".into());
            }
            if !self.call_stack.is_empty() {
                return Ok((self.indexed_address(raw, code, *first, *count,
                    Expression::Literal(Scalar::Int(i64::from(index))))?, kind));
            }
            let label = self.bound_label(raw)?;
            return Ok((
                Address::Shared(Arg::parse(&element_key(&label, index), code, target)?),
                kind,
            ));
        }
        if node.kind != "name" || !node.children.is_empty() {
            return Err(format!("unsupported ST reference {}", node.kind));
        }
        let (raw, kind) = self.name_binding(node)?;
        if code == "Ass"
            && (self.string_capacity(raw).is_none()
                || kind != "label"
                || !matches!(self.labels.declarations.get(raw),Some((Some(9),dims)) if dims.is_empty()))
        {
            return Err("STRING label declaration differs".into());
        }
        if expected.is_some_and(|actual| actual != raw) {
            return Err("ST call operand differs".into());
        }
        if kind == "label" && !self.call_stack.is_empty() {
            let row = raw
                .rsplit_once('/')
                .and_then(|(_, row)| row.parse::<i64>().ok())
                .ok_or("invalid ST function row")?;
            if code == "Asd" && !target {
                return Ok((Address::WideRow(row), kind));
            }
            return Ok((Address::Row(row, crate::memory::Code::parse(code)?), kind));
        }
        if kind == "label" {
            if !raw.starts_with("_lid/")
                || self
                    .labels
                    .declarations
                    .get(raw)
                    .is_some_and(|(ty, dims)| !dims.is_empty() || matches!(ty, Some(12 | 13)))
            {
                return Err(format!("unsupported scalar ST label {raw}"));
            }
        } else if raw.starts_with("_lid/") || raw.starts_with("l{") || raw.starts_with("c{") {
            return Err(format!("invalid ST device binding {raw}"));
        }
        Ok((
            Address::Shared(Arg::parse(&self.bound_label(raw)?, code, target)?),
            kind,
        ))
    }

    pub(crate) fn string_capacity(&self, raw: &str) -> Option<usize> {
        self.string_limits
            .get(raw)
            .copied()
            .filter(|value| (1..=255).contains(value))
            .or_else(|| {
                self.string32_labels
                    .iter()
                    .any(|key| key == raw)
                    .then_some(32)
            })
    }

    fn indexed_address(
        &self,
        raw: &str,
        code: &'static str,
        first: i64,
        count: i64,
        index: Expression,
    ) -> Result<Address> {
        Ok(Address::Indexed {
            base: self.bound_label(raw)?,
            code,
            index: Box::new(index),
            first,
            count,
        })
    }

    pub(crate) fn calculated_element(
        &self,
        base: &StNode,
        code: &str,
        index: Expression,
    ) -> Result<Address> {
        let (raw, kind) = self.name_binding(base)?;
        if base.kind != "name" || kind != "label" {
            return Err("unsupported ST calculated index".into());
        }
        let Some((declaration, dimensions)) = self.arrays.get(raw) else {
            return Err(format!("array_shape_unmodelled: {raw}"));
        };
        let code = array_element_code(*declaration, code)
            .ok_or_else(|| format!("array_shape_unmodelled: {raw} as {code}"))?;
        let [(first, count)] = dimensions.as_slice() else {
            return Err(format!("array_shape_unmodelled: {raw}"));
        };
        self.indexed_address(raw, code, *first, *count, index)
    }

    pub(crate) fn compiled_function(
        &self,
        pou: &str,
    ) -> Option<&(String, std::sync::Arc<crate::fb::FunctionBody>)> {
        self.functions.compiled.get(pou)
    }

    pub(crate) fn project_function(
        &self,
        binding: &StCallBinding,
    ) -> Result<std::sync::Arc<frame::CompiledFunction>> {
        self.functions.resolve(
            &binding.callee_pou,
            &binding.callee_table,
            self.labels,
            self.call_stack,
        )
    }

    /// Whether the body runs on the private labels of an ST function.
    pub(crate) fn in_function(&self) -> bool {
        !self.call_stack.is_empty()
    }

    fn bound_label(&self, raw: &str) -> Result<String> {
        match self.instance {
            Some((instance, table)) if !self.arguments.is_empty() => {
                crate::fb::bind_macro_operand(raw, table, instance, &self.arguments)
            }
            Some((instance, table)) => bind_operand(raw, table, instance),
            None => Ok(raw.to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Memory;

    fn node(kind: &str, start: i64, end: i64, value: &str, children: Vec<StNode>) -> StNode {
        StNode {
            kind: kind.into(),
            start,
            end,
            value: value.into(),
            children,
        }
    }

    /// `name(D10, D12, ..)` as GX Works3 saves it, with `count` inputs of `code`.
    fn library_call(name: &str, code: &str, count: i64) -> (StNode, StCallBinding) {
        let end = 4 + 4 * count;
        let mut children = vec![node("name", 0, 3, name, vec![])];
        let mut arguments = Vec::new();
        for index in 0..count {
            let (at, device) = (4 + 4 * index, format!("D{}", 10 + 2 * index));
            children.push(node("argument", at, at + 3, "", vec![node("name", at, at + 3, &device, vec![])]));
            arguments.push(serde_json::json!({"index": index, "kind": "argument", "formal_name_written": "",
                "start": at, "end": at + 3, "direction": "input", "formal_row": index + 1,
                "formal_name": format!("IN{}", index + 1), "formal_class": "VAR_INPUT", "move_position": 3 + index,
                "actual_operand": device, "actual_source": [], "move_types": [code, code]}));
        }
        let call = serde_json::from_value(serde_json::json!({"start": 0, "end": end, "callee": name,
            "status": "bound", "reason": "", "callee_table": "F", "frame_start": 2, "funcall_position": 20,
            "frame_end": 22, "arguments": arguments, "result_reads": [[21, "_lid/F/-1"]],
            "formal_rows": (1..=count).collect::<Vec<_>>(), "result_uses": [], "result_types": [[code, code]],
            "callee_pou": "", "callee_origin": "external", "eno_reads": [], "eno_types": []}));
        (node("call", 0, end, "", children), call.unwrap())
    }

    fn library_value(node: &StNode, call: &StCallBinding, code: &str, values: &[i64]) -> Result<Scalar> {
        let names: Vec<_> = call.arguments.iter().map(|arg| ((arg.start, arg.end), (arg.actual_operand.as_str(), "device"))).collect();
        let shapes = LabelShapes::default();
        let scope = Compiler {
            functions: &Functions::default(),
            call_stack: &[],
            fb_depth: 0,
            names: names.into_iter().collect(),
            moves: HashMap::new(),
            conditions: HashMap::new(),
            operators: HashMap::new(),
            calls: HashMap::new(),
            transfers: HashMap::new(),
            constructs: HashMap::new(),
            instance: None,
            arguments: BTreeMap::new(),
            next_edge: None,
            failed: None,
            order: Default::default(),
            labels: &shapes,
            arrays: &shapes.declarations,
            string32_labels: &[],
            string_limits: &BTreeMap::new(),
        };
        let mut calls = HashMap::from([((call.start, call.end), call)]);
        let value = Expression::compile(node, code, "call_result", None, &mut HashMap::new(), &mut calls, &scope)?;
        let mut memory = Memory::default();
        for (arg, value) in call.arguments.iter().zip(values) {
            memory.write(&Arg::parse(&arg.actual_operand, &arg.move_types[0], true)?, Scalar::Int(*value))?;
        }
        value.read(&mut memory)
    }

    #[test]
    fn add_and_mul_take_more_than_two_integers() {
        let value = |name, code, values: &[i64]| {
            let (node, call) = library_call(name, code, values.len() as i64);
            library_value(&node, &call, code, values)
        };
        // The CPU simulator of GX Works3 shows 1 and -105 for 5, -7 and 3.
        assert_eq!(value("ADD", "A16", &[5, 0xFFF9, 3]), Ok(Scalar::Int(1)));
        assert_eq!(value("MUL", "A16", &[5, 0xFFF9, 3]), Ok(Scalar::Int(0xFF97)));
        assert_eq!(value("ADD", "A32", &[100_000, 0xFFFF_FFF9, 3]), Ok(Scalar::Int(99_996)));
        assert_eq!(value("MUL", "A32", &[2, 3, 5, 7]), Ok(Scalar::Int(210)));
        // An operation around the call reads the result with its sign, also where the sum goes past the largest value.
        for (code, saved, values, expected) in [
            ("A16s", "A16", [32767, 1, 0], -32768),
            ("A16s", "A16", [32767, 1, 0xFFFF], 32767),
            ("A32s", "A32", [0x7FFF_FFFF, 1, 0], -2_147_483_648),
            ("A32s", "A32", [0x7FFF_FFFF, 1, 0xFFFF_FFFF], 2_147_483_647),
        ] {
            let (node, call) = library_call("ADD", saved, 3);
            assert_eq!(library_value(&node, &call, code, &values), Ok(Scalar::Int(expected)), "{values:?}");
        }
        let (node, call) = library_call("MUL", "A16", 3);
        assert_eq!(library_value(&node, &call, "A16s", &[5, 0xFFF9, 3]), Ok(Scalar::Int(-105)));
        assert!(value("MAX", "A16", &[1, 2, 3]).unwrap_err().starts_with("invalid ST expression call signature"));
        assert!(value("ADD", "A16", &[1]).is_err());
        let (node, mut call) = library_call("ADD", "A16", 3);
        call.arguments[2].formal_name = "IN4".into();
        assert_eq!(library_value(&node, &call, "A16", &[1, 2, 3]), Err("invalid ST expression argument binding".into()));
    }

    #[test]
    fn zero_division_skips_only_the_failed_st_assignment() {
        let target = Arg::parse("D0", "Ar32", true).unwrap();
        let later = Arg::parse("D2", "A16", true).unwrap();
        let real = |value| Scalar::Float(Real32::new(value).unwrap());
        let mut memory = Memory::default();
        memory.skip_operation_errors = true;
        memory.skip_zero_only = true;
        memory.write(&target, real(12.0)).unwrap();
        let program = StProgram {
            positions: Vec::new(),
            block_span: None,
            source: None,
            statements: vec![
                Statement::Move(
                    Address::Shared(target.clone()),
                    Expression::Binary(
                        crate::st_expression::BinaryOp::RealDivide,
                        Box::new(Expression::Literal(real(5.0))),
                        Box::new(Expression::Literal(real(-0.0))),
                    ),
                ),
                Statement::Move(
                    Address::Shared(later.clone()),
                    Expression::Literal(Scalar::Int(7)),
                ),
            ],
        };
        program.run(&mut memory, &mut []).unwrap();
        assert_eq!(memory.read(&target).unwrap(), real(12.0));
        assert_eq!(memory.read(&later).unwrap(), Scalar::Int(7));
        assert_eq!(memory.operation_warnings.count, 1);
        assert!(!memory.skip_operation_error("cpu_real_domain: SQRT", || unreachable!()));
    }

    #[test]
    fn a_statement_that_cannot_run_is_reported_with_its_pou_and_line() {
        let mut body: StBody = serde_json::from_value(serde_json::json!({
            "name": "FB_A", "table": "7", "version": "", "models": {"operator": "", "control": "",
                "call": "", "constant": "", "empty": "", "function": ""},
            "statements": [
                {"kind": "exit", "start": 0, "end": 4, "value": "", "children": []},
                {"kind": "later", "start": 12, "end": 16, "value": "", "children": []}],
            "operators": {"status": "bound", "operators": [], "construct_operations": [],
                "constructs": [], "assignments": [], "control": null},
            "calls": null, "labels": [], "members": [], "devices": [], "shapes": {},
            "lines": [0, 6, 10, 20]
        }))
        .unwrap();
        let labels: LabelShapes = serde_json::from_value(serde_json::json!({
            "declarations": {}, "fb_tables": [], "member_locations": [], "member_at": []
        }))
        .unwrap();
        let compile = |body: &StBody| {
            let error = StProgram::compile_function(body, &labels, &[], &[], None);
            error.err().unwrap()
        };
        assert_eq!(compile(&body), "FB_A 3行目: unsupported ST statement later at 12..16");
        body.lines.clear();
        assert_eq!(compile(&body), "FB_A: unsupported ST statement later at 12..16");
    }

    #[test]
    fn a_statement_that_fails_in_a_scan_is_reported_with_its_pou_and_line() {
        let flag = |on| Expression::Literal(Scalar::Bool(on));
        let target = || Address::Shared(Arg::parse("D1", "A16s", true).unwrap());
        // A BOOL condition that is a number fails as soon as it is read.
        let broken = || Expression::Literal(Scalar::Int(2));
        let fails = || Statement::Convert { source: broken(), target: target(), conversion: Transfer::Narrow };
        let block = |start, statements: Vec<Statement>| StProgram {
            positions: (0..statements.len() as i64).map(|i| (start + 10 * i, start + 10 * i + 5)).collect(),
            block_span: Some((start, start + 5)),
            source: None,
            statements,
        };
        let run = |statement, lines: &[i64], memory: &mut Memory| {
            let mut program = block(0, vec![Statement::Move(target(), Expression::Literal(Scalar::Int(1))), statement]);
            program.source = Some(Source { name: "MAIN".into(), lines: lines.to_vec() });
            program.run(memory, &mut []).err().unwrap()
        };
        let lines: Vec<i64> = (0..10).map(|line| line * 10).collect();
        let mut memory = Memory::default();
        let reason = run(fails(), &[], &mut memory);
        assert!(!reason.contains("行目"), "{reason}");
        assert_eq!(run(fails(), &lines, &mut memory), format!("MAIN 2行目: {reason}"));
        // Inside nested blocks the innermost statement counts.
        let nested = Statement::If {
            branches: vec![(flag(true), block(30, vec![Statement::Elided, Statement::Repeat {
                condition: flag(true),
                body: block(60, vec![fails()]),
            }]))],
            otherwise: StProgram::default(),
        };
        assert_eq!(run(nested, &lines, &mut memory), format!("MAIN 7行目: {reason}"));
        // A condition of ELSIF is on its own line, not on that of IF.
        let elsif = Statement::If {
            branches: vec![(flag(false), block(20, vec![])), (broken(), block(50, vec![]))],
            otherwise: StProgram::default(),
        };
        let error = run(elsif, &lines, &mut memory);
        assert!(error.starts_with("MAIN 6行目: "), "{error}");
        assert_eq!(FAILED.get(), None);
    }

    #[test]
    fn a_skipped_operation_error_does_not_name_the_line_of_a_later_one() {
        let mut memory = Memory::default();
        memory.skip_operation_errors = true;
        let target = || Address::Shared(Arg::parse("D1", "A16s", true).unwrap());
        let zero = || Expression::Literal(Scalar::Int(0));
        let real = |value| Box::new(Expression::Literal(Scalar::Float(Real32::new(value).unwrap())));
        let divide = Statement::Move(
            Address::Shared(Arg::parse("D2", "Ar32", true).unwrap()),
            Expression::Binary(crate::st_expression::BinaryOp::RealDivide, real(5.0), real(0.0)),
        );
        let program = StProgram {
            positions: vec![(0, 5), (10, 15)],
            block_span: None,
            source: Some(Source { name: "MAIN".into(), lines: vec![0, 10] }),
            statements: vec![
                Statement::If {
                    branches: vec![(Expression::Literal(Scalar::Bool(true)), StProgram {
                        positions: vec![(3, 5)],
                        block_span: None,
                        source: None,
                        statements: vec![divide],
                    })],
                    otherwise: StProgram::default(),
                },
                Statement::Convert { source: zero(), target: target(), conversion: Transfer::Narrow },
            ],
        };
        let error = program.run(&mut memory, &mut []).err().unwrap();
        assert!(error.starts_with("MAIN 2行目: "), "{error}");
        assert_eq!(memory.operation_warnings.count, 1);
    }

    #[test]
    fn exit_leaves_nearest_loop_and_return_leaves_the_whole_program() {
        let mut memory = Memory::default();
        let flag = Arg::parse("M1", "Abl", true).unwrap();
        let set = |name| {
            Statement::Move(
                Address::Shared(Arg::parse(name, "Abl", true).unwrap()),
                Expression::Literal(Scalar::Bool(true)),
            )
        };
        let program = StProgram {
            positions: Vec::new(),
            block_span: None,
            source: None,
            statements: vec![
                Statement::Repeat {
                    condition: Expression::Literal(Scalar::Bool(false)),
                    body: StProgram {
                        positions: Vec::new(),
                        block_span: None,
                        source: None,
                        statements: vec![
                            Statement::While {
                                condition: Expression::Literal(Scalar::Bool(true)),
                                body: StProgram {
                                    positions: Vec::new(),
                                    block_span: None,
                                    source: None,
                                    statements: vec![Statement::Exit, set("M1")],
                                },
                            },
                            set("M2"),
                            Statement::Return,
                            set("M1"),
                        ],
                    },
                },
                set("M1"),
            ],
        };
        program.run(&mut memory, &mut []).unwrap();
        let reached = Arg::parse("M2", "Abl", false).unwrap();
        assert_eq!(memory.read(&reached).unwrap(), Scalar::Bool(true));
        assert_eq!(memory.read(&flag).unwrap(), Scalar::Bool(false));
    }

    fn assignment(start: i64, end: i64, kind: &str) -> StAssignmentBinding {
        StAssignmentBinding {
            start,
            end,
            status: "transfer".into(),
            reason: String::new(),
            position: 7,
            operation: "MOV".into(),
            operand_types: vec!["Abl".into(), "Abl".into()],
            source_kind: kind.into(),
            condition_load: false,
        }
    }

    #[test]
    fn negative_real_array_index_reads_the_element_written_by_an_assignment() {
        let label = "_lid/3/-1";
        let shapes = LabelShapes {
            declarations: BTreeMap::from([
                (label.into(), (Some(6), vec![(-1, 8)])),
                ("_lid/3/9".into(), (Some(4), vec![(0, 50_000)])),
            ]),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let mut mov = assignment(0, 10, "label");
        mov.operand_types = vec!["Ar32".into(), "Ar32".into()];
        let mut compiler = Compiler {
            functions: &Functions::default(),
            call_stack: &[],
            fb_depth: 0,
            names: HashMap::from([
                ((0, 1), (label, "label")),
                ((6, 10), ("_lid/3/1", "label")),
                ((20, 27), ("_lid/3/9", "label")),
            ]),
            moves: HashMap::from([((0, 10), &mov)]),
            conditions: HashMap::new(),
            operators: HashMap::new(),
            calls: HashMap::new(),
            transfers: HashMap::new(),
            constructs: HashMap::new(),
            instance: None,
            arguments: BTreeMap::new(),
            next_edge: None,
            failed: None,
            order: Default::default(),
            labels: &shapes,
            arrays: &shapes.declarations,
            string32_labels: &[],
            string_limits: &BTreeMap::new(),
        };
        let element = |value: &str| {
            node(
                "index",
                0,
                4,
                "",
                vec![
                    node("name", 0, 1, "A", vec![]),
                    node("number", 2, 3, value, vec![]),
                ],
            )
        };
        let stmt = node(
            "assign",
            0,
            10,
            ":=",
            vec![element("-1"), node("name", 6, 10, "in", vec![])],
        );
        let program = compiler.statements(&[stmt]).unwrap();
        let read = compiler
            .source(&element("-1"), "Ar32", "label", None)
            .unwrap();
        let saved = "A{a=l{id=_lid/3/-1}:i=[c{s=K_1:v=-1:si=s}]}";
        let bound = compiler
            .address(&element("-1"), "Ar32", false, Some(saved))
            .unwrap()
            .0;
        assert!(compiler
            .address(&element("5"), "Ar32", false, Some(saved))
            .is_err());
        assert!(compiler
            .source(&element("-2"), "Ar32", "label", None)
            .is_err());
        assert!(compiler
            .source(&element("7"), "Ar32", "label", None)
            .is_err());
        assert!(compiler
            .source(&element("6"), "A16", "label", None)
            .is_err());
        let mut mem = Memory::default();
        let value = Scalar::Float(Real32::new(-39.5).unwrap());
        mem.write(&Arg::parse("_lid/3/1", "Ar32", true).unwrap(), value)
            .unwrap();
        program.run(&mut mem, &mut []).unwrap();
        assert_eq!(mem.load(&bound).unwrap(), value);
        assert_eq!(read.read(&mut mem).unwrap(), value);
        assert_eq!(
            mem.read(&Arg::parse(&element_key(label, -1), "Ar32", false).unwrap())
                .unwrap(),
            value
        );
        // A call argument with an index beyond INT, with and without its saved display text.
        let big = node(
            "index",
            20,
            34,
            "",
            vec![
                node("name", 20, 27, "BigList", vec![]),
                node("number", 28, 33, "40310", vec![]),
            ],
        );
        let cell = Arg::parse(&element_key("_lid/3/9", 40310), "A16", true).unwrap();
        mem.write(&cell, Scalar::Int(23)).unwrap();
        let mut bind = |index: &str| {
            let saved = format!("A{{a=l{{id=_lid/3/9}}:i=[c{{{index}:si=s}}]}}");
            let address = compiler.address(&big, "A16", false, Some(&saved))?.0;
            mem.load(&address)
        };
        for index in ["s=K_2:v=40310", "s=K_2:v=40310:t=40310"] {
            assert_eq!(bind(index), Ok(Scalar::Int(23)), "{index}");
        }
        assert!(bind("s=K_2:v=40311").is_err());
        assert!(bind("s=K_1:v=40310").is_err());
    }

    #[test]
    fn prepared_if_reads_memory_and_runs_only_the_selected_branch_on_every_scan() {
        let shapes = LabelShapes {
            declarations: BTreeMap::new(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let cd = StConditionBinding {
            statement_start: 0,
            statement_end: 50,
            role: "if".into(),
            start: 3,
            end: 4,
            status: "bound".into(),
            reason: String::new(),
            marker: 4,
            load: 3,
            source_kind: "label".into(),
            writer: 0,
            operand_type: "Abl".into(),
        };
        let first = assignment(8, 15, "label");
        let second = assignment(21, 31, "bool_device");
        let mut compiler = Compiler {
            functions: &Functions::default(),
            call_stack: &[],
            fb_depth: 0,
            names: HashMap::from([
                ((3, 4), ("_lid/1/1", "label")),
                ((8, 10), ("Y0", "device")),
                ((12, 15), ("_lid/1/2", "label")),
                ((21, 23), ("Y1", "device")),
            ]),
            moves: HashMap::from([((8, 15), &first), ((21, 31), &second)]),
            conditions: HashMap::from([((3, 4), &cd)]),
            operators: HashMap::new(),
            calls: HashMap::new(),
            transfers: HashMap::new(),
            constructs: HashMap::new(),
            instance: None,
            arguments: BTreeMap::new(),
            next_edge: None,
            failed: None,
            order: Default::default(),
            labels: &shapes,
            arrays: &shapes.declarations,
            string32_labels: &[],
            string_limits: &BTreeMap::new(),
        };
        let yes = node(
            "assign",
            8,
            15,
            ":=",
            vec![
                node("name", 8, 10, "Y0", vec![]),
                node("name", 12, 15, "src", vec![]),
            ],
        );
        let no = node(
            "assign",
            21,
            31,
            ":=",
            vec![
                node("name", 21, 23, "Y1", vec![]),
                node("bool", 27, 31, "TRUE", vec![]),
            ],
        );
        let ir = node(
            "if",
            0,
            50,
            "",
            vec![
                node(
                    "if_branch",
                    0,
                    15,
                    "",
                    vec![
                        node("name", 3, 4, "c", vec![]),
                        node("block", 8, 15, "", vec![yes]),
                    ],
                ),
                node(
                    "else_branch",
                    16,
                    31,
                    "",
                    vec![node("block", 21, 31, "", vec![no])],
                ),
            ],
        );
        let compiled = compiler.statements(&[ir]).unwrap();
        assert!(compiler.moves.is_empty() && compiler.conditions.is_empty());
        let mut memory = Memory::default();
        let arg = |name| Arg::parse(name, "Abl", true).unwrap();
        memory.write(&arg("_lid/1/1"), Scalar::Bool(true)).unwrap();
        memory.write(&arg("_lid/1/2"), Scalar::Bool(true)).unwrap();
        compiled.run(&mut memory, &mut []).unwrap();
        assert_eq!(memory.read(&arg("Y0")).unwrap(), Scalar::Bool(true));
        assert_eq!(memory.read(&arg("Y1")).unwrap(), Scalar::Bool(false));
        memory.write(&arg("_lid/1/1"), Scalar::Bool(false)).unwrap();
        memory.write(&arg("_lid/1/2"), Scalar::Bool(false)).unwrap();
        compiled.run(&mut memory, &mut []).unwrap();
        assert_eq!(memory.read(&arg("Y0")).unwrap(), Scalar::Bool(true));
        assert_eq!(memory.read(&arg("Y1")).unwrap(), Scalar::Bool(true));
    }
}
