//! Native scalar instructions of a prepared FBD worksheet.
//! Temporaries live for one execution. Only contact edge memories survive between scans.

mod builtin;

use self::builtin::Function;
use crate::clock::date_to_seconds;
use crate::fb::{self, Body};
use crate::fbd_aggregate::{AggregateMove, AggregateOperand, AggregateSnapshot};
use crate::fc_memory::Layout as FunctionLayout;
use crate::fc_trace::{self, Circuit, Reading};
use crate::ld::{Row, RowFlow, RowState, Step};
use crate::memory::{element_key, member_fields, Arg, Code, Memory, Scalar, TransferValue};
use crate::real::Real32;
use crate::st::{ProjectCalls, StProgram};
use gx3sim_ir::fbd::{
    Aggregates, FbdSection, FbdSheet, FunctionFrame, LdForm, MilEntry, MilInstruction,
};
use gx3sim_ir::{Instruction, LabelShapes, ModelBinding};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

type Result<T> = std::result::Result<T, String>;
pub(crate) const MAX_CALL_DEPTH: usize = 16;

// Scalar IN_OUT ports move their value through the saved frame. Address-taking
// instructions also need the connected argument's device identity during the call.
fn fb_device_references(
    entries: &[MilEntry],
    call: &gx3sim_ir::fbd::FbCall,
    section: &FbdSection,
    caller: &fb::Caller<'_, '_>,
) -> Result<Vec<(String, Arg)>> {
    let at = entries
        .iter()
        .position(|entry| entry.position() == call.position)
        .ok_or("FB call frame missing")?;
    let start = entries[..at].iter().rposition(|entry| {
        matches!(entry, MilEntry::Annotation(note) if note.annotation == "@FE/FB_START")
    }).ok_or("FB frame start missing")?;
    let after = &entries[at + 1..];
    let end = after
        .iter()
        .position(
            |entry| matches!(entry, MilEntry::Annotation(note) if note.annotation == "@FE/FB_END"),
        )
        .ok_or("FB frame end missing")?;
    let mut references = Vec::new();
    for entry in &entries[start + 1..at] {
        let MilEntry::Instruction(mov) = entry else {
            continue;
        };
        let [actual, member] = mov.operands.as_slice() else {
            continue;
        };
        if mov.operation != "MOV" || mov.operand_types != ["A16", "A16"] {
            continue;
        }
        let Some((owner, leaf)) = member_fields(member) else {
            continue;
        };
        let Some((table, row)) = leaf.strip_prefix("_lid/").and_then(|id| id.split_once('/'))
        else {
            continue;
        };
        let row = row.parse::<i64>().map_err(|_| "invalid FB formal row")?;
        if owner != call.instance
            || !section.table_classes.get(table).is_some_and(|ports| {
                ports
                    .iter()
                    .any(|(index, class)| *index == row && class == "VAR_IN_OUT")
            })
        {
            continue;
        }
        if !after[..end].iter().any(|entry| {
            matches!(entry, MilEntry::Instruction(output) if output.operation == "MOV"
                && output.operand_types == mov.operand_types && output.operands.as_slice() == [member.as_str(), actual.as_str()])
        }) { continue; }
        references.push((
            caller.bind(member)?,
            Arg::parse(&caller.bind(actual)?, "A16", false)?,
        ));
    }
    Ok(references)
}

enum Operand {
    Memory(Arg),
    Temp { slot: usize, code: Code },
}

enum Temporary<'a> {
    Scalar(Code, TransferValue),
    Aggregate(AggregateSnapshot<'a>),
}

fn temporary_slot(raw: &str, slots: &mut HashMap<String, usize>) -> Result<Option<usize>> {
    let Some(id) = raw
        .strip_prefix("tl{id=_iid/")
        .and_then(|s| s.strip_suffix('}'))
    else {
        return Ok(None);
    };
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit()) {
        return Err(format!("unsupported FBD temporary: {raw}"));
    }
    let next = slots.len();
    Ok(Some(*slots.entry(id.to_owned()).or_insert(next)))
}

impl Operand {
    fn trace_target(&self) -> Option<String> {
        match self {
            Self::Memory(arg) => arg.trace_target(),
            Self::Temp { slot, .. } => Some(format!("一時値 {}", slot + 1)),
        }
    }

    fn parse(
        raw: &str,
        code: &str,
        dest: bool,
        labels: &LabelShapes,
        slots: &mut HashMap<String, usize>,
    ) -> Result<Self> {
        if let Some(slot) = temporary_slot(raw, slots)? {
            return Ok(Self::Temp {
                slot,
                code: Code::parse(code)?,
            });
        }
        Ok(Self::Memory(Arg::for_ld(raw, code, dest, labels)?))
    }

    fn bind_labels(&mut self, compiler: &mut fb::Compiler<'_>) {
        if let Self::Memory(arg) = self {
            compiler.bind_arg(arg);
        }
    }

    fn get(&self, memory: &Memory, temps: &[Option<Temporary<'_>>]) -> Result<Scalar> {
        if let Self::Memory(arg) = self {
            return fc_trace::diagram_read(memory, arg);
        }
        self.get_transfer(memory, temps)?.scalar()
    }

    fn get_transfer(
        &self,
        memory: &Memory,
        temps: &[Option<Temporary<'_>>],
    ) -> Result<TransferValue> {
        let value = self.load_transfer(memory, temps);
        let code = match self {
            Self::Memory(arg) => arg.code,
            Self::Temp { code, .. } => *code,
        };
        fc_trace::circuit_read(
            code,
            || self.trace_target(),
            || value.as_ref().map_err(Clone::clone)?.scalar(),
        );
        value
    }

    fn load_transfer(
        &self,
        memory: &Memory,
        temps: &[Option<Temporary<'_>>],
    ) -> Result<TransferValue> {
        match self {
            Self::Memory(arg) => memory.read_transfer(arg),
            Self::Temp { slot, code } => match temps[*slot].as_ref().ok_or("temp_unwritten")? {
                Temporary::Scalar(stored, value) if stored == code => Ok(value.clone()),
                Temporary::Scalar(stored, value)
                    if matches!(
                        (stored, code),
                        (Code::Word, Code::Signed16) | (Code::Signed16, Code::Word)
                    ) =>
                {
                    match value {
                        TransferValue::Scalar(scalar) => {
                            Ok(TransferValue::Scalar(code.normalize(*scalar)?))
                        }
                        TransferValue::Unknown(_) => Ok(value.clone()),
                        TransferValue::Address(_) => {
                            Err("temp_type_mismatch: address as word".into())
                        }
                    }
                }
                Temporary::Scalar(stored, _) => {
                    Err(format!("temp_type_mismatch: {stored:?}/{code:?}"))
                }
                Temporary::Aggregate(_) => Err(format!("temp_type_mismatch: aggregate/{code:?}")),
            },
        }
    }

    fn set(
        &self,
        memory: &mut Memory,
        temps: &mut [Option<Temporary<'_>>],
        v: Scalar,
    ) -> Result<()> {
        self.set_transfer(memory, temps, TransferValue::Scalar(v))
    }

    fn increment_word(&self, mem: &mut Memory, temps: &mut [Option<Temporary<'_>>]) -> Result<()> {
        let value = self.get(mem, temps)?.integer()? as u16;
        self.set(mem, temps, Scalar::Int(i64::from(value.wrapping_add(1))))
    }

    fn set_transfer(
        &self,
        memory: &mut Memory,
        temps: &mut [Option<Temporary<'_>>],
        v: TransferValue,
    ) -> Result<()> {
        match self {
            Self::Memory(arg) => memory.write_transfer(arg, v),
            Self::Temp { slot, code } => fc_trace::observe_circuit_write(
                &mut temps[*slot],
                || Some(format!("一時値 {}", slot + 1)),
                |value| {
                    Reading::new(
                        0,
                        Some(*code),
                        match value {
                            Some(Temporary::Scalar(_, value)) => value.scalar(),
                            _ => Err("temp_unwritten".into()),
                        },
                    )
                },
                |value| {
                    *value = Some(Temporary::Scalar(*code, v));
                    Ok(())
                },
            ),
        }
    }
}

#[derive(Clone, Copy)]
enum Logic {
    Load,
    And,
    Or,
}
impl Logic {
    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "l" => Ok(Self::Load),
            "a" => Ok(Self::And),
            "o" => Ok(Self::Or),
            _ => Err(format!("unsupported FBD logic {raw}")),
        }
    }
}

// A plain contact can carry an unknown read until the next condition uses it.
// OFF determines AND, and ON determines OR, even when the other side is unknown.
fn combine_contacts(left: Result<bool>, right: Result<bool>, dominant: bool) -> Result<bool> {
    if left.as_ref() == Ok(&dominant) || right.as_ref() == Ok(&dominant) {
        Ok(dominant)
    } else {
        left.and(right)
    }
}

fn known_condition(loaded: &Option<Result<bool>>) -> Result<bool> {
    loaded.as_ref().ok_or("no_condition")?.clone()
}

enum Test {
    Bit {
        arg: Operand,
        negated: bool,
        edge: Option<(usize, bool)>,
    },
    Compare(String, Operand, Operand),
}
enum Op {
    Contact(Logic, Test),
    Branch(String),
    End,
    For {
        count: Arg,
        gated: bool,
    },
    Next {
        gated: bool,
    },
    Interrupt(bool),
    Return,
    Out(Operand),
    Move(Operand, Operand),
    AggregateMove(AggregateMove),
    /// Between STRING labels of the same size, as the reader has checked. One that has a
    /// device is held to its declared size by the memory; the others never hold more.
    MoveText(Arg, Arg),
    SaveAggregate(AggregateOperand, usize),
    RestoreAggregate(usize, AggregateOperand),
    Complement(Operand, Operand),
    Free(usize),
    Call(Function),
    UserSt(Arc<FunctionLayout>, StProgram, crate::fc_trace::SharedSite),
    InlineSt(StProgram),
    UserLd(Arc<fb::LdFunction>),
    UserFbd(Arc<UserFunction>),
    Bound(BoundFunction),
    CallFb(
        Body,
        String,
        Option<Box<fc_trace::SharedSite>>,
        Vec<(String, Arg)>,
    ),
    SendAttempt(usize),
    LdOutput(Box<Row>),
}

impl Op {
    fn bind_labels(&mut self, compiler: &mut fb::Compiler<'_>) {
        match self {
            Self::Contact(_, Test::Bit { arg, .. }) | Self::Out(arg) => arg.bind_labels(compiler),
            Self::Contact(_, Test::Compare(_, a, b))
            | Self::Move(a, b)
            | Self::Complement(a, b) => {
                a.bind_labels(compiler);
                b.bind_labels(compiler);
            }
            Self::MoveText(a, b) => {
                compiler.bind_arg(a);
                compiler.bind_arg(b);
            }
            Self::For { count, .. } => compiler.bind_arg(count),
            Self::Call(function) => function.bind_labels(compiler),
            Self::AggregateMove(transfer) => transfer.bind_labels(compiler),
            Self::SaveAggregate(operand, _) | Self::RestoreAggregate(_, operand) => {
                operand.bind_labels(compiler)
            }
            Self::Bound(function) => function.bind_labels(compiler),
            _ => {}
        }
    }
}

/// A standalone FC entered from ST has the same label layout as the caller,
/// while only an FBD or LD call site can prepare nested LD functions and FBs.
pub(crate) enum CompileContext<'a, 'ir> {
    Site(fb::Caller<'a, 'ir>),
    Standalone(Option<&'a mut fb::Compiler<'ir>>),
}

impl<'ir> CompileContext<'_, 'ir> {
    fn labels(&mut self) -> Option<&mut fb::Compiler<'ir>> {
        match self {
            Self::Site(site) => Some(site.compiler),
            Self::Standalone(compiler) => compiler.as_deref_mut(),
        }
    }

    fn function_row(&mut self) -> CompileContext<'_, 'ir> {
        match self {
            Self::Site(site) => CompileContext::Site(fb::Caller {
                compiler: site.compiler,
                enclosing: None,
                arguments: None,
            }),
            Self::Standalone(compiler) => CompileContext::Standalone(compiler.as_deref_mut()),
        }
    }
}

pub(crate) struct UserFunction {
    layout: Arc<FunctionLayout>,
    rows: Vec<FbdRow>,
    trace: fc_trace::SharedSite,
}

impl UserFunction {
    pub(crate) fn compile(
        pou: &str,
        body: &gx3sim_ir::fbd::FunctionBody,
        labels: &LabelShapes,
        section: &FbdSection,
        depth: usize,
        context: &mut CompileContext<'_, '_>,
    ) -> Result<Self> {
        if depth >= MAX_CALL_DEPTH {
            return Err(format!("function_call_depth: {}", body.name));
        }
        let mut edge = 0;
        let mut rows = Vec::with_capacity(body.rows.len());
        for (index, row) in body.rows.iter().enumerate() {
            let sheet = FbdSheet {
                key: (body.name.clone(), index.to_string()),
                row: row.clone(),
            };
            let mut prepared = FbdRow::compile_at_depth(
                &sheet,
                labels,
                Some(section),
                &mut edge,
                context.function_row(),
                depth + 1,
            )?;
            prepared.trace_ops = row
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    MilEntry::Instruction(inst) => Some((inst.position, inst.operation.clone())),
                    _ => None,
                })
                .collect();
            rows.push(prepared);
        }
        Ok(Self {
            layout: Arc::new(FunctionLayout::new(&body.table, &body.classes)),
            rows,
            trace: fc_trace::SharedSite::diagram(pou, &body.table, labels, &body.classes),
        })
    }

    pub(crate) fn depth(&self) -> usize {
        FbdRow::body_depth(&self.rows)
    }

    pub(crate) fn run(&self, mem: &mut Memory, edges: &mut [bool], site: &str) -> Result<()> {
        mem.call_function(&self.layout, |mem| {
            self.trace.run_at(mem, site, |mem, trace| {
                fc_trace::with_call(trace, || {
                    for (index, row) in self.rows.iter().enumerate() {
                        if row
                            .execute_at(mem, edges, trace.map(|_| index + 1))?
                            .is_some()
                        {
                            break;
                        }
                    }
                    Ok(())
                })
            })
        })
    }
}

enum BoundFunction {
    Increment(Operand),
    Clock(Box<[Arg; 7]>),
    DateSeconds(Box<[Arg; 6]>, Operand),
    Pulse {
        slot: usize,
        rising: bool,
        target: Operand,
    },
    Rising {
        slot: usize,
        operation: RisingAction,
        target: Operand,
    },
    BlockMove(Vec<Arg>, Vec<Arg>),
    RisingBlockMove(usize, Vec<Arg>, Vec<Arg>),
    BlockMoveToReals(Vec<Arg>, Vec<Arg>),
    BlockFill(Operand, Vec<Arg>),
}

enum RisingAction {
    Move(Operand),
    Flip,
    Increment,
}

impl BoundFunction {
    fn bind_labels(&mut self, compiler: &mut fb::Compiler<'_>) {
        match self {
            Self::Increment(target) | Self::Pulse { target, .. } => target.bind_labels(compiler),
            Self::Rising {
                operation, target, ..
            } => {
                if let RisingAction::Move(source) = operation {
                    source.bind_labels(compiler);
                }
                target.bind_labels(compiler);
            }
            Self::Clock(words) => words.iter_mut().for_each(|arg| compiler.bind_arg(arg)),
            Self::DateSeconds(words, target) => {
                words.iter_mut().for_each(|arg| compiler.bind_arg(arg));
                target.bind_labels(compiler);
            }
            Self::BlockMove(source, target)
            | Self::RisingBlockMove(_, source, target)
            | Self::BlockMoveToReals(source, target) => {
                source
                    .iter_mut()
                    .chain(target)
                    .for_each(|arg| compiler.bind_arg(arg));
            }
            Self::BlockFill(source, targets) => {
                source.bind_labels(compiler);
                targets.iter_mut().for_each(|arg| compiler.bind_arg(arg));
            }
        }
    }

    fn compile(
        frame: &FunctionFrame,
        labels: &LabelShapes,
        slots: &mut HashMap<String, usize>,
        edge: &mut usize,
    ) -> Result<Self> {
        let model = frame.model.as_ref().ok_or("unbound function")?;
        if frame.stop.is_some() || !model.enable || model.version != "fbd-mil-provisional-1" {
            return Err(format!("unsupported FBD bound function: {}", model.name));
        }
        let [(row, code)] = model.outputs.as_slice() else {
            return Err("bound output missing".into());
        };
        let target = port_actual(&frame.targets, *row)?;
        match (
            model.name.as_str(),
            model.kind.as_str(),
            model.edge.as_deref(),
            code.as_str(),
        ) {
            ("DATERD", "clock_read", None, "Awa") if *row == 1 && model.inputs.is_empty() => Ok(
                Self::Clock(Box::new(Arg::clock_words(target, labels, true)?)),
            ),
            ("DATE2SEC_U", "date_to_seconds", None, "A32")
                if *row == 2 && model.inputs.as_slice() == [(1, "Awa".to_owned())] =>
            {
                let source = port_actual(&frame.sources, 1)?;
                Ok(Self::DateSeconds(
                    Box::new(Arg::clock_words(source, labels, false)?),
                    Operand::parse(target, code, true, labels, slots)?,
                ))
            }
            ("PLS", "pulse", Some("rising"), "Abl") | ("PLF", "pulse", Some("falling"), "Abl")
                if *row == 1 && model.inputs.is_empty() =>
            {
                let slot = *edge;
                *edge = edge.checked_add(1).ok_or("edge index overflow")?;
                Ok(Self::Pulse {
                    slot,
                    rising: model.name == "PLS",
                    target: Operand::parse(target, code, true, labels, slots)?,
                })
            }
            ("MOVP", "transfer", Some("rising"), "A16")
            | ("EMOVP", "transfer", Some("rising"), "Ar32")
                if *row == 2 && model.inputs.as_slice() == [(1, code.clone())] =>
            {
                let slot = *edge;
                *edge = edge.checked_add(1).ok_or("edge index overflow")?;
                Ok(Self::Rising {
                    slot,
                    operation: RisingAction::Move(Operand::parse(
                        port_actual(&frame.sources, 1)?,
                        code,
                        false,
                        labels,
                        slots,
                    )?),
                    target: Operand::parse(target, code, true, labels, slots)?,
                })
            }
            ("INC", "increment", None, "A16") if *row == 1 && model.inputs.is_empty() => Ok(
                Self::Increment(Operand::parse(target, code, true, labels, slots)?),
            ),
            ("FF", "flip", Some("rising"), "Abl")
            | ("INCP", "increment", Some("rising"), "A16")
                if *row == 1 && model.inputs.is_empty() =>
            {
                let slot = *edge;
                *edge = edge.checked_add(1).ok_or("edge index overflow")?;
                Ok(Self::Rising {
                    slot,
                    operation: if model.name == "FF" {
                        RisingAction::Flip
                    } else {
                        RisingAction::Increment
                    },
                    target: Operand::parse(target, code, true, labels, slots)?,
                })
            }
            ("BMOVP", "block_move", Some("rising"), "A16")
                if *row == 3
                    && model.inputs.as_slice()
                        == [(1, "A16".to_owned()), (2, "A16".to_owned())] =>
            {
                let count = Arg::constant_word(port_actual(&frame.sources, 2)?)?;
                let source = port_actual(&frame.sources, 1)?;
                let slot = *edge;
                *edge = edge.checked_add(1).ok_or("edge index overflow")?;
                Ok(Self::RisingBlockMove(
                    slot,
                    Arg::block_words(source, "A16", false, labels, count)?,
                    Arg::block_words(target, "A16", true, labels, count)?,
                ))
            }
            ("BMOV", "block_move", None, target_type) if *row == 3 => {
                let [(1, source_type), (2, count_type)] = model.inputs.as_slice() else {
                    return Err("unsupported BMOV inputs".into());
                };
                if count_type != "A16" {
                    return Err("unsupported BMOV count type".into());
                }
                let count = Arg::constant_word(port_actual(&frame.sources, 2)?)?;
                let source = port_actual(&frame.sources, 1)?;
                match (source_type.as_str(), target_type, count) {
                    ("Ar32" | "A16" | "Awa", "Awa", _) => {
                        Self::move_to_array(source, source_type, target, count, labels)
                    }
                    ("Awa" | "A16", "A16", _) => Ok(Self::BlockMove(
                        Arg::block_words(source, "A16", false, labels, count)?,
                        Arg::block_words(target, "A16", true, labels, count)?,
                    )),
                    ("A32", "A16", 1) | ("A16", "A32", 1) => Ok(Self::BlockMove(
                        vec![Arg::scalar_low_word(source, source_type, false, labels)?],
                        vec![Arg::scalar_low_word(target, target_type, true, labels)?],
                    )),
                    _ => Err("unsupported BMOV signature or block length".into()),
                }
            }
            ("FMOV", "block_fill", None, "A16")
                if *row == 3
                    && model.inputs.as_slice()
                        == [(1, "A16".to_owned()), (2, "A16".to_owned())] =>
            {
                let count = Arg::constant_word(port_actual(&frame.sources, 2)?)?;
                Ok(Self::BlockFill(
                    Operand::parse(port_actual(&frame.sources, 1)?, "A16", false, labels, slots)?,
                    Arg::block_words(target, "A16", true, labels, count)?,
                ))
            }
            _ => Err(format!("unsupported FBD bound function: {}", model.name)),
        }
    }

    fn move_to_array(
        source: &str,
        source_type: &str,
        target: &str,
        count: u32,
        labels: &LabelShapes,
    ) -> Result<Self> {
        if source_type == "Ar32" {
            // The observed REAL formal names the first D word of the block.
            let address = source
                .strip_prefix("d{s=D:a=")
                .and_then(|s| s.strip_suffix(":vt=r}"));
            if !address.is_some_and(|a| !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit())) {
                return Err(format!("block_unresolved: {source} as Ar32"));
            }
        }
        let words = Arg::block_words(source, "A16", false, labels, count)?;
        let leaf = member_fields(target).map_or(target, |(_, member)| member);
        let Some((Some(6), dimensions)) = labels.declarations.get(leaf) else {
            return Ok(Self::BlockMove(
                words,
                Arg::block_words(target, "A16", true, labels, count)?,
            ));
        };
        let [(first, length)] = dimensions.as_slice() else {
            return Err(format!("block_unresolved: {target}"));
        };
        if !count.is_multiple_of(2) || i64::from(count / 2) > *length {
            return Err(format!("block_unresolved: {target}"));
        }
        let mut elements = Vec::with_capacity((count / 2) as usize);
        for offset in 0..count / 2 {
            let index = first
                .checked_add(i64::from(offset))
                .and_then(|n| i32::try_from(n).ok())
                .ok_or("array index out of range")?;
            elements.push(Arg::parse(&element_key(target, index), "Ar32", true)?);
        }
        Ok(Self::BlockMoveToReals(words, elements))
    }

    fn run(
        &self,
        mem: &mut Memory,
        temps: &mut [Option<Temporary<'_>>],
        edges: &mut [bool],
        enabled: bool,
    ) -> Result<()> {
        match self {
            Self::Increment(target) if enabled => target.increment_word(mem, temps),
            Self::Clock(words) if enabled => mem.clock_transfer(true, words),
            Self::DateSeconds(source, target) if enabled => {
                let mut words = [0; 6];
                for (word, arg) in words.iter_mut().zip(source.iter()) {
                    *word = mem.read(arg)?.integer()? as i32;
                }
                target.set(mem, temps, Scalar::Int(i64::from(date_to_seconds(words)?)))
            }
            Self::Pulse {
                slot,
                rising,
                target,
            } => {
                let before = std::mem::replace(&mut edges[*slot], enabled);
                let pulse = if *rising {
                    enabled && !before
                } else {
                    before && !enabled
                };
                target.set(mem, temps, Scalar::Bool(pulse))
            }
            Self::Rising {
                slot,
                operation,
                target,
            } => {
                let before = std::mem::replace(&mut edges[*slot], enabled);
                if enabled && !before {
                    let value = match operation {
                        RisingAction::Move(source) => source.get(mem, temps)?,
                        RisingAction::Flip => Scalar::Bool(!target.get(mem, temps)?.bit()?),
                        RisingAction::Increment => return target.increment_word(mem, temps),
                    };
                    target.set(mem, temps, value)?;
                }
                Ok(())
            }
            Self::BlockMove(source, target)
            | Self::BlockMoveToReals(source, target)
            | Self::RisingBlockMove(_, source, target) => {
                let previous = match self {
                    Self::RisingBlockMove(slot, ..) => {
                        std::mem::replace(&mut edges[*slot], enabled)
                    }
                    _ => false,
                };
                if !enabled || previous {
                    return Ok(());
                }
                if matches!(self, Self::BlockMoveToReals(..)) {
                    let words = source
                        .iter()
                        .map(|arg| mem.read(arg))
                        .collect::<Result<Vec<_>>>()?;
                    let (pairs, _) = words.as_chunks::<2>();
                    for (arg, [low, high]) in target.iter().zip(pairs) {
                        let low = u32::from(low.integer()? as u16);
                        let high = u32::from(high.integer()? as u16);
                        mem.write(arg, Scalar::Float(Real32::from_bits(low | high << 16)?))?;
                    }
                } else {
                    let words = source
                        .iter()
                        .map(|arg| mem.read_transfer(arg))
                        .collect::<Result<Vec<_>>>()?;
                    for (arg, value) in target.iter().zip(words) {
                        mem.write_transfer(arg, value)?;
                    }
                }
                Ok(())
            }
            Self::BlockFill(source, target) if enabled => {
                let word = source.get(mem, temps)?;
                for arg in target {
                    mem.write(arg, word)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn port_actual(ports: &gx3sim_ir::fbd::PortMoves, row: i64) -> Result<&str> {
    let mut matching = ports.iter().filter(|(ordinal, _, _)| *ordinal == row);
    match (matching.next(), matching.next()) {
        (Some((_, name, _)), None) => Ok(name),
        _ => Err(format!("bound actual unresolved: {row}")),
    }
}

fn compile_control(frame: &FunctionFrame, labels: &LabelShapes) -> Result<Op> {
    let model = frame.model.as_ref().ok_or("unbound control frame")?;
    let enable_output = (-3, "Abl".to_owned());
    let enable_input = (-2, "Abl".to_owned());
    let valid = frame.stop.is_none()
        && model.enable
        && !model.bound
        && model.edge.is_none()
        && model.version == "fbd-mil-provisional-1"
        && model.outputs.is_empty()
        && frame.writes.iter().eq([&enable_output, &enable_input]
            .into_iter()
            .chain(&model.inputs))
        && (frame.reads.as_slice() == [enable_output]
            || (model.name != "FOR" && frame.reads.is_empty()));
    if valid {
        match (
            model.name.as_str(),
            model.kind.as_str(),
            model.inputs.as_slice(),
        ) {
            ("DI", "interrupt_disable", []) => return Ok(Op::Interrupt(false)),
            ("EI", "interrupt_enable", []) => return Ok(Op::Interrupt(true)),
            ("NEXT", "loop_end", []) => return Ok(Op::Next { gated: true }),
            ("FOR", "loop_start", [(1, code)]) if code == "A16" => {
                let count = Arg::for_ld(&format!("_lid/{}/1", frame.table), code, false, labels)?;
                return Ok(Op::For { count, gated: true });
            }
            _ => {}
        }
    }
    Err(format!("unsupported FBD control frame: {}", model.name))
}

pub(crate) struct FbdRow {
    ops: Vec<(usize, Op)>,
    slots: usize,
    nested_calls: usize,
    trace_ops: HashMap<usize, String>,
}

impl FbdRow {
    /// True only when StReturn was taken. END finishes just this worksheet.
    pub fn run(&self, mem: &mut Memory, edges: &mut [bool]) -> Result<bool> {
        mem.with_function_scope(|mem| Ok(self.execute(mem, edges)? == Some(true)))
    }

    pub fn run_scheduled(&self, mem: &mut Memory, edges: &mut [bool], key: &str) -> Result<bool> {
        let Some(index) = (fc_trace::requested())
            .then(|| fc_trace::begin(key, "FBDシート"))
            .flatten()
        else {
            return self.run(mem, edges);
        };
        fc_trace::with_call(Some(index), || {
            mem.with_function_scope(|mem| Ok(self.execute_at(mem, edges, Some(1))? == Some(true)))
        })
    }

    pub fn run_body(rows: &[Self], mem: &mut Memory, edges: &mut [bool]) -> Result<()> {
        Self::run_body_traced(rows, mem, edges, false)
    }

    pub fn run_body_traced(
        rows: &[Self],
        mem: &mut Memory,
        edges: &mut [bool],
        tracing: bool,
    ) -> Result<()> {
        mem.with_function_scope(|mem| {
            for (index, row) in rows.iter().enumerate() {
                if row
                    .execute_at(mem, edges, tracing.then_some(index + 1))?
                    .is_some()
                {
                    break;
                }
            }
            Ok(())
        })
    }

    fn execute(&self, mem: &mut Memory, edges: &mut [bool]) -> Result<Option<bool>> {
        self.execute_at(mem, edges, None)
    }

    fn execute_at(
        &self,
        mem: &mut Memory,
        edges: &mut [bool],
        trace_sheet: Option<usize>,
    ) -> Result<Option<bool>> {
        let mut temps = Vec::with_capacity(self.slots);
        temps.resize_with(self.slots, || None);
        let mut loaded = None;
        let mut blocks = Vec::new();
        let mut saved = Vec::new();
        let mut index = 0;
        // The first operation in each open loop and its turns left, or none if the FOR was not enabled.
        let mut loops: Vec<(usize, Option<i16>)> = Vec::new();
        let mut passes = 0;
        while let Some((position, op)) = self.ops.get(index) {
            index += 1;
            let mut execute = || -> Result<Option<bool>> {
                match op {
                    Op::Free(slot) => temps[*slot] = None,
                    Op::Contact(logic, test) => {
                        let mut evaluate = || -> Result<bool> {
                            Ok(match test {
                                Test::Bit { arg, negated, edge } => {
                                    let current = arg.get(mem, &temps)?.bit()?;
                                    let fired = if let Some((site, rising)) = edge {
                                        let old = std::mem::replace(
                                            edges
                                                .get_mut(*site)
                                                .ok_or("missing FBD edge memory")?,
                                            current,
                                        );
                                        if *rising {
                                            current && !old
                                        } else {
                                            old && !current
                                        }
                                    } else {
                                        current
                                    };
                                    fired != *negated
                                }
                                Test::Compare(operation, left, right) => {
                                    // All supported integer widths fit exactly in binary64.
                                    let numeric =
                                        |operand: &Operand| match operand.get(mem, &temps)? {
                                            Scalar::Float(value) => Ok(value.as_f64()),
                                            value => value.integer().map(|n| n as f64),
                                        };
                                    let a = numeric(left)?;
                                    let b = numeric(right)?;
                                    match operation.as_str() {
                                        "EQ" => a == b,
                                        "NE" => a != b,
                                        "LT" => a < b,
                                        "LE" => a <= b,
                                        "GT" => a > b,
                                        "GE" => a >= b,
                                        _ => unreachable!(),
                                    }
                                }
                            })
                        };
                        let value = match evaluate() {
                            Err(error)
                                if matches!(
                                    test,
                                    Test::Bit { edge: None, .. } | Test::Compare(..)
                                ) && (error.starts_with("opaque_value_split:")
                                    || error.starts_with("indeterminate_value_used:")) =>
                            {
                                Err(error)
                            }
                            result => Ok(result?),
                        };
                        loaded = Some(match logic {
                            Logic::Load => {
                                blocks.extend(loaded.take());
                                value
                            }
                            Logic::And => {
                                combine_contacts(loaded.take().ok_or("no_condition")?, value, false)
                            }
                            Logic::Or => {
                                combine_contacts(loaded.take().ok_or("no_condition")?, value, true)
                            }
                        });
                    }
                    Op::Branch(name) => {
                        let power = loaded.take().ok_or("no_condition")?;
                        loaded = Some(match name.as_str() {
                            "INV" => power.map(|value| !value),
                            "MPS" => {
                                saved.push(power.clone());
                                power
                            }
                            "MRD" => saved.last().ok_or("branch_underflow: MRD")?.clone(),
                            "MPP" => saved.pop().ok_or("branch_underflow: MPP")?,
                            "ANB" => combine_contacts(
                                blocks.pop().ok_or("branch_underflow: ANB")?,
                                power,
                                false,
                            ),
                            "ORB" => combine_contacts(
                                blocks.pop().ok_or("branch_underflow: ORB")?,
                                power,
                                true,
                            ),
                            _ => unreachable!(),
                        });
                    }
                    Op::Interrupt(enable) => {
                        if known_condition(&loaded)? {
                            mem.interrupts_enabled = *enable;
                        }
                    }
                    Op::For { count, gated } => {
                        let turns = if !gated || known_condition(&loaded)? {
                            let count = mem.read(count)?.integer()? as i16;
                            Some(count.max(1) - 1)
                        } else {
                            None
                        };
                        loops.push((index, turns));
                    }
                    Op::Next { gated } => {
                        // Each box has an enable of its own, so one of a pair can run without the other.
                        let enabled = !gated || known_condition(&loaded)?;
                        let (start, turns) = loops.last_mut().ok_or("next_without_for")?;
                        match (turns, enabled) {
                            (None, true) => return Err("next_without_for: NEXT".into()),
                            (Some(_), false) => return Err("for_unclosed: FOR".into()),
                            (None, false) | (Some(0), true) => {
                                loops.pop();
                            }
                            (Some(remaining), true) => {
                                passes += 1;
                                if passes > 1_000_000 {
                                    return Err("loop_limit: NEXT".into());
                                }
                                *remaining -= 1;
                                index = *start;
                            }
                        }
                    }
                    Op::End => return Ok(Some(false)),
                    Op::LdOutput(row) => {
                        if known_condition(&loaded)?
                            && !matches!(
                                row.resume(mem, edges, &mut RowState::powered())?,
                                RowFlow::Next
                            )
                        {
                            return Err("unsupported FBD LD-form control flow".into());
                        }
                    }
                    Op::Call(function) => {
                        if known_condition(&loaded)? {
                            function.run(mem)?;
                        }
                    }
                    Op::Bound(function) => {
                        function.run(mem, &mut temps, edges, known_condition(&loaded)?)?;
                    }
                    Op::UserSt(layout, program, site) => {
                        if known_condition(&loaded)? {
                            mem.call_function(layout, |mem| {
                                site.run(mem, |mem, trace| program.run_traced(mem, edges, trace))
                            })?;
                        }
                    }
                    Op::InlineSt(program) => program.run(mem, edges)?,
                    Op::UserLd(function) => {
                        if known_condition(&loaded)? {
                            let site =
                                fc_trace::requested().then(|| format!("FBD · MIL {position}"));
                            function.run_at(mem, site.as_deref().unwrap_or_default())?;
                        }
                    }
                    Op::UserFbd(function) => {
                        if known_condition(&loaded)? {
                            let site =
                                fc_trace::requested().then(|| format!("FBD · MIL {position}"));
                            function.run(mem, edges, site.as_deref().unwrap_or_default())?;
                        }
                    }
                    Op::CallFb(body, key, site, references) => {
                        if known_condition(&loaded)? {
                            mem.with_fb_references(references, |mem| {
                                body.run_from_fbd(mem, edges, key, *position, site.as_deref())
                            })?;
                        }
                    }
                    Op::SendAttempt(site) => {
                        let power = known_condition(&loaded)?;
                        let old = std::mem::replace(
                            edges.get_mut(*site).ok_or("missing FBD edge memory")?,
                            power,
                        );
                        if power && !old {
                            // The reference trial has no remote station. It records
                            // the pulse without reading or writing completion devices.
                            mem.send_attempts += 1;
                        }
                    }
                    Op::Return => {
                        if known_condition(&loaded)? {
                            return Ok(Some(true));
                        }
                    }
                    Op::Out(dest) => {
                        dest.set(mem, &mut temps, Scalar::Bool(known_condition(&loaded)?))?
                    }
                    Op::Move(source, dest) => {
                        if known_condition(&loaded)? {
                            let value = source.get_transfer(mem, &temps)?;
                            fc_trace::circuit_transfer(|| {
                                Some((source.trace_target()?, dest.trace_target()?))
                            });
                            dest.set_transfer(mem, &mut temps, value)?;
                        }
                    }
                    Op::AggregateMove(transfer) => {
                        if known_condition(&loaded)? {
                            transfer.run(mem)?;
                        }
                    }
                    Op::MoveText(source, target) => {
                        if known_condition(&loaded)? {
                            mem.copy_text_with_limit(source, target, 255)?;
                        }
                    }
                    Op::SaveAggregate(source, slot) => {
                        if known_condition(&loaded)? {
                            temps[*slot] = Some(Temporary::Aggregate(source.read(mem)?));
                        }
                    }
                    Op::RestoreAggregate(slot, target) => {
                        if known_condition(&loaded)? {
                            let Temporary::Aggregate(snapshot) =
                                temps[*slot].as_ref().ok_or("temp_unwritten")?
                            else {
                                return Err("temp_type_mismatch: expected aggregate".into());
                            };
                            target.write(mem, snapshot)?;
                        }
                    }
                    Op::Complement(source, dest) => {
                        if known_condition(&loaded)? {
                            let value = source.get(mem, &temps)?.bit()?;
                            dest.set(mem, &mut temps, Scalar::Bool(!value))?;
                        }
                    }
                }
                Ok(None)
            };
            let result = if let Some(sheet) = trace_sheet {
                let _scope = fc_trace::enter_circuit(Some(Circuit::Fbd {
                    sheet,
                    position: *position,
                    operation: self
                        .trace_ops
                        .get(position)
                        .cloned()
                        .unwrap_or_else(|| "MIL".into()),
                }));
                let result = execute();
                fc_trace::circuit_step(
                    loaded
                        .as_ref()
                        .and_then(|value| value.as_ref().ok())
                        .copied(),
                    if result.is_ok() { "evaluated" } else { "error" },
                );
                result
            } else {
                execute()
            };
            match result {
                Ok(Some(returned)) => return Ok(Some(returned)),
                Ok(None) => {}
                Err(error) => {
                    if !mem.skip_operation_error(&error, || format!("FBD MIL {position}: {error}"))
                    {
                        return Err(format!("FBD MIL {position}: {error}"));
                    }
                }
            }
        }
        if !loops.is_empty() {
            return Err("for_unclosed: FOR".into());
        }
        Ok(None)
    }
}

impl FbdRow {
    pub fn compile(
        sheet: &FbdSheet,
        labels: &LabelShapes,
        section: Option<&FbdSection>,
        next_edge: &mut usize,
        fb: Option<&mut fb::Compiler<'_>>,
    ) -> Result<Self> {
        let caller = match fb {
            Some(compiler) => CompileContext::Site(fb::Caller {
                compiler,
                enclosing: None,
                arguments: None,
            }),
            None => CompileContext::Standalone(None),
        };
        Self::compile_at_depth(sheet, labels, section, next_edge, caller, 0)
    }

    pub(crate) fn body_depth(rows: &[Self]) -> usize {
        1 + rows.iter().map(|row| row.nested_calls).max().unwrap_or(0)
    }

    pub(crate) fn compile_at_depth(
        sheet: &FbdSheet,
        labels: &LabelShapes,
        section: Option<&FbdSection>,
        next_edge: &mut usize,
        mut context: CompileContext<'_, '_>,
        depth: usize,
    ) -> Result<Self> {
        let row = &sheet.row;
        let in_function = depth > 0
            && !matches!(
                context,
                CompileContext::Site(fb::Caller {
                    enclosing: Some(_),
                    ..
                })
            );
        let aggregates = section.and_then(|section| section.aggregates.as_ref());
        let binding = &row.binding;
        if let Some(stop) = &binding.stop {
            return Err(format!("FBD {:?}: unimplemented:{stop}", sheet.key));
        }
        let mut slots = HashMap::new();
        let mut ld_forms: HashMap<_, _> =
            binding.ld_forms.iter().map(|f| (f.position, f)).collect();
        let mut calls: HashMap<_, _> = binding.functions.iter().map(|f| (f.position, f)).collect();
        let mut skipped = HashSet::new();
        for frame in &binding.functions {
            if let Some(model) = frame
                .model
                .as_ref()
                .filter(|m| m.bound && frame.stop.is_none())
            {
                skipped.extend(
                    frame
                        .sources
                        .iter()
                        .filter(|(row, _, _)| model.inputs.iter().any(|(input, _)| input == row))
                        .map(|(_, _, position)| *position),
                );
                skipped.extend(
                    frame
                        .targets
                        .iter()
                        .filter(|(row, _, _)| model.outputs.iter().any(|(output, _)| output == row))
                        .map(|(_, _, position)| *position),
                );
            }
        }
        let mut fb_calls: HashMap<_, _> =
            binding.fb_calls.iter().map(|f| (f.position, f)).collect();
        let mut in_frame = None;
        let mut in_fb_frame = None;
        let mut edge = *next_edge;
        let mut ops = Vec::new();
        let mut loop_depth = 0;
        let mut users: HashMap<&str, Arc<UserFunction>> = HashMap::new();
        let mut entries = row.entries.iter();
        while let Some(entry) = entries.next() {
            let position = entry.position();
            if skipped.contains(&position) {
                continue;
            }
            let op = match entry {
                MilEntry::Instruction(inst) if inst.operation == "FUNCALL" => {
                    let frame = calls
                        .remove(&position)
                        .ok_or_else(|| format!("FBD MIL {position}: unbound FUNCALL"))?;
                    if in_frame != Some(false)
                        || inst.kind != "cl"
                        || !inst.logic_type.is_empty()
                        || inst.condition != "a"
                        || inst.operand_types.as_slice() != ["fun"]
                        || inst.operands != [format!("e{{id=_pouid/{}}}", frame.pou_id)]
                    {
                        return Err(format!("FBD MIL {position}: frame_unreadable"));
                    }
                    in_frame = Some(true);
                    if frame.model.is_none() && frame.stop.is_none() {
                        let program = section.ok_or("unsupported FBD function body")?;
                        if let Some(body) = program.functions.get(&frame.pou_id) {
                            if body.table != frame.table {
                                return Err(format!("FBD MIL {position}: function table differs"));
                            }
                            if !users.contains_key(frame.pou_id.as_str()) {
                                let compiled = UserFunction::compile(
                                    &frame.pou_id,
                                    body,
                                    labels,
                                    program,
                                    depth,
                                    &mut context,
                                )
                                .map_err(|e| format!("FBD MIL {position}: {e}"))?;
                                users.insert(&frame.pou_id, Arc::new(compiled));
                            }
                            ops.push((position, Op::UserFbd(users[frame.pou_id.as_str()].clone())));
                            continue;
                        }
                        if program.ld_functions.contains_key(&frame.pou_id) {
                            if depth >= MAX_CALL_DEPTH {
                                return Err(format!(
                                    "FBD MIL {position}: function_call_depth: {}",
                                    frame.pou_id
                                ));
                            }
                            let CompileContext::Site(caller) = &mut context else {
                                return Err("LD function compiler unavailable".into());
                            };
                            let compiled = caller
                                .compiler
                                .compile_ld_function(&frame.pou_id, &frame.table)
                                .map_err(|e| format!("FBD MIL {position}: {e}"))?;
                            ops.push((position, Op::UserLd(compiled)));
                            continue;
                        }
                        let body = program.st.function_body(&frame.pou_id)?.ok_or_else(|| {
                            format!(
                                "FBD MIL {position}: unsupported user function {}",
                                frame.pou_id
                            )
                        })?;
                        if depth >= MAX_CALL_DEPTH {
                            return Err(format!(
                                "FBD MIL {position}: function_call_depth: {}",
                                frame.pou_id
                            ));
                        }
                        if body.table != frame.table {
                            return Err(format!("FBD MIL {position}: ST function table differs"));
                        }
                        let classes = program
                            .table_classes
                            .get(&frame.table)
                            .ok_or("ST function formal classes missing")?;
                        Op::UserSt(
                            Arc::new(FunctionLayout::new(&frame.table, classes)),
                            StProgram::compile_function(
                                &body,
                                labels,
                                classes,
                                &frame.writes,
                                Some(&program.st),
                            )
                            .map_err(|e| format!("FBD MIL {position}: {e}"))?,
                            crate::fc_trace::SharedSite::new(
                                frame,
                                labels,
                                format!("FBD {} / {} · MIL {position}", sheet.key.0, sheet.key.1),
                            ),
                        )
                    } else if frame
                        .model
                        .as_ref()
                        .is_some_and(|m| matches!(m.name.as_str(), "DI" | "EI" | "FOR" | "NEXT"))
                    {
                        compile_control(frame, labels)
                            .map_err(|e| format!("FBD MIL {position}: {e}"))?
                    } else if frame.model.as_ref().is_some_and(|m| m.bound) {
                        Op::Bound(
                            BoundFunction::compile(frame, labels, &mut slots, &mut edge)
                                .map_err(|e| format!("FBD MIL {position}: {e}"))?,
                        )
                    } else {
                        Op::Call(
                            Function::compile(frame, labels)
                                .map_err(|e| format!("FBD MIL {position}: {e}"))?,
                        )
                    }
                }
                MilEntry::Instruction(inst) if inst.operation == "FBCALL" => {
                    let call = fb_calls
                        .remove(&position)
                        .ok_or_else(|| format!("FBD MIL {position}: fb_frame_unobserved"))?;
                    if in_fb_frame != Some(false)
                        || inst.kind != "cl"
                        || !inst.logic_type.is_empty()
                        || inst.condition != "a"
                        || inst.operand_types.as_slice() != ["fb"]
                    {
                        return Err(format!("FBD MIL {position}: fb_frame_unobserved"));
                    }
                    in_fb_frame = Some(true);
                    if in_function {
                        return Err(format!(
                            "FBD MIL {position}: function_edge_memory_not_modelled"
                        ));
                    }
                    let CompileContext::Site(caller) = &mut context else {
                        return Err("fb_body_unresolved".into());
                    };
                    let body = caller
                        .compile(call, &inst.operands, &mut edge, depth)
                        .map_err(|e| format!("FBD MIL {position}: {e}"))?;
                    Op::CallFb(
                        body,
                        format!("fb/{}", call.target.as_deref().unwrap_or_default()),
                        caller.fbd_trace_site(call),
                        if call.kind.as_deref() == Some("st") {
                            fb_device_references(
                                &row.entries,
                                call,
                                section.ok_or("FB section missing")?,
                                caller,
                            )?
                        } else {
                            Vec::new()
                        },
                    )
                }
                MilEntry::Instruction(inst) => if let Some(form) = ld_forms.remove(&position) {
                    compile_ld_output(sheet, inst, form, labels)
                } else {
                    compile_instruction(inst, labels, aggregates, &mut slots, &mut edge)
                }
                .map_err(|e| format!("FBD {:?} MIL {position}: {e}", sheet.key))?,
                MilEntry::Annotation(annotation) => match annotation.annotation.as_str() {
                    "@BE/DEF_TEMP" | "@FE/BODYSTART" | "@FE/BODYEND" => continue,
                    "@FE/FUN_START" if in_frame.is_none() && in_fb_frame.is_none() => {
                        in_frame = Some(false);
                        continue;
                    }
                    "@FE/FUN_END" if in_frame == Some(true) => {
                        in_frame = None;
                        continue;
                    }
                    "@FE/FB_START" if in_frame.is_none() && in_fb_frame.is_none() => {
                        in_fb_frame = Some(false);
                        continue;
                    }
                    "@FE/FB_END" if in_fb_frame == Some(true) => {
                        in_fb_frame = None;
                        continue;
                    }
                    "@BE/FREE_TEMP" => {
                        // Python pops the old value if one exists. A future write
                        // to the same ID creates a fresh value in the same slot.
                        let id = annotation.parameters.iter().rev().find(|(k, _)| k == "ID");
                        let Some(slot) = id.and_then(|(_, id)| slots.get(id)) else {
                            continue;
                        };
                        Op::Free(*slot)
                    }
                    "@FE/RETURN_DST" if entries.as_slice().iter().all(no_effect_after_return) => {
                        continue;
                    }
                    "@FE/IST_START" => {
                        let mut action = None;
                        loop {
                            match entries.next() {
                                Some(MilEntry::Annotation(a)) if a.annotation == "@BE/INLINE" => {
                                    if let Some(site) =
                                        binding.inline_actions.get(&a.position.to_string())
                                    {
                                        if in_function || action.is_some() {
                                            return Err(format!(
                                                "FBD MIL {position}: nested inline ST"
                                            ));
                                        }
                                        let body = site
                                            .decode_body()
                                            .map_err(|err| format!("FBD MIL {position}: {err}"))?;
                                        let st = gx3sim_ir::st::StSheet {
                                            key: sheet.key.clone(),
                                            body: Some(body),
                                            stop: None,
                                        };
                                        let enclosing = match &context {
                                            CompileContext::Site(site) => site.enclosing,
                                            CompileContext::Standalone(_) => None,
                                        };
                                        action = Some(StProgram::compile(
                                            &st,
                                            labels,
                                            &mut edge,
                                            section,
                                            ProjectCalls::Inline {
                                                compiler: context.labels(),
                                                enclosing,
                                            },
                                        )?);
                                    }
                                }
                                Some(MilEntry::Annotation(a)) if a.annotation == "@FE/IST_END" => {
                                    break;
                                }
                                _ => {
                                    return Err(format!(
                                        "FBD {:?} MIL {position}: annotation_unregistered: @FE/IST_START",
                                        sheet.key
                                    ));
                                }
                            }
                        }
                        match action {
                            Some(program) => Op::InlineSt(program),
                            None => continue,
                        }
                    }
                    name => {
                        return Err(format!(
                            "FBD {:?} MIL {position}: annotation_unregistered: {name}",
                            sheet.key
                        ));
                    }
                },
            };
            if in_function
                && matches!(
                    &op,
                    Op::Contact(_, Test::Bit { edge: Some(_), .. })
                        | Op::Bound(
                            BoundFunction::Pulse { .. }
                                | BoundFunction::Rising { .. }
                                | BoundFunction::RisingBlockMove(..)
                        )
                        | Op::SendAttempt(_)
                )
            {
                return Err(format!(
                    "FBD {:?} MIL {position}: function_edge_memory_not_modelled",
                    sheet.key
                ));
            }
            let loop_error = match &op {
                Op::For { .. } if loop_depth == crate::ld::MAX_DEPTH => Some("for_depth"),
                Op::Next { .. } if loop_depth == 0 => Some("next_without_for"),
                Op::Return if loop_depth > 0 => Some("return_in_loop"),
                Op::Contact(_, Test::Bit { edge: Some(_), .. }) if loop_depth > 0 => {
                    Some("edge_in_loop")
                }
                Op::Bound(BoundFunction::Pulse { .. } | BoundFunction::Rising { .. })
                    if loop_depth > 0 =>
                {
                    Some("edge_in_loop")
                }
                _ => None,
            };
            if let Some(error) = loop_error {
                return Err(format!("FBD {:?} MIL {position}: {error}", sheet.key));
            }
            match op {
                Op::For { .. } => loop_depth += 1,
                Op::Next { .. } => loop_depth -= 1,
                _ => {}
            }
            ops.push((position, op));
        }
        if loop_depth > 0 {
            return Err(format!("FBD {:?}: for_unclosed", sheet.key));
        }
        if !ld_forms.is_empty() {
            return Err("FBD LD output binding without instruction".into());
        }
        if in_frame.is_some() || in_fb_frame.is_some() || !calls.is_empty() || !fb_calls.is_empty()
        {
            return Err("frame_unreadable".into());
        }
        if let Some(labels) = context.labels() {
            for (_, op) in &mut ops {
                op.bind_labels(labels);
            }
        }
        *next_edge = edge;
        let nested_calls = ops
            .iter()
            .map(|(_, op)| match op {
                Op::CallFb(body, ..) => body.depth(),
                Op::UserFbd(function) => function.depth(),
                Op::UserSt(..) | Op::UserLd(_) => 1,
                _ => 0,
            })
            .max()
            .unwrap_or(0);
        Ok(Self {
            ops,
            slots: slots.len(),
            nested_calls,
            trace_ops: HashMap::new(),
        })
    }
}

fn no_effect_after_return(entry: &MilEntry) -> bool {
    match entry {
        MilEntry::Annotation(a) => matches!(a.annotation.as_str(), "@BE/FREE_TEMP" | "@FE/BODYEND"),
        MilEntry::Instruction(i) => matches!(
            (i.kind.as_str(), i.operation.as_str()),
            ("lct", "A") | ("cl", "END")
        ),
    }
}

fn compile_instruction(
    i: &MilInstruction,
    labels: &LabelShapes,
    aggregates: Option<&Aggregates>,
    slots: &mut HashMap<String, usize>,
    edge: &mut usize,
) -> Result<Op> {
    let unknown = || {
        format!(
            "instruction_unregistered: {}/{}/{}/{} {:?}",
            i.kind, i.operation, i.logic_type, i.condition, i.operand_types
        )
    };
    if i.operands.len() != i.operand_types.len() {
        return Err(unknown());
    }
    let mut arg =
        |n: usize, dest| Operand::parse(&i.operands[n], &i.operand_types[n], dest, labels, slots);
    let types: Vec<_> = i.operand_types.iter().map(String::as_str).collect();
    Ok(
        match (
            i.kind.as_str(),
            i.operation.as_str(),
            i.logic_type.as_str(),
            i.condition.as_str(),
            types.as_slice(),
        ) {
            ("lct", "A" | "B", "l" | "a" | "o", "a", ["Abl"])
            | ("lct", "A", "a", "p" | "f", ["Abl"]) => {
                let site = if i.condition == "a" {
                    None
                } else {
                    let slot = *edge;
                    *edge = edge.checked_add(1).ok_or("edge index overflow")?;
                    Some((slot, i.condition == "p"))
                };
                Op::Contact(
                    Logic::parse(&i.logic_type)?,
                    Test::Bit {
                        arg: arg(0, false)?,
                        negated: i.operation == "B",
                        edge: site,
                    },
                )
            }
            (
                "lct",
                op @ ("EQ" | "NE" | "LT" | "LE" | "GT" | "GE"),
                logic @ ("l" | "a" | "o"),
                "a",
                [a, b],
            ) if a == b && matches!(*a, "A16s" | "A32s" | "A16u" | "A32u" | "Ar32") => {
                let code = match *a {
                    "A16u" => "A16",
                    "A32u" => "A32",
                    code => code,
                };
                let left = Operand::parse(&i.operands[0], code, false, labels, slots)?;
                let right = Operand::parse(&i.operands[1], code, false, labels, slots)?;
                Op::Contact(Logic::parse(logic)?, Test::Compare(op.into(), left, right))
            }
            ("sct", op @ ("ANB" | "ORB" | "MPS" | "MRD" | "MPP" | "INV"), "", "a", []) => {
                Op::Branch(op.into())
            }
            ("m", "StReturn", "", "", []) => Op::Return,
            ("cl", "OUT", "", "a", ["Abl"]) => Op::Out(arg(0, true)?),
            ("cl", "MOV", "", "a", [a, b])
                if a == b && matches!(*a, "Abl" | "A16" | "A32" | "Ar32") =>
            {
                Op::Move(arg(0, false)?, arg(1, true)?)
            }
            ("cl", "MOV", "", "a", ["Ass", "Ass"]) => Op::MoveText(
                Arg::parse(&i.operands[0], "Ass", false)?,
                Arg::parse(&i.operands[1], "Ass", true)?,
            ),
            ("cl", "MOV", "", "a", [code @ ("Aba" | "Awa" | "Ast"), b]) if code == b => {
                let shapes = aggregates.ok_or("aggregate_shape_unresolved")?;
                let [source, target] = i.operands.as_slice() else {
                    return Err(unknown());
                };
                match (
                    temporary_slot(source, slots)?,
                    temporary_slot(target, slots)?,
                ) {
                    (None, Some(slot)) => Op::SaveAggregate(
                        AggregateOperand::compile(source, code, false, shapes)?,
                        slot,
                    ),
                    (Some(slot), None) => Op::RestoreAggregate(
                        slot,
                        AggregateOperand::compile(target, code, true, shapes)?,
                    ),
                    (None, None) => {
                        Op::AggregateMove(AggregateMove::compile(source, target, code, shapes)?)
                    }
                    (Some(_), Some(_)) => {
                        return Err("aggregate_move_unobserved: temporary to temporary".into());
                    }
                }
            }
            ("cl", "CML", "", "a", ["Abl", "Abl"]) => Op::Complement(arg(0, false)?, arg(1, true)?),
            ("cl", "G_SEND", "", "p", ["A16", "A16", "A16", "Aba"])
            | ("cl", "Z_BUFSND", "", "p", ["A16oss", "A16", "A16", "A16", "Aba"]) => {
                let site = *edge;
                *edge = edge.checked_add(1).ok_or("edge index overflow")?;
                Op::SendAttempt(site)
            }
            ("cl", "END", "", "a", []) => Op::End,
            _ => return Err(unknown()),
        },
    )
}

/// Use the registered LD implementation only for non-pulsed outputs whose
/// FBD semantics are to do nothing on an OFF worksheet condition.
fn compile_ld_output(
    sheet: &FbdSheet,
    i: &MilInstruction,
    form: &LdForm,
    labels: &LabelShapes,
) -> Result<Op> {
    if i.kind != "cl"
        || i.condition != "a"
        || !i.logic_type.is_empty()
        || i.operands.len() != i.operand_types.len()
        || i.operands.iter().any(|raw| raw.starts_with("tl{"))
        || !matches!(
            form.operation.as_str(),
            "INC"
                | "ADRSET"
                | "DINC"
                | "RST"
                | "SET"
                | "RST__16"
                | "RSET"
                | "EI"
                | "DI"
                | "BMOV"
                | "FMOV"
                | "WAND"
                | "WOR"
                | "WXOR"
                | "SFR"
                | "SFL"
                | "BRST"
                | "TEST"
                | "+"
                | "-"
                | "*"
                | "/"
                | "D+"
                | "D-"
                | "D*"
                | "D/"
                | "DDEC"
                | "E+"
                | "E-"
                | "E*"
                | "E/"
                | "INT2FLT"
                | "DINT2FLT"
                | "FLT2INT"
                | "FLT2DINT"
                | "INT2DINT"
                | "DINT2INT"
                | "LIMIT"
                | "DLIMIT"
                | "S.DBND"
                | "S.I"
                | "S.D"
                | "S.AMR"
                | "S.BUMP"
                | "S.MOUT"
                | "S.OUT2"
                | "S.BC"
                | "S.PSUM"
                | "S.PGS"
                | "S.SEL"
                | "S.PID"
                | "S.OUT1"
                | "S.DUTY"
                | "S.ONF2"
                | "S.ONF3"
                | "S.PIDP"
                | "S.SPI"
                | "S.IPD"
                | "S.BPI"
                | "S.R"
                | "S.DED"
                | "S.VLMT2"
                | "FOR"
                | "NEXT"
        )
    {
        return Err(format!(
            "unsupported FBD LD form: {} {}",
            form.operation, form.model
        ));
    }
    if matches!(form.operation.as_str(), "FOR" | "NEXT") {
        if i.operation == form.operation && form.version == "ld-loops-provisional-1" {
            match (i.operation.as_str(), form.model.as_str()) {
                ("FOR", "loop_start") if i.operand_types.as_slice() == ["A16"] => {
                    return Ok(Op::For {
                        count: Arg::for_ld(&i.operands[0], "A16", false, labels)?,
                        gated: false,
                    });
                }
                ("NEXT", "loop_end") if i.operands.is_empty() => {
                    return Ok(Op::Next { gated: false });
                }
                _ => {}
            }
        }
        return Err("unsupported FBD loop binding".into());
    }
    if matches!(form.operation.as_str(), "BMOV" | "FMOV")
        && !i.operands.get(2).is_some_and(|raw| raw.starts_with("c{"))
    {
        return Err("count_not_constant".into());
    }
    let instruction = Instruction {
        kind: "data".into(),
        ld_category: "cl".into(),
        ld_operation: form.operation.clone(),
        operation: i.operation.clone(),
        logic_type: i.logic_type.clone(),
        condition: i.condition.clone(),
        cell: i.position.to_string(),
        operands: i
            .operands
            .iter()
            .zip(&i.operand_types)
            .map(|(operand, type_code)| gx3sim_ir::Operand {
                operand: operand.clone(),
                type_code: type_code.clone(),
            })
            .collect(),
        model: ModelBinding::Bound {
            name: form.model.clone(),
            version: form.version.clone(),
            pulse: false,
        },
    };
    // None of these forms uses edge memory. Its model/version/type signature
    // is still verified by Step::compile, as it is for a normal LD row.
    let step = Step::compile(&instruction, 0, labels)?;
    Ok(Op::LdOutput(Box::new(Row {
        key: sheet.key.clone(),
        steps: vec![step],
        pointers: vec![],
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gx3sim_ir::fbd::{FbdRow as WireRow, RowBinding};

    #[test]
    fn standalone_functions_bind_labels_and_still_reject_nested_ld_calls() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/fbd-words.json.gz");
        let mut doc = gx3sim_ir::read_ir(path).unwrap();
        let section = doc.fbd.as_mut().unwrap();
        section.ld_functions.insert(
            "20".into(),
            gx3sim_ir::fbd::LdFunctionBody {
                table: "20".into(),
                name: "nested".into(),
                version: "ld-function-bodies-provisional-1".into(),
                rows: vec![],
            },
        );
        let section = doc.fbd.as_ref().unwrap();
        let function = |entries, functions| {
            serde_json::from_value(serde_json::json!({
            "table": "10", "name": "standalone", "classes": [],
            "rows": [{"entries": entries, "binding": {"functions": functions, "ld_forms": [], "fb_calls": []}}]
        })).unwrap()
        };
        let scalar = function(
            serde_json::json!([
                {"position": 1, "kind":"lct","operation":"A","logic_type":"l","condition":"a","operands":["SM400"],"operand_types":["Abl"]},
                {"position": 2, "kind":"cl","operation":"OUT","logic_type":"","condition":"a","operands":["_lid/10/-1"],"operand_types":["Abl"]}
            ]),
            serde_json::json!([]),
        );
        let call = function(
            serde_json::json!([
                {"position": 1, "annotation":"@FE/FUN_START","parameters":[]},
                {"position": 2, "kind":"cl","operation":"FUNCALL","logic_type":"","condition":"a","operands":["e{id=_pouid/20}"],"operand_types":["fun"]},
                {"position": 3, "annotation":"@FE/FUN_END","parameters":[]}
            ]),
            serde_json::json!([{"position":2,"table":"20","pou_id":"20","reads":[],"writes":[],"sources":[],"targets":[]}]),
        );
        let rows = Default::default();
        let mut compiler = fb::Compiler::new(&doc, &rows).with_initial_labels(Default::default());
        let mut context = CompileContext::Standalone(Some(&mut compiler));
        let compiled =
            UserFunction::compile("1", &scalar, &doc.labels, section, 0, &mut context).unwrap();
        assert_eq!(
            UserFunction::compile("2", &call, &doc.labels, section, 0, &mut context)
                .err()
                .as_deref(),
            Some("LD function compiler unavailable")
        );
        assert_eq!(compiler.label_slots.len(), 1);
        let mut memory = Memory::default();
        memory.install_label_slots(compiler.label_slots);
        let (result, trace) =
            fc_trace::capture("1", || compiled.run(&mut memory, &mut [], "FBD test"));
        result.unwrap();
        let out = Arg::parse("_lid/10/-1", "Abl", false).unwrap();
        assert_eq!(memory.read(&out), Ok(Scalar::Bool(true)));
        let trace = serde_json::to_value(trace).unwrap();
        let events = trace["calls"][0]["events"].as_array().unwrap();
        assert_eq!(events[0]["circuit"]["language"], "FBD");
        assert_eq!(events[0]["circuit"]["sheet"], 1);
        assert_eq!(events[0]["rail"], true);
        assert_eq!(events[0]["reads"][0]["target"], "SM400");
        assert_eq!(events[0]["reads"][0]["reading"]["value"], true);
        assert_eq!(events[1]["circuit"]["position"], 2);
        assert_eq!(events[1]["target"], "_lid/10/-1");
        assert_eq!(events[1]["after"]["value"], true);
    }

    #[test]
    fn open_loops_and_calls_are_counted_apart() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/fbd-words.json.gz");
        let mut doc = gx3sim_ir::read_ir(path).unwrap();
        let start =
            serde_json::json!({"position": 1, "annotation":"@FE/FUN_START","parameters":[]});
        let end = serde_json::json!({"position": 3, "annotation":"@FE/FUN_END","parameters":[]});
        // A function that calls another one inside the given number of open loops.
        let caller = |loops: usize| -> gx3sim_ir::fbd::FunctionBody {
            let mut entries = Vec::new();
            let mut forms = Vec::new();
            for turn in 0..loops {
                for (position, operation, model, operands, types) in [
                    (100 + turn, "FOR", "loop_start", vec!["D0"], vec!["A16"]),
                    (200 + turn, "NEXT", "loop_end", vec![], vec![]),
                ] {
                    entries.push(serde_json::json!({"position": position, "kind":"cl","operation":operation,"logic_type":"","condition":"a","operands":operands,"operand_types":types}));
                    forms.push(serde_json::json!({"position": position, "operation":operation,"model":model,"version":"ld-loops-provisional-1"}));
                }
            }
            entries.sort_by_key(|entry| entry["position"].as_u64());
            let frame = [
                start.clone(),
                serde_json::json!({"position": 2, "kind":"cl","operation":"FUNCALL","logic_type":"","condition":"a","operands":["e{id=_pouid/20}"],"operand_types":["fun"]}),
                end.clone(),
            ];
            entries.splice(loops..loops, frame);
            serde_json::from_value(serde_json::json!({
                "table": "10", "name": "caller", "classes": [],
                "rows": [{"entries": entries, "binding": {"functions": [{"position":2,"table":"20","pou_id":"20","reads":[],"writes":[],"sources":[],"targets":[]}], "ld_forms": forms, "fb_calls": []}}]
            }))
            .unwrap()
        };
        doc.fbd.as_mut().unwrap().functions.insert(
            "20".into(),
            serde_json::from_value(serde_json::json!({
                "table": "20", "name": "called", "classes": [],
                "rows": [{"entries": [
                    {"position": 1, "kind":"lct","operation":"A","logic_type":"l","condition":"a","operands":["SM400"],"operand_types":["Abl"]}
                ], "binding": {"functions": [], "ld_forms": [], "fb_calls": []}}]
            }))
            .unwrap(),
        );
        let rows = Default::default();
        let mut compiler = fb::Compiler::new(&doc, &rows);
        let mut context = CompileContext::Standalone(Some(&mut compiler));
        let section = doc.fbd.as_ref().unwrap();
        let mut compile = |loops, calls| {
            UserFunction::compile(
                "1",
                &caller(loops),
                &doc.labels,
                section,
                calls,
                &mut context,
            )
            .err()
            .unwrap_or_default()
        };
        for loops in [0, 1, crate::ld::MAX_DEPTH] {
            assert_eq!(compile(loops, 0), "", "{loops} loops");
            // The caller is the last one that may be called, however many loops are open.
            let error = compile(loops, MAX_CALL_DEPTH - 1);
            assert!(error.contains("function_call_depth: called"), "{error}");
        }
        assert!(compile(crate::ld::MAX_DEPTH + 1, 0).contains("for_depth"));
    }

    #[test]
    fn a_word_temporary_can_be_read_as_signed_int() {
        let operand = Operand::Temp {
            slot: 0,
            code: Code::Signed16,
        };
        let temps = vec![Some(Temporary::Scalar(
            Code::Word,
            TransferValue::Scalar(Scalar::Int(0xffff)),
        ))];
        assert_eq!(
            operand.get(&Memory::default(), &temps).unwrap(),
            Scalar::Int(-1)
        );
    }

    #[test]
    fn enabled_control_boxes_update_the_shared_flag_and_repeat_the_body() {
        let contact = |device| {
            Op::Contact(
                Logic::Load,
                Test::Bit {
                    arg: Operand::Memory(Arg::parse(device, "Abl", false).unwrap()),
                    negated: false,
                    edge: None,
                },
            )
        };
        let count = Arg::parse("D0", "A16", true).unwrap();
        let index = Arg::parse("D1", "A16", true).unwrap();
        let row = FbdRow {
            ops: vec![
                (1, contact("X0")),
                (2, Op::Interrupt(false)),
                (
                    3,
                    Op::For {
                        count: count.clone(),
                        gated: true,
                    },
                ),
                (
                    4,
                    Op::Bound(BoundFunction::Increment(Operand::Memory(index.clone()))),
                ),
                (5, Op::Next { gated: true }),
                (6, contact("X1")),
                (7, Op::Interrupt(true)),
            ],
            slots: 0,
            nested_calls: 0,
            trace_ops: HashMap::new(),
        };
        let mut mem = Memory::default();
        mem.interrupts_enabled = true;
        mem.write(&count, Scalar::Int(3)).unwrap();
        mem.write(&index, Scalar::Int(0xffff)).unwrap();
        for (enable, restore, expected_index, interrupts) in [
            (false, false, 0xffff, true),
            (true, false, 2, false),
            (false, false, 2, false),
            (false, true, 2, true),
        ] {
            for (input, value) in [("X0", enable), ("X1", restore)] {
                mem.write(
                    &Arg::parse(input, "Abl", true).unwrap(),
                    Scalar::Bool(value),
                )
                .unwrap();
            }
            row.run(&mut mem, &mut []).unwrap();
            assert_eq!(mem.read(&index).unwrap(), Scalar::Int(expected_index));
            assert_eq!(mem.interrupts_enabled, interrupts);
        }
    }

    #[test]
    fn an_inner_loop_box_runs_anew_in_each_turn_of_the_outer_one() {
        let word = |device| Arg::parse(device, "A16", true).unwrap();
        let [outer, inner, inner_turns, outer_turns] = ["D0", "D1", "D2", "D3"].map(word);
        let start = |count: &Arg| Op::For {
            count: count.clone(),
            gated: false,
        };
        let add =
            |target: &Arg| Op::Bound(BoundFunction::Increment(Operand::Memory(target.clone())));
        let power = Op::Contact(
            Logic::Load,
            Test::Bit {
                arg: Operand::Memory(Arg::parse("X0", "Abl", false).unwrap()),
                negated: false,
                edge: None,
            },
        );
        let row = FbdRow {
            ops: vec![
                (1, power),
                (2, start(&outer)),
                (3, start(&inner)),
                (4, add(&inner_turns)),
                (5, Op::Next { gated: false }),
                (6, add(&outer_turns)),
                (7, Op::Next { gated: false }),
            ],
            slots: 0,
            nested_calls: 0,
            trace_ops: HashMap::new(),
        };
        let mut mem = Memory::default();
        mem.write(&Arg::parse("X0", "Abl", true).unwrap(), Scalar::Bool(true))
            .unwrap();
        mem.write(&outer, Scalar::Int(3)).unwrap();
        mem.write(&inner, Scalar::Int(4)).unwrap();
        row.run(&mut mem, &mut []).unwrap();
        assert_eq!(mem.read(&inner_turns).unwrap(), Scalar::Int(12));
        assert_eq!(mem.read(&outer_turns).unwrap(), Scalar::Int(3));
    }

    #[test]
    fn a_loop_box_that_is_not_enabled_does_not_turn_the_loop_around_it() {
        let word = |device| Arg::parse(device, "A16", true).unwrap();
        let contact = |device| {
            Op::Contact(
                Logic::Load,
                Test::Bit {
                    arg: Operand::Memory(Arg::parse(device, "Abl", false).unwrap()),
                    negated: false,
                    edge: None,
                },
            )
        };
        let start = |gated| Op::For {
            count: word("D0"),
            gated,
        };
        let row = FbdRow {
            ops: vec![
                (1, start(false)),
                (2, contact("X0")),
                (3, start(true)),
                (4, contact("X2")),
                (
                    5,
                    Op::Bound(BoundFunction::Increment(Operand::Memory(word("D1")))),
                ),
                (6, contact("X1")),
                (7, Op::Next { gated: true }),
                (8, Op::Next { gated: false }),
            ],
            slots: 0,
            nested_calls: 0,
            trace_ops: HashMap::new(),
        };
        for (first, last, expected) in [
            (true, true, Ok(9)),
            (false, false, Ok(3)),
            (false, true, Err("next_without_for")),
            (true, false, Err("for_unclosed")),
        ] {
            let mut mem = Memory::default();
            mem.write(&word("D0"), Scalar::Int(3)).unwrap();
            for (input, value) in [("X0", first), ("X1", last), ("X2", true)] {
                let input = Arg::parse(input, "Abl", true).unwrap();
                mem.write(&input, Scalar::Bool(value)).unwrap();
            }
            let result = row.run(&mut mem, &mut []);
            match expected {
                Ok(turns) => {
                    result.unwrap();
                    assert_eq!(mem.read(&word("D1")).unwrap(), Scalar::Int(turns));
                }
                Err(reason) => assert!(result.unwrap_err().contains(reason)),
            }
        }
    }

    #[test]
    fn flip_and_increment_read_the_actual_on_each_rising_edge() {
        let bit = Arg::parse("M10", "Abl", true).unwrap();
        let word = Arg::parse("D10", "A16", true).unwrap();
        let flip = BoundFunction::Rising {
            slot: 0,
            operation: RisingAction::Flip,
            target: Operand::Memory(bit.clone()),
        };
        let increment = BoundFunction::Rising {
            slot: 1,
            operation: RisingAction::Increment,
            target: Operand::Memory(word.clone()),
        };
        let mut memory = Memory::default();
        let mut edges = [false; 2];
        memory.write(&word, Scalar::Int(0xffff)).unwrap();
        for (enable, expected_bit, expected_word) in [
            (false, false, 0xffff),
            (true, true, 0),
            (true, true, 0),
            (false, true, 0),
            (true, false, 1),
        ] {
            flip.run(&mut memory, &mut [], &mut edges, enable).unwrap();
            increment
                .run(&mut memory, &mut [], &mut edges, enable)
                .unwrap();
            assert_eq!(memory.read(&bit).unwrap(), Scalar::Bool(expected_bit));
            assert_eq!(memory.read(&word).unwrap(), Scalar::Int(expected_word));
        }
    }

    #[test]
    fn bmovp_snapshots_overlapping_words_only_on_a_new_rising_edge() {
        let word = |device| Arg::parse(device, "A16", true).unwrap();
        let [a, b, c] = ["D10", "D11", "D12"].map(word);
        let copy = BoundFunction::RisingBlockMove(
            0,
            vec![a.clone(), b.clone()],
            vec![b.clone(), c.clone()],
        );
        let mut memory = Memory::default();
        let mut edge = [false];
        memory.write(&a, Scalar::Int(7)).unwrap();
        memory.write(&b, Scalar::Int(5)).unwrap();
        for (enabled, b_value, c_value) in [
            (false, 5, 0),
            (true, 7, 5),
            (true, 7, 5),
            (false, 7, 5),
            (true, 7, 7),
        ] {
            copy.run(&mut memory, &mut [], &mut edge, enabled).unwrap();
            assert_eq!(memory.read(&b).unwrap(), Scalar::Int(b_value));
            assert_eq!(memory.read(&c).unwrap(), Scalar::Int(c_value));
        }
    }

    #[test]
    fn mixed_width_bmov_preserves_high_word_and_obeys_enable() {
        let word_id = "_lid/20/1";
        let dword_id = "_lid/20/2";
        let labels = LabelShapes {
            declarations: [
                (word_id.into(), (Some(2), vec![])),
                (dword_id.into(), (Some(3), vec![])),
            ]
            .into(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let word = Arg::parse(word_id, "A16", true).unwrap();
        let dword = Arg::parse(dword_id, "A32", true).unwrap();
        let low = Arg::scalar_low_word(dword_id, "A32", true, &labels).unwrap();
        let mut mem = Memory::default();
        mem.write(&dword, Scalar::Int(0x8765_4321)).unwrap();
        let read_low = BoundFunction::BlockMove(vec![low.clone()], vec![word.clone()]);
        read_low.run(&mut mem, &mut [], &mut [], true).unwrap();
        assert_eq!(mem.read(&word).unwrap(), Scalar::Int(0x4321));

        mem.write(&word, Scalar::Int(0xabcd)).unwrap();
        let write_low = BoundFunction::BlockMove(vec![word], vec![low]);
        for (enabled, expected) in [(false, 0x8765_4321), (true, 0x8765_abcd)] {
            write_low.run(&mut mem, &mut [], &mut [], enabled).unwrap();
            assert_eq!(mem.read(&dword).unwrap(), Scalar::Int(expected));
        }
    }

    #[test]
    fn bmov_reinterprets_word_pairs_at_the_declared_real_array_origin() {
        let target = "_lid/20/3";
        let labels = LabelShapes {
            declarations: [(target.into(), (Some(6), vec![(-2, 2)]))].into(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let source = "d{s=D:a=10:vt=r}";
        let mut mem = Memory::default();
        for (index, word) in [0x1234, 0x3fc0, 0x5678, 0xc120].into_iter().enumerate() {
            let arg = Arg::parse(&format!("D{}", 10 + index), "A16", true).unwrap();
            mem.write(&arg, Scalar::Int(word)).unwrap();
        }
        let transfer = BoundFunction::move_to_array(source, "Ar32", target, 4, &labels).unwrap();
        for (enabled, expected) in [(false, [0, 0]), (true, [0x3fc0_1234, 0xc120_5678])] {
            transfer.run(&mut mem, &mut [], &mut [], enabled).unwrap();
            for (index, bits) in [-2, -1].into_iter().zip(expected) {
                let arg = Arg::parse(&element_key(target, index), "Ar32", false).unwrap();
                assert_eq!(mem.read(&arg).unwrap().real().unwrap().bits(), bits);
            }
        }
        for count in [3, 6] {
            assert!(BoundFunction::move_to_array(source, "Ar32", target, count, &labels).is_err());
        }
    }

    #[test]
    fn an_opaque_word_contact_only_stops_when_the_rail_needs_its_value() {
        use crate::address_cells::Address;

        let mut memory = Memory::default();
        let pointer = Arg::parse("R2", "A32", true).unwrap();
        memory
            .store_address(
                &pointer,
                Address {
                    base: "D0".into(),
                    offset: 0,
                },
            )
            .unwrap();
        for (logic, dominant) in [(Logic::And, false), (Logic::Or, true)] {
            for incoming in [false, true] {
                let rail =
                    Arg::parse(if incoming { "SM400" } else { "SM401" }, "Abl", false).unwrap();
                let destination = Arg::parse("M0", "Abl", true).unwrap();
                let row = FbdRow {
                    ops: vec![
                        (
                            1,
                            Op::Contact(
                                Logic::Load,
                                Test::Bit {
                                    arg: Operand::Memory(rail),
                                    negated: false,
                                    edge: None,
                                },
                            ),
                        ),
                        (
                            2,
                            Op::Contact(
                                logic,
                                Test::Compare(
                                    "EQ".into(),
                                    Operand::Memory(Arg::parse("R2", "A16s", false).unwrap()),
                                    Operand::Memory(Arg::parse("D0", "A16s", false).unwrap()),
                                ),
                            ),
                        ),
                        (3, Op::Out(Operand::Memory(destination.clone()))),
                    ],
                    slots: 0,
                    nested_calls: 0,
                    trace_ops: HashMap::new(),
                };
                let result = row.run(&mut memory, &mut []);
                if incoming == dominant {
                    assert_eq!(result, Ok(false));
                    assert_eq!(memory.read(&destination).unwrap(), Scalar::Bool(dominant));
                } else {
                    assert!(result.unwrap_err().contains("opaque_value_split: R2"));
                }
            }
        }
    }

    #[test]
    fn disconnected_sends_count_only_rising_edges_and_leave_memory_unchanged() {
        let gate = Arg::parse("X0", "Abl", true).unwrap();
        let row = FbdRow {
            ops: vec![
                (
                    1,
                    Op::Contact(
                        Logic::Load,
                        Test::Bit {
                            arg: Operand::Memory(gate.clone()),
                            negated: false,
                            edge: None,
                        },
                    ),
                ),
                (2, Op::SendAttempt(0)),
                (3, Op::SendAttempt(1)),
            ],
            slots: 0,
            nested_calls: 0,
            trace_ops: HashMap::new(),
        };
        let mut mem = Memory::default();
        let mut edges = [false, false];
        for (power, sends) in [(false, 0), (true, 2), (true, 2), (false, 2), (true, 4)] {
            mem.write(&gate, Scalar::Bool(power)).unwrap();
            let before = mem.digest();
            row.run(&mut mem, &mut edges).unwrap();
            assert_eq!(mem.send_attempts, sends);
            assert_eq!(mem.digest(), before);
        }
    }

    #[test]
    fn file_register_block_switch_needs_power_and_a_block_of_the_file() {
        let instruction =
            |position, kind: &str, operation: &str, logic: &str, operand: &str, code: &str| {
                MilEntry::Instruction(MilInstruction {
                    position,
                    kind: kind.into(),
                    operation: operation.into(),
                    logic_type: logic.into(),
                    condition: "a".into(),
                    operands: vec![operand.into()],
                    operand_types: vec![code.into()],
                })
            };
        let sheet = FbdSheet {
            key: ("B".into(), "sheet".into()),
            row: WireRow {
                entries: vec![
                    instruction(1, "lct", "A", "l", "X0", "Abl"),
                    instruction(2, "cl", "RSET", "", "R800", "A16"),
                ],
                binding: RowBinding {
                    stop: None,
                    functions: vec![],
                    fb_calls: vec![],
                    inline_actions: Default::default(),
                    trace_logic: vec![],
                    ld_forms: vec![LdForm {
                        position: 2,
                        operation: "RSET".into(),
                        model: "file_register_block".into(),
                        version: "ld-file-register-provisional-1".into(),
                    }],
                },
            },
        };
        let labels = LabelShapes {
            declarations: Default::default(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let row = FbdRow::compile(&sheet, &labels, None, &mut 0, None).unwrap();
        let mut mem = Memory::default();
        let bank = Arg::parse("R800", "A16", true).unwrap();
        let gate = Arg::parse("X0", "Abl", true).unwrap();
        mem.write(&bank, Scalar::Int(1)).unwrap();
        assert!(!row.run(&mut mem, &mut []).unwrap());
        mem.write(&gate, Scalar::Bool(true)).unwrap();
        let error = row.run(&mut mem, &mut []).unwrap_err();
        assert!(error.contains("MIL 2"));
        assert!(error.contains("file_register_configuration_unresolved"));
        mem.qdr = Some(("3:FILEREG".into(), 65536));
        mem.write(&bank, Scalar::Int(2)).unwrap();
        assert!(row.run(&mut mem, &mut []).unwrap_err().contains("file_register_block_range: 2"));
        mem.write(&bank, Scalar::Int(1)).unwrap();
        assert!(!row.run(&mut mem, &mut []).unwrap());
        assert_eq!(mem.file_register_block(), 1);
        // R800 is now ZR33568.
        assert_eq!(mem.read(&bank), Ok(Scalar::Int(0)));
        mem.write(&bank, Scalar::Int(0)).unwrap();
        assert!(!row.run(&mut mem, &mut []).unwrap());
    }
}
