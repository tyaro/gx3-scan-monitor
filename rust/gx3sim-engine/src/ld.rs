//! Exact MIL signatures from ld_semantics.ld_step_model for the first LD subset.
mod bcd;
mod block_integer;
mod block_transfer;
mod compare_output;
mod comparison_contact;
pub(crate) mod control;
mod data_extended;
mod data_functions;
pub(crate) mod database;
mod encoding;
mod integer;
mod loops;
mod misc_extended;
mod module_io;
pub(crate) mod sfc;
pub(crate) use loops::{BodyLoop, MAX_DEPTH};
mod application;
use loops::LoopAction;
mod calendar_clock;
pub(crate) mod cpu_pid;
mod numeric_operand;
pub(crate) mod pulse_io;
mod range;
mod real_cpu;
pub(crate) mod redundancy;
mod registers;
mod scale;
mod search;
pub(crate) mod sequence_clock;
pub(crate) mod service;
mod shift_extended;
pub(crate) mod sort;
pub(crate) mod standalone_pid;
mod string_edit;
mod text_conversion;
mod time_extended;
mod transfer_clock;
use crate::address_cells::Address;
use crate::fb::{Body, FunctionBody};
use crate::fbd_aggregate::AggregateMove;
use crate::memory::{Arg, Code, Memory, Scalar, TimedDevice};
use crate::process::{
    ProcessAbsolute, ProcessConversion, ProcessFilter, ProcessGenerator, ProcessInput,
    ProcessLeadLag, ProcessLimiter,
};
use crate::process_alarm::ProcessAlarm;
use crate::process_arithmetic::{Kind as ProcessKind, ProcessArithmetic};
use crate::process_auto_tune::ProcessAutoTune;
use crate::process_control::ProcessControl;
use crate::process_pid::ProcessPid;
use crate::process_selection::ProcessSelection;
use crate::process_tag::{Controller, ProcessTag};
use crate::real::Real32;
use crate::subroutine::Call;
use crate::units::UnitTransfer;
use gx3sim_ir::{Instruction, LabelShapes, ModelBinding};

type Result<T> = std::result::Result<T, String>;
const CONTACTS: &str = "ld-contacts-provisional-1";
const EDGES: &str = "ld-edges-provisional-1";
const INSTRUCTIONS: &str = "ld-instructions-provisional-1";
const EXTENSIONS: &str = "ld-extensions-provisional-1";

#[derive(Clone, Copy)]
enum Logic {
    Load,
    And,
    Or,
}
#[derive(Clone, Copy)]
enum Contact {
    Plain,
    Rise,
    Fall,
}
#[derive(Clone, Copy)]
enum Branch {
    Push,
    Read,
    Pop,
    And,
    Or,
}
#[derive(Clone, Copy)]
enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
impl Compare {
    fn contact(ld: &str, mil: &str) -> Option<Self> {
        Some(match (ld, mil) {
            ("=", "EQ") => Self::Eq,
            ("<>", "NE") => Self::Ne,
            ("<", "LT") => Self::Lt,
            ("<=", "LE") => Self::Le,
            (">", "GT") => Self::Gt,
            (">=", "GE") => Self::Ge,
            _ => return None,
        })
    }

    fn apply<T: PartialOrd>(self, a: T, b: T) -> bool {
        match self {
            Self::Eq => a == b,
            Self::Ne => a != b,
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Gt => a > b,
            Self::Ge => a >= b,
        }
    }
}

#[derive(Clone, Copy)]
enum IntegerOp {
    Add,
    Subtract,
    Multiply,
}

enum WordOp {
    And,
    Or,
    Xor,
    TestBit,
    SetBit,
    ResetBit,
}

impl WordOp {
    fn evaluate(&self, word: i64, operand: i64) -> Result<Scalar> {
        let value = match self {
            Self::And => word & operand,
            Self::Or => word | operand,
            Self::Xor => word ^ operand,
            Self::TestBit | Self::SetBit | Self::ResetBit if !(0..16).contains(&operand) => {
                return Err(format!("bit_out_of_range: {operand}"));
            }
            Self::TestBit => return Ok(Scalar::Bool(word & (1 << operand) != 0)),
            Self::SetBit => word | (1 << operand),
            Self::ResetBit => word & !(1 << operand),
        };
        Ok(Scalar::Int(value))
    }
}

enum WideOp {
    Product,
    Divide { width: u32, signed: bool },
}

impl WideOp {
    // Pack the result in MIL word order. For division the quotient comes
    // first, then a remainder with the sign of the dividend.
    fn bits(&self, a: i64, b: i64) -> Result<u64> {
        match *self {
            Self::Product => Ok((a as u64).wrapping_mul(b as u64)),
            Self::Divide { width, signed } => {
                if b == 0 {
                    return Err(format!("division_by_zero: {width} bits"));
                }
                let quotient = a / b;
                let limit = 1_i64 << (width - 1);
                if signed && !(-limit..limit).contains(&quotient) {
                    return Err(format!("division_overflow: {a}/{b}"));
                }
                let mask = (1_u64 << width) - 1;
                Ok(((quotient as u64) & mask) | (((a % b) as u64 & mask) << width))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum CallMode {
    Rising,
    Off,
    Falling,
    ExecuteOrClear,
}

/// The variables that the body of a macro type FB writes itself. Whatever follows the body in the same call must leave
/// them as they are: what GX Works3 does otherwise has not been compared.
pub(crate) struct WiredOutputs {
    own: Vec<Arg>,
    /// What the body left in `own`.
    kept: std::sync::Mutex<Vec<Scalar>>,
}

impl WiredOutputs {
    pub fn new(own: Vec<Arg>) -> Self {
        Self { own, kept: Default::default() }
    }

    fn read(&self, mem: &Memory) -> Result<Vec<Scalar>> {
        self.own.iter().map(|arg| mem.read(arg)).collect()
    }

    fn overlap(name: &str) -> String {
        format!("fb_wired_output_overlap: a macro FB writes {name}, and so does another output after it")
    }

    fn keep(&self, mem: &Memory, copied: &[Arg]) -> Result<()> {
        if let Some(name) = mem.shared_cell(&self.own, copied) {
            return Err(Self::overlap(&name));
        }
        *self.kept.lock().map_err(|_| "wired outputs are not available")? = self.read(mem)?;
        Ok(())
    }

    /// Also finds what a range, a text, an index or an instruction in the grid of an output reached. It has to run
    /// after each instruction, before the next one can take the value elsewhere or put the old one back.
    fn check(&self, mem: &Memory) -> Result<()> {
        let kept = self.kept.lock().map_err(|_| "wired outputs are not available")?;
        let now = self.read(mem)?;
        match self.own.iter().zip(kept.iter().zip(&now)).find(|(_, (before, after))| !before.same(**after)) {
            Some((arg, _)) => Err(Self::overlap(&mem.shared_cell(std::slice::from_ref(arg), std::slice::from_ref(arg)).unwrap_or_default())),
            None => Ok(()),
        }
    }
}

enum Op {
    Sfc(Box<sfc::Operation>),
    MasterControl(Arg),
    MasterReset,
    CpuInteger(integer::InstructionData, bool),
    CpuCompare(Box<compare_output::Comparison>, bool),
    CpuBlock(Box<block_integer::Block>, bool),
    CpuTransfer(Box<block_transfer::Transfer>, bool),
    CpuBcd(Box<bcd::Bcd>, bool),
    CpuShift(Box<shift_extended::ExtendedShift>, bool),
    CpuSearch(Box<search::Search>, bool),
    CpuDataExtended(Box<data_extended::DataExtended>, bool),
    CpuDataFunction(Box<data_functions::DataFunction>, bool),
    Database(Box<database::Command>, bool),
    Sort(Box<sort::Sort>),
    Misc(Box<misc_extended::Misc>, bool),
    CpuEncoding(Box<encoding::Encoding>, bool),
    CpuTextConversion(Box<text_conversion::TextConversion>, bool),
    CpuStringEdit(Box<string_edit::StringEdit>, bool),
    CpuTransferClock(Box<transfer_clock::TransferClock>, bool),
    CpuTimeExtended(Box<time_extended::TimeExtended>, bool),
    CpuPulseIo(Box<pulse_io::PulseIo>),
    CpuSequenceClock(Box<sequence_clock::SequenceClock>, bool),
    ModuleIo(Box<module_io::Operation>, bool),
    CpuService(Box<service::Service>, bool),
    CpuReal(Box<real_cpu::RealInstruction>, bool),
    CpuRange(Box<range::Range>, bool),
    StandalonePid(Box<standalone_pid::Written>),
    Redundancy(Box<redundancy::Redundancy>, bool),
    CpuRegister(Box<registers::Register>, bool),
    CpuPid(Box<cpu_pid::Pid>, bool),
    CalendarClock(Box<calendar_clock::Clock>, bool),
    CpuScale(Box<scale::Scale>, bool),
    WordBlock {
        source: Arg,
        dest: Arg,
        count: Arg,
        fill: bool,
        pulse: bool,
    },
    Word(WordOp, Arg, Arg, Arg),
    Shift {
        target: Arg,
        count: Arg,
        left: bool,
        pulse: bool,
        carry: Arg,
    },
    WordReset(Arg),
    FileRegisterBlock(Arg, bool),
    Call(Call),
    Grid(Box<Row>),
    InvokeWhenPowered(Box<Row>),
    CopyPort(Arg, Arg),
    CopyTextPort(Arg, Arg, usize),
    CopyAggregatePort(AggregateMove),
    /// Right after the body of a macro type FB, with the cells that the other value ports are copied to. Without
    /// them, after each instruction that follows.
    WiredOutputs(std::sync::Arc<WiredOutputs>, Option<Vec<Arg>>),
    Invoke(Body),
    Function(Box<FunctionBody>, Box<Row>),
    Jump(JumpTarget),
    TransferControl(JumpTarget, bool),
    GoEnd(Option<usize>),
    For(Arg),
    Next,
    Break(Arg, JumpTarget, bool),
    ConditionalCall(Call, CallMode),
    CpuSetting(control::Setting, bool),
    InterruptReturn,
    Return,
    End,
    Interrupt(bool),
    AnnunciatorReset,
    Contact(Logic, Contact, bool, Arg),
    Comparison(Logic, Compare, Arg, Arg),
    CalendarComparison(Logic, Box<comparison_contact::Calendar>),
    TextComparison(Logic, Box<comparison_contact::Text>),
    Branch(Branch),
    Invert,
    ResultEdge(bool),
    NoOperation(bool),
    Stop,
    EdgeRelay(Arg, bool),
    SequenceBit {
        target: Arg,
        pulse: bool,
        direct: bool,
    },
    PhaseStart(Arg),
    PhaseReset,
    PhaseChange(Option<Arg>),
    Coil(Arg),
    TimerCoil(String, TimedDevice, Arg, bool),
    Latch(bool, Arg, bool),
    Pulse(bool, Arg),
    Flip(Arg),
    Transfer(Arg, Arg, bool),
    NegateReal(Arg),
    Complement(Arg, Arg, bool),
    Address(Address, Arg, bool),
    ProcessAbsolute(Box<ProcessAbsolute>),
    ProcessSelection(Box<ProcessSelection>),
    ProcessTag(Box<ProcessTag>),
    ProcessController(Box<Controller>),
    ProcessGenerator(Box<ProcessGenerator>),
    ProcessFilter(Box<ProcessFilter>),
    ProcessInput(Box<ProcessInput>),
    ProcessAlarm(Box<ProcessAlarm>),
    ProcessLimiter(Box<ProcessLimiter>),
    ProcessControl(Box<ProcessControl>),
    ProcessLeadLag(Box<ProcessLeadLag>),
    ProcessPid(Box<ProcessPid>),
    ProcessAutoTune(Box<ProcessAutoTune>),
    ProcessConversion(Box<ProcessConversion>),
    ProcessArithmetic(Box<ProcessArithmetic>),
    Clock {
        read: bool,
        pulse: bool,
        words: Box<[Arg; 7]>,
    },
    Unit(Box<UnitTransfer>),
    Convert {
        source: Arg,
        dest: Arg,
        narrow: bool,
    },
    Arithmetic {
        left: Arg,
        right: Arg,
        dest: Arg,
        operation: IntegerOp,
        pulse: bool,
    },
    RealArithmetic {
        left: Arg,
        right: Arg,
        dest: Arg,
        operation: String,
        pulse: bool,
    },
    ToReal(Arg, Arg),
    ToInt(Arg, Arg, &'static str),
    Wide {
        operation: WideOp,
        pulse: bool,
        left: Arg,
        right: Arg,
        words: Vec<Arg>,
    },
    Limit {
        lower: Arg,
        upper: Arg,
        input: Arg,
        dest: Arg,
    },
    Count {
        dest: Arg,
        delta: i64,
        pulse: bool,
    },
}

pub(crate) struct Step {
    op: Op,
    edge: usize,
    clear_edge: bool,
    cell: String,
}

// The direct-device form of ld_word_block. Structured operands such as
// indexed devices and label arrays need separate range resolution.
impl Step {
    fn trace_operation(&self) -> &'static str {
        match &self.op {
            Op::Contact(..) => "接点",
            Op::Comparison(..) | Op::TextComparison(..) | Op::CalendarComparison(..) => "比較接点",
            Op::Branch(_) => "分岐・合流",
            Op::Invert => "反転",
            Op::Coil(_) => "コイル",
            Op::Transfer(..) => "転送",
            Op::Shift { .. } => "シフト",
            Op::ToInt(..) => "型変換",
            Op::Interrupt(_) => "割込み制御",
            _ => "命令",
        }
    }

    pub fn grid(row: Row, cell: String) -> Self {
        Self {
            op: Op::Grid(Box::new(row)),
            edge: 0,
            clear_edge: false,
            cell,
        }
    }

    pub fn copy_port(
        from: &str,
        to: &str,
        code: &str,
        doc: &gx3sim_ir::TrialIr,
        cell: String,
    ) -> Result<Self> {
        let op = if code == "A" {
            let shapes = doc
                .fbd
                .as_ref()
                .and_then(|fbd| fbd.aggregates.as_ref())
                .ok_or("aggregate_shape_unresolved")?;
            Op::CopyAggregatePort(AggregateMove::compile_ld(from, to, shapes)?)
        } else {
            Op::CopyPort(
                Arg::for_ld(from, code, false, &doc.labels)?,
                Arg::for_ld(to, code, true, &doc.labels)?,
            )
        };
        Ok(Self {
            op,
            edge: 0,
            clear_edge: false,
            cell,
        })
    }

    pub fn copy_text_port(from: &str, to: &str, capacity: usize, cell: String) -> Result<Self> {
        let op = Op::CopyTextPort(Arg::parse(from, "Ass", false)?, Arg::parse(to, "Ass", true)?, capacity);
        Ok(Self { op, edge: 0, clear_edge: false, cell })
    }

    pub fn invoke_when_powered(row: Row) -> Self {
        Self {
            op: Op::InvokeWhenPowered(Box::new(row)),
            edge: 0,
            clear_edge: false,
            cell: "FB".into(),
        }
    }

    /// Before the outputs that follow the body with the cells they are copied to, and after each of them without.
    pub fn wired_outputs(wired: &std::sync::Arc<WiredOutputs>, copied: Option<Vec<Arg>>) -> Self {
        Self { op: Op::WiredOutputs(wired.clone(), copied), edge: 0, clear_edge: false, cell: "FB".into() }
    }

    /// The cells that this step of an output port writes.
    pub fn port_targets(&self) -> Vec<Arg> {
        match &self.op {
            Op::CopyPort(_, to) | Op::CopyTextPort(_, to, _) => vec![to.clone()],
            Op::CopyAggregatePort(transfer) => transfer.targets().to_vec(),
            _ => Vec::new(),
        }
    }

    pub fn invoke(body: Body) -> Self {
        Self {
            op: Op::Invoke(body),
            edge: 0,
            clear_edge: false,
            cell: "FB".into(),
        }
    }

    pub(crate) fn compile_function(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        for operand in &i.operands {
            if Arg::for_ld(&operand.operand, &operand.type_code, false, labels)?
                .timer()
                .is_some()
            {
                return Err("function_timer_unobserved".into());
            }
        }
        let step = Self::compile(i, 0, labels)?;
        if !matches!(
            step.op,
            Op::Contact(_, Contact::Plain, _, _)
                | Op::Comparison(..)
                | Op::Branch(_)
                | Op::Invert
                | Op::Coil(_)
                | Op::Transfer(_, _, false)
                | Op::ToInt(..)
                | Op::Interrupt(_)
                | Op::Shift {
                    left: false,
                    pulse: false,
                    ..
                }
        ) {
            return Err(format!(
                "unsupported LD function operation: {}",
                i.operation
            ));
        }
        Ok(step)
    }

    pub fn function(body: FunctionBody, outputs: Row) -> Self {
        Self {
            op: Op::Function(Box::new(body), Box::new(outputs)),
            edge: 0,
            clear_edge: false,
            cell: "FUNCALL".into(),
        }
    }

    pub fn compile(i: &Instruction, edge: usize, labels: &LabelShapes) -> Result<Self> {
        let ModelBinding::Bound {
            name,
            version,
            pulse,
        } = &i.model
        else {
            return Err(format!("unregistered_form: {:?}", i.model));
        };
        let types: Vec<_> = i.operands.iter().map(|a| a.type_code.as_str()).collect();
        let arg = |n: usize, dest| {
            let a = &i.operands[n];
            Arg::for_ld(&a.operand, &a.type_code, dest, labels)
        };
        let logic = || match i.logic_type.as_str() {
            "l" => Ok(Logic::Load),
            "a" => Ok(Logic::And),
            "o" => Ok(Logic::Or),
            _ => Err(format!("unknown logic type {}", i.logic_type)),
        };
        let bad = || {
            format!(
                "unsupported LD signature {}/{}/{}/{}/{}/{:?} ({name} {version})",
                i.kind, i.ld_operation, i.operation, i.logic_type, i.condition, types
            )
        };
        let finish =
            |(op, expected_name, expected_version, expected_pulse): (Op, &str, &str, bool)| {
                if (name.as_str(), version.as_str(), *pulse)
                    != (expected_name, expected_version, expected_pulse)
                {
                    return Err(bad());
                }
                Ok(Self {
                    op,
                    edge,
                    clear_edge: *pulse
                        || matches!(i.condition.as_str(), "p" | "f")
                        || i.operation == "XCALL",
                    cell: i.cell.clone(),
                })
            };
        if let Some(prepared) = application::compile(i, &types, labels, name, version, &bad)? {
            return finish(prepared);
        }
        let signature = (
            i.kind.as_str(),
            i.ld_category.as_str(),
            i.ld_operation.as_str(),
            i.operation.as_str(),
            i.condition.as_str(),
            types.as_slice(),
        );
        // Keep ordered signature matching in small groups. Treating the complete
        // matrix as one match makes the compiler's pattern analysis expensive.
        macro_rules! try_forms {
            ($($arms:tt)*) => {
                if let Some(prepared) = (|| {
                    let matched = match signature {
                        $($arms)*
                        _ => return Ok(None),
                    };
                    Ok::<_, String>(Some(matched))
                })()? {
                    return finish(prepared);
                }
            };
        }

        // Sequence contacts and phase controls.
        try_forms! {
            ("branch", "", "", "PHASERST", "", []) if i.cell == "trailing" => (
                Op::PhaseReset,
                "phase_reset",
                "ld-phase-provisional-1",
                false,
            ),
            ("data", "ct", "PHASE", "PHASE", "a", ["Abl"]) if i.logic_type == "l" => (
                Op::PhaseStart(arg(0, true)?),
                "phase_start",
                "ld-phase-provisional-1",
                false,
            ),
            ("data", "cl", "PHASECHG", "PHASECHG", "a", ["Abl"]) => (
                Op::PhaseChange(Some(arg(0, true)?)),
                "phase_change",
                "ld-phase-provisional-1",
                false,
            ),
            ("data", "cl", "PHASEEND", "PHASEEND", "a", []) => (
                Op::PhaseChange(None),
                "phase_end",
                "ld-phase-provisional-1",
                false,
            ),
            ("data", "ct", "EG", "EG", cond @ ("p" | "f"), ["Abl"]) if i.logic_type.is_empty() => (
                Op::EdgeRelay(arg(0, true)?, cond == "p"),
                "edge_relay",
                "ld-result-edges-provisional-1",
                false,
            ),
            ("data", "cl", "STOP", "STOP", "a", []) => {
                (Op::Stop, "cpu_stop", "ld-stop-provisional-1", false)
            }
            ("data", "nop", "NOP", "NOP", "", []) => (
                Op::NoOperation(false),
                "no_operation",
                "ld-no-operation-provisional-1",
                false,
            ),
            ("data", "cl", "DELTA", "DELTA", "a", ["Abl"])
            | ("data", "cl", "DELTAP", "DELTA", "p", ["Abl"])
            | ("data", "cl", "SFT", "SFT", "a", ["Abl"])
            | ("data", "cl", "SFTP", "SFT", "p", ["Abl"]) => {
                let direct = i.operation == "DELTA";
                let pulse = i.condition == "p";
                (
                    Op::SequenceBit {
                        target: arg(0, true)?,
                        pulse,
                        direct,
                    },
                    if direct { "direct_pulse" } else { "shift_bit" },
                    INSTRUCTIONS,
                    pulse,
                )
            }
            ("branch", "", "", op, "", []) if i.logic_type.is_empty() => {
                let action = match op {
                    "MPS" => Branch::Push,
                    "MRD" => Branch::Read,
                    "MPP" => Branch::Pop,
                    "ANB" => Branch::And,
                    "ORB" => Branch::Or,
                    _ => return Err(bad()),
                };
                (Op::Branch(action), "branch", CONTACTS, false)
            }
            ("data", "ct", ld, mil, cond, ["Abl"]) => {
                let (sense, neg, n, v) = match (ld, mil, cond) {
                    ("a", "A", "a") => (Contact::Plain, false, "contact", CONTACTS),
                    ("b", "B", "a") => (Contact::Plain, true, "negated_contact", CONTACTS),
                    ("a", "A", "p") => (Contact::Rise, false, "rising_contact", CONTACTS),
                    ("a", "A", "f") => (Contact::Fall, false, "falling_contact", EDGES),
                    ("b", "B", "p") => (Contact::Rise, true, "negated_rising_contact", EDGES),
                    ("b", "B", "f") => (Contact::Fall, true, "negated_falling_contact", EDGES),
                    _ => return Err(bad()),
                };
                (
                    Op::Contact(logic()?, sense, neg, arg(0, false)?),
                    n,
                    v,
                    false,
                )
            }
            ("data", "ct", ld, mil, "a", [a, b])
                if a == b && matches!(*a, "A16s" | "A16u" | "A32s" | "A32u" | "Ar32" | "Ar64") =>
            {
                (
                    Op::Comparison(
                        logic()?,
                        Compare::contact(ld, mil).ok_or_else(bad)?,
                        arg(0, false)?,
                        arg(1, false)?,
                    ),
                    "comparison",
                    CONTACTS,
                    false,
                )
            }
            ("data", "ct", ld, mil, "a", [a, b, "A16"])
                if a == b && matches!(*a, "Adt" | "Atm") =>
            {
                (
                    Op::CalendarComparison(
                        logic()?,
                        Box::new(comparison_contact::Calendar::compile(
                            i,
                            Compare::contact(ld, mil).ok_or_else(bad)?,
                            *a == "Adt",
                            labels,
                        )?),
                    ),
                    "calendar_comparison",
                    "ld-calendar-comparison-provisional-1",
                    false,
                )
            }
            ("data", "ct", ld, mil, "a", ["Ass", "Ass"]) => (
                Op::TextComparison(
                    logic()?,
                    Box::new(comparison_contact::Text::compile(
                        i,
                        Compare::contact(ld, mil).ok_or_else(bad)?,
                        labels,
                    )),
                ),
                "comparison",
                CONTACTS,
                false,
            ),
            _ if !i.logic_type.is_empty() => return Err(bad()),
        }

        // Program flow and unit access.
        try_forms! {
            ("data", "cl", "MC", "MC", "a", ["A16s", "Abl"])
            | ("data", "cl", "MCR", "MCR", "a", ["A16s"]) => {
                let nesting = &i.operands[0].operand;
                let level = nesting
                    .strip_prefix('N')
                    .or_else(|| nesting.strip_prefix("d{s=N:a=")?.strip_suffix(":vt=nn}"))
                    .filter(|s| !s.is_empty() && s.bytes().all(|n| n.is_ascii_digit()))
                    .ok_or_else(|| format!("nesting_unreadable: {nesting}"))?;
                if !level.bytes().all(|n| n == b'0') {
                    return Err(format!("nesting_unobserved: {nesting}"));
                }
                if i.operation == "MC" {
                    (
                        Op::MasterControl(arg(1, true)?),
                        "master_control",
                        "ld-master-control-provisional-1",
                        false,
                    )
                } else {
                    (
                        Op::MasterReset,
                        "master_control_reset",
                        "ld-master-control-provisional-1",
                        false,
                    )
                }
            }
            ("data", "cl", _, "IMASK" | "SIMASK" | "PSCAN" | "POFF" | "PSTOP", cond, _) => (
                Op::CpuSetting(control::Setting::compile(i, &types, labels)?, cond == "p"),
                "program_control",
                "ld-r08p-program-control-provisional-1",
                cond == "p",
            ),
            ("data", "cl", "IRET", "IRET", "a", []) => (
                Op::InterruptReturn,
                "program_control",
                "ld-r08p-program-control-provisional-1",
                false,
            ),
            ("data", "cl", ld, op, cond, ts)
                if matches!(
                    (op, ts),
                    ("FCALL" | "XCALL", ["p"]) | ("EFCALL", ["Asd", "p"])
                ) && matches!(cond, "a" | "p")
                    && !(op == "XCALL" && cond == "p")
                    && ld == format!("{op}{}", if cond == "p" { "P" } else { "" }) =>
            {
                let mode = if op == "XCALL" {
                    CallMode::ExecuteOrClear
                } else if cond == "p" {
                    CallMode::Falling
                } else {
                    CallMode::Off
                };
                (
                    Op::ConditionalCall(Call::compile(i, labels), mode),
                    "program_control",
                    "ld-r08p-program-control-provisional-1",
                    cond == "p",
                )
            }
            ("data", "cl", "FOR", "FOR", "a", ["A16"]) => (
                Op::For(arg(0, false)?),
                "loop_start",
                "ld-loops-provisional-1",
                false,
            ),
            ("data", "cl", "NEXT", "NEXT", "a", []) => {
                (Op::Next, "loop_end", "ld-loops-provisional-1", false)
            }
            ("data", "cl", ld @ ("SCJ" | "JMP"), mil, "a", ["p"]) if ld == mil => (
                Op::TransferControl(JumpTarget::Pointer(i.operands[0].operand.clone()), ld == "SCJ"),
                "program_control",
                "ld-r08p-program-control-provisional-1",
                false,
            ),
            ("data", "cl", "GOEND", "GOEND", "a", []) => (
                Op::GoEnd(None),
                "program_control",
                "ld-r08p-program-control-provisional-1",
                false,
            ),
            ("data", "cl", "BREAK", "BREAK", "a", ["A16", "p"])
            | ("data", "cl", "BREAKP", "BREAK", "p", ["A16", "p"]) => (
                Op::Break(
                    arg(0, true)?,
                    JumpTarget::Pointer(i.operands[1].operand.clone()),
                    i.condition == "p",
                ),
                "program_control",
                "ld-r08p-program-control-provisional-1",
                i.condition == "p",
            ),
            ("data", "cl", "CALLP", "CALL", "p", ["p"])
            | ("data", "cl", "ECALLP", "ECALL", "p", ["Asd", "p"]) => (
                Op::ConditionalCall(Call::compile(i, labels), CallMode::Rising),
                "program_control",
                "ld-r08p-program-control-provisional-1",
                true,
            ),
            ("data", "cl", "CALL", "CALL", "a", ["p"] | ["p", "A"] | ["p", "A", "A"] | ["p", "A", "A", "A"]
                | ["p", "A", "A", "A", "A"] | ["p", "A", "A", "A", "A", "A"])
            | ("data", "cl", "ECALL", "ECALL", "a", ["Asd", "p", "A", "A", "A", "A", "A"]) => (
                Op::Call(Call::compile(i, labels)),
                "subroutine_call",
                "ld-subroutines-provisional-1",
                false,
            ),
            ("data", "cl", "RET", "RET", "a", []) => (
                Op::Return,
                "subroutine_return",
                "ld-subroutines-provisional-1",
                false,
            ),
            ("data", "cl", "CJ", "CJ", "a", ["p"]) => (
                Op::Jump(JumpTarget::Pointer(i.operands[0].operand.clone())),
                "jump",
                "ld-jumps-provisional-1",
                false,
            ),
            ("data", "cl", "FEND", "FEND", "a", []) => {
                (Op::End, "program_end", "ld-loops-provisional-1", false)
            }
            ("data", "cl", "EI", "EI", "a", []) => (
                Op::Interrupt(true),
                "interrupt_enable",
                "ld-interrupts-provisional-1",
                false,
            ),
            ("data", "cl", "DI", "DI", "a", []) => (
                Op::Interrupt(false),
                "interrupt_disable",
                "ld-interrupts-provisional-1",
                false,
            ),
            ("data", "cl", "LEDR", "LEDR", "a", []) => (
                Op::AnnunciatorReset,
                "error_display_reset",
                "ld-error-display-provisional-1",
                false,
            ),
            ("data", "cl", "TO", "TO", "a", ["A16", "A16", "A16", "A16"])
            | ("data", "cl", "FROM", "FROM", "a", ["A16", "A16", "A16", "A16"]) => (
                Op::Unit(Box::new(UnitTransfer::compile(i, labels)?)),
                if i.operation == "TO" {
                    "unit_write"
                } else {
                    "unit_read"
                },
                "ld-units-provisional-1",
                false,
            ),
        }

        // Clock, coils, and direct transfers.
        try_forms! {
            ("data", "cl", "DATERDP", "DATERD", "p", ["A16a"])
            | ("data", "cl", "DATERD", "DATERD", "a", ["A16a"])
            | ("data", "cl", "DATEWRP", "DATEWR", "p", ["A16a"])
            | ("data", "cl", "DATEWR", "DATEWR", "a", ["A16a"]) => {
                let read = i.operation == "DATERD";
                let pulse = i.condition == "p";
                let base = Arg::word_block(&i.operands[0].operand, "A16s", read, labels)?;
                let words = (0..7)
                    .map(|offset| base.word_at(offset))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .map_err(|_| "clock word count")?;
                (
                    Op::Clock {
                        read,
                        pulse,
                        words: Box::new(words),
                    },
                    if read { "clock_read" } else { "clock_write" },
                    "ld-clock-provisional-1",
                    pulse,
                )
            }
            ("data", "ct", "INV", "INV", "a", []) => {
                (Op::Invert, "invert", "ld-invert-provisional-1", false)
            }
            ("data", "ct", "ME", "ME", cond @ ("p" | "f"), []) => (
                Op::ResultEdge(cond == "p"),
                if cond == "p" {
                    "result_rising"
                } else {
                    "result_falling"
                },
                "ld-result-edges-provisional-1",
                false,
            ),
            ("data", "cl", "NOPLF", "NOPLF", "", []) => (
                Op::NoOperation(true),
                "no_operation",
                "ld-no-operation-provisional-1",
                false,
            ),
            ("data", "cl", "c", "OUT", "a", ["Abl"]) => {
                (Op::Coil(arg(0, true)?), "coil", CONTACTS, false)
            }
            ("data", "cl", "OUT__16", "OUT", "a", ["Abl", "A16"])
            | ("data", "cl", "OUT__32", "OUT", "a", ["Abl", "A32"])
            | ("data", "cl", "OUTH__16", "OUTH", "a", ["Abl", "A16"]) => {
                let high = i.operation == "OUTH";
                let target = arg(0, true)?;
                let (raw, kind) = target
                    .timer()
                    .ok_or_else(|| format!("timer_label_unresolved: {}", i.operands[0].operand))?;
                if kind.long() != (i.ld_operation == "OUT__32") {
                    return Err(format!("timer_width_mismatch: {raw}"));
                }
                (
                    Op::TimerCoil(raw.into(), kind, arg(1, false)?, high),
                    if kind.long() {
                        "long_timer_coil"
                    } else if high {
                        "high_speed_timer_coil"
                    } else {
                        "timer_coil"
                    },
                    "ld-timers-provisional-1",
                    false,
                )
            }
            ("data", "cl", "SET", "SET", "a", ["Abl"])
            | ("data", "cl", "RST", "RST", "a", ["Abl"]) => {
                let set = i.operation == "SET";
                let target = arg(0, true)?;
                let pulse = target.annunciator();
                (
                    Op::Latch(set, target, pulse),
                    if set { "set" } else { "reset" },
                    CONTACTS,
                    pulse,
                )
            }
            ("data", "cl", "RST__16", "RST", "a", ["A16"]) => {
                let target = arg(0, true)?;
                if target.timer().is_some() {
                    return Err(format!("timer_word_reset: {}", i.operands[0].operand));
                }
                (
                    Op::WordReset(target),
                    "word_reset",
                    "ld-timers-provisional-1",
                    false,
                )
            }
            ("data", "cl", "RSET", "RSET", "a", ["A16"])
            | ("data", "cl", "RSETP", "RSET", "p", ["A16"]) => (
                Op::FileRegisterBlock(
                    arg(0, false)?,
                    i.condition == "p",
                ),
                "file_register_block",
                "ld-file-register-provisional-1",
                i.condition == "p",
            ),
            ("data", "cl", "PLS", "OUT", "p", ["Abl"]) => (
                Op::Pulse(true, arg(0, true)?),
                "pulse_coil",
                "ld-extensions-provisional-1",
                true,
            ),
            ("data", "cl", "PLF", "OUT", "f", ["Abl"]) => (
                Op::Pulse(false, arg(0, true)?),
                "pulse_coil",
                "ld-extensions-provisional-1",
                false,
            ),
            ("data", "cl", "FF", "FF", "p", ["Abl"]) => {
                (Op::Flip(arg(0, true)?), "flip", INSTRUCTIONS, true)
            }
            ("data", "cl", "MOV", "MOV", "a", ["A16", "A16"])
            | ("data", "cl", "DMOV", "MOV", "a", ["A32", "A32"])
            | ("data", "cl", "EMOV", "MOV", "a", ["Ar32", "Ar32"])
            | ("data", "cl", "MOVB", "MOV", "a", ["Abl", "Abl"])
            | ("data", "cl", "MOVP", "MOV", "p", ["A16", "A16"])
            | ("data", "cl", "DMOVP", "MOV", "p", ["A32", "A32"])
            | ("data", "cl", "MOVBP", "MOV", "p", ["Abl", "Abl"])
            | ("data", "cl", "EDMOV", "MOV", "a", ["Ar64", "Ar64"])
            | ("data", "cl", "EDMOVP", "MOV", "p", ["Ar64", "Ar64"])
            | ("data", "cl", "EMOVP", "MOV", "p", ["Ar32", "Ar32"]) => {
                let pulse = i.condition == "p";
                let version = match i.ld_operation.as_str() {
                    "MOVP" | "DMOVP" | "EDMOV" => EXTENSIONS,
                    "EDMOVP" => "ld-application-probe-provisional-1",
                    "MOVBP" => "ld-r08p-block-provisional-1",
                    "EMOVP" => "ld-words-provisional-1",
                    _ => CONTACTS,
                };
                (
                    Op::Transfer(arg(0, false)?, arg(1, true)?, pulse),
                    "transfer",
                    version,
                    pulse,
                )
            }
            ("data", "cl", "ADRSET", "ADRSET", "a", ["Aea", "A32"])
            | ("data", "cl", "ADRSETP", "ADRSET", "p", ["Aea", "A32"]) => (
                Op::Address(
                    Arg::address_source(&i.operands[0].operand, labels)?,
                    arg(1, true)?,
                    i.condition == "p",
                ),
                "address",
                "ld-addresses-provisional-1",
                i.condition == "p",
            ),
        }

        // Process I/O, selection, and control.
        try_forms! {
            ("data", "cl", "S.ABS", "S_ABS", "a", ["Ar32", "A16", "Ass", "Ass"]) => (
                Op::ProcessAbsolute(Box::new(ProcessAbsolute::compile(i, labels)?)),
                "process_absolute",
                "ld-process-functions-provisional-1",
                false,
            ),
            ("data", "cl", "S.HS", "S_HS", "a", ["A16", "A16", "Ass", "Ass"])
            | ("data", "cl", "S.LS", "S_LS", "a", ["A16", "A16", "Ass", "Ass"])
            | ("data", "cl", "S.MID", "S_MID", "a", ["A16", "A16", "Ass", "Ass"])
            | ("data", "cl", "S.AVE", "S_AVE", "a", ["A16", "Ar32", "Ass", "Ass"])
            | ("data", "cl", "S.>", "S_GT", "a", ["A16", "A16", "A16", "Ass"])
            | ("data", "cl", "S.>=", "S_GE", "a", ["A16", "A16", "A16", "Ass"])
            | ("data", "cl", "S.<", "S_LT", "a", ["A16", "A16", "A16", "Ass"])
            | ("data", "cl", "S.<=", "S_LE", "a", ["A16", "A16", "A16", "Ass"])
            | ("data", "cl", "S.=", "S_EQ", "a", ["A16", "A16", "Ar32", "Ass"]) => (
                Op::ProcessSelection(Box::new(ProcessSelection::compile(i, labels)?)),
                "process_selection",
                "ld-process-selection-provisional-1",
                false,
            ),
            ("data", "cl", "S.FG", "S_FG", "a", ["Ar32", "Ar32", "A16u", "A16"])
            | ("data", "cl", "S.IFG", "S_IFG", "a", ["Ar32", "Ar32", "A16u", "A16"]) => (
                Op::ProcessGenerator(Box::new(ProcessGenerator::compile(i, labels)?)),
                "process_function_generator",
                "ld-process-functions-provisional-1",
                false,
            ),
            ("data", "cl", "S.MOUT", "S_MOUT", "a", ["Ass", "Ar32", "A16", "A16"])
            | ("data", "cl", "S.OUT2", "S_OUT2", "a", ["Ar32", "A16", "A16", "A16"])
            | ("data", "cl", "S.BC", "S_BC", "a", ["A32u", "A16", "Ass", "A16"])
            | ("data", "cl", "S.PSUM", "S_PSUM", "a", ["A16", "A16", "A16", "A16"])
            | ("data", "cl", "S.PGS", "S_PGS", "a", ["Ass", "A16", "Ass", "A16"])
            | ("data", "cl", "S.SEL", "S_SEL", "a", ["Ar32", "A16", "A16", "A16", "Ar32"]) => (
                Op::ProcessTag(Box::new(ProcessTag::compile(i, labels)?)),
                "process_tag_utility",
                "ld-process-tag-utilities-provisional-1",
                false,
            ),
            ("data", "cl", "S.OUT1", "S_OUT1", "a", ["Ar32", "A16", "A16", "A16"]) => (
                Op::ProcessTag(Box::new(ProcessTag::compile(i, labels)?)),
                "process_output",
                "ld-process-output-provisional-1",
                false,
            ),
            ("data", "cl", "S.DUTY", "S_DUTY", "a", ["Ar32", "A16", "Ass", "A16"]) => (
                Op::ProcessTag(Box::new(ProcessTag::compile(i, labels)?)),
                "process_duty",
                "ld-process-duty-provisional-1",
                false,
            ),
            ("data", "cl", "S.ONF2", "S_ONF2", "a", ["Ar32", "A16", "A16", "A16", "Ar32"])
            | ("data", "cl", "S.ONF3", "S_ONF3", "a", ["Ar32", "A16", "A16", "A16", "Ar32"]) => (
                Op::ProcessTag(Box::new(ProcessTag::compile(i, labels)?)),
                "process_onoff",
                "ld-process-onoff-provisional-1",
                false,
            ),
            ("data", "cl", "S.PIDP", "S_PIDP", "a", ["Ar32", "A16", "A16", "A16", "Ar32"])
            | ("data", "cl", "S.SPI", "S_SPI", "a", ["Ar32", "A16", "A16", "A16", "Ar32"])
            | ("data", "cl", "S.IPD", "S_IPD", "a", ["Ar32", "A16", "A16", "A16", "Ar32"])
            | ("data", "cl", "S.BPI", "S_BPI", "a", ["Ar32", "A16", "A16", "A16", "Ar32"])
            | ("data", "cl", "S.R", "S_R", "a", ["Ar32", "Ar32", "A16", "A16", "Ar32"]) => (
                Op::ProcessController(Box::new(Controller::compile(i, labels)?)),
                "process_controller",
                "ld-process-controller-provisional-1",
                false,
            ),
            ("data", "cl", "S.LLAG", "S_LLAG", "a", ["A16", "Ar32", "A16", "Ar32"]) => (
                Op::ProcessLeadLag(Box::new(ProcessLeadLag::compile(i, labels)?)),
                "process_lead_lag",
                "ld-process-functions-provisional-1",
                false,
            ),
            ("data", "cl", "S.FLT", "S_FLT", "a", ["Ar32", "A16", "A16", "A16"]) => (
                Op::ProcessFilter(Box::new(ProcessFilter::compile(i, labels)?)),
                "process_filter",
                "ld-process-functions-provisional-1",
                false,
            ),
            ("data", "cl", "S.IN", "S_IN", "a", ["Ar32", "A16", "A16", "A16"]) => (
                Op::ProcessInput(Box::new(ProcessInput::compile(i, labels)?)),
                "process_input",
                "ld-process-functions-provisional-1",
                false,
            ),
        }

        // Process phase, arithmetic, and PID instructions.
        try_forms! {
            ("data", "cl", "S.PHPL", "S_PHPL", "a", ["Ar32", "A16", "Ass", "A16"]) => (
                Op::ProcessAlarm(Box::new(ProcessAlarm::compile(i, labels)?)),
                "process_alarm",
                "ld-process-functions-provisional-1",
                false,
            ),
            ("data", "cl", "S.PHPL2", "S_PHPL2", "a", ["Ar32", "A16", "Ass", "A16"]) => (
                Op::ProcessAlarm(Box::new(ProcessAlarm::compile(i, labels)?)),
                "process_power_factor_alarm",
                "ld-process-power-factor-alarm-provisional-1",
                false,
            ),
            ("data", "cl", "S.LIMT", "S_LIMT", "a", ["Ar32", "A16", "A16", "Ass"])
            | ("data", "cl", "S.VLMT1", "S_VLMT1", "a", ["Ar32", "A16", "A16", "Ass"]) => (
                Op::ProcessLimiter(Box::new(ProcessLimiter::compile(i, labels)?)),
                if i.operation == "S_LIMT" {
                    "process_limit"
                } else {
                    "process_rate_limit"
                },
                "ld-process-functions-provisional-1",
                false,
            ),
            ("data", "cl", "S.DBND", "S_DBND", "a", ["Ar32", "A16", "A16", "Ass"])
            | ("data", "cl", "S.VLMT2", "S_VLMT2", "a", ["Ar32", "A16", "A16", "Ass"]) => (
                Op::ProcessLimiter(Box::new(ProcessLimiter::compile(i, labels)?)),
                "process_control",
                "ld-process-control-provisional-1",
                false,
            ),
            ("data", "cl", "S.I", "S_I", "a", ["A16", "Ar32", "A16", "Ass"])
            | ("data", "cl", "S.D", "S_D", "a", ["A16", "Ar32", "A16", "Ar32"])
            | ("data", "cl", "S.AMR", "S_AMR", "a", ["A16", "Ar32", "A16", "Ass"])
            | ("data", "cl", "S.BUMP", "S_BUMP", "a", ["A16", "Ar32", "A16", "A16"])
            | ("data", "cl", "S.DED", "S_DED", "a", ["A16", "A16", "A16", "A16"]) => (
                Op::ProcessControl(Box::new(ProcessControl::compile(i, labels)?)),
                "process_control",
                "ld-process-control-provisional-1",
                false,
            ),
            ("data", "cl", "S.2PID", "S_2PID", "a", ["Ar32", "A16", "A16", "A16", "Ar32"]) => (
                Op::ProcessPid(Box::new(ProcessPid::compile(i, labels)?)),
                "process_pid",
                "ld-process-functions-provisional-1",
                false,
            ),
            ("data", "cl", "S.PID", "S_PID", "a", ["Ar32", "A16", "A16", "A16", "Ar32"]) => (
                Op::ProcessPid(Box::new(ProcessPid::compile(i, labels)?)),
                "process_pid",
                "ld-process-pid-provisional-1",
                false,
            ),
            ("data", "cl", "S.AT1", "S_AT1", "a", ["A16", "A16u", "A16u", "A16", "A16"]) => (
                Op::ProcessAutoTune(Box::new(ProcessAutoTune::compile(i, labels)?)),
                "process_auto_tune",
                "ld-process-functions-provisional-1",
                false,
            ),
            ("data", "cl", "S.ENG", "S_ENG", "a", ["Ar32", "Ar32", "A16", "Ass"])
            | ("data", "cl", "S.IENG", "S_IENG", "a", ["Ar32", "Ar32", "A16", "Ass"])
            | ("data", "cl", "S.SQR", "S_SQR", "a", ["Ar32", "Ar32", "A16", "Ass"]) => (
                Op::ProcessConversion(Box::new(ProcessConversion::compile(i, labels)?)),
                match i.operation.as_str() {
                    "S_ENG" => "process_engineering",
                    "S_IENG" => "process_inverse_engineering",
                    _ => "process_sqrt",
                },
                "ld-process-functions-provisional-1",
                false,
            ),
            ("data", "cl", "S.ADD", "S_ADD", "a", ["A16", "Ar32", "A16", "Ass"])
            | ("data", "cl", "S.SUB", "S_SUB", "a", ["A16", "Ar32", "A16", "Ass"])
            | ("data", "cl", "S.MUL", "S_MUL", "a", ["A16", "Ar32", "A16", "Ass"])
            | ("data", "cl", "S.DIV", "S_DIV", "a", ["A16", "Ar32", "A16", "Ass"])
            | ("data", "cl", "S.SUM", "S_SUM", "a", ["A16", "Ar32", "A16", "Ass"])
            | ("data", "cl", "S.TPC", "S_TPC", "a", ["A16", "Ar32", "A16", "Ass"]) => {
                let arithmetic = "ld-process-arithmetic-provisional-1";
                let functions = "ld-process-functions-provisional-1";
                let (operation, name, version) = match i.operation.as_str() {
                    "S_ADD" => (ProcessKind::Add, "process_sum", arithmetic),
                    "S_SUB" => (ProcessKind::Subtract, "process_sum", arithmetic),
                    "S_MUL" => (ProcessKind::Multiply, "process_product", arithmetic),
                    "S_DIV" => (ProcessKind::Divide, "process_divide", arithmetic),
                    "S_SUM" => (ProcessKind::Integrate, "process_integral", functions),
                    _ => (ProcessKind::Correct, "process_correction", functions),
                };
                (
                    Op::ProcessArithmetic(Box::new(ProcessArithmetic::compile(
                        i, labels, operation,
                    )?)),
                    name,
                    version,
                    false,
                )
            }
        }

        // Scalar, bit, and block operations.
        try_forms! {
            ("data", "cl", "INT2FLT", "INT2FLT", "a", ["A16s", "Ar32"])
            | ("data", "cl", "DINT2FLT", "INT2FLT", "a", ["A32s", "Ar32"]) => (
                Op::ToReal(arg(0, false)?, arg(1, true)?),
                "convert",
                INSTRUCTIONS,
                false,
            ),
            ("data", "cl", "FLT2INT", "FLT2INT", "a", ["Ar32", "A16s"])
            | ("data", "cl", "FLT2DINT", "FLT2INT", "a", ["Ar32", "A32s"]) => (
                Op::ToInt(
                    arg(0, false)?,
                    arg(1, true)?,
                    if i.ld_operation == "FLT2INT" {
                        "A16s"
                    } else {
                        "A32s"
                    },
                ),
                "convert",
                INSTRUCTIONS,
                false,
            ),
            ("data", "cl", "E+", "AddOpe", "a", ["Ar32", "Ar32"] | ["Ar32", "Ar32", "Ar32"])
            | ("data", "cl", "E-", "SubOpe", "a", ["Ar32", "Ar32"] | ["Ar32", "Ar32", "Ar32"])
            | ("data", "cl", "E*", "MulOpe", "a", ["Ar32", "Ar32", "Ar32"])
            | ("data", "cl", "E/", "DivOpe", "a", ["Ar32", "Ar32", "Ar32"])
            | ("data", "cl", "E+P", "AddOpe", "p", ["Ar32", "Ar32"] | ["Ar32", "Ar32", "Ar32"])
            | ("data", "cl", "E*P", "MulOpe", "p", ["Ar32", "Ar32", "Ar32"])
            | ("data", "cl", "E/P", "DivOpe", "p", ["Ar32", "Ar32", "Ar32"])
            | ("data", "cl", "E-P", "SubOpe", "p", ["Ar32", "Ar32", "Ar32"]) => {
                let last = types.len() - 1;
                let (left, right) = if last == 1 { (1, 0) } else { (0, 1) };
                let pulse = i.condition == "p";
                (
                    Op::RealArithmetic {
                        left: arg(left, false)?,
                        right: arg(right, false)?,
                        dest: arg(last, true)?,
                        operation: i.operation.clone(),
                        pulse,
                    },
                    "arithmetic",
                    if matches!(i.ld_operation.as_str(), "E*P" | "E/P") {
                        "ld-application-probe-provisional-1"
                    } else if pulse {
                        EXTENSIONS
                    } else {
                        INSTRUCTIONS
                    },
                    pulse,
                )
            }
            ("data", "cl", "INT2DINT", "INT2INT", "a", ["A16s", "A32s"])
            | ("data", "cl", "DINT2INT", "INT2INT", "a", ["A32s", "A16s"]) => {
                let narrow = i.ld_operation == "DINT2INT";
                (
                    Op::Convert {
                        source: arg(0, false)?,
                        dest: arg(1, true)?,
                        narrow,
                    },
                    "convert",
                    if narrow { INSTRUCTIONS } else { EXTENSIONS },
                    false,
                )
            }
            ("data", "cl", "+", "AddOpe", "a", ["A16s", "A16s"] | ["A16s", "A16s", "A16s"])
            | ("data", "cl", "+P", "AddOpe", "p", ["A16s", "A16s"] | ["A16s", "A16s", "A16s"])
            | ("data", "cl", "-", "SubOpe", "a", ["A16s", "A16s", "A16s"])
            | ("data", "cl", "*", "MulOpe", "a", ["A16s", "A16s", "A32s"])
            | ("data", "cl", "*P", "MulOpe", "p", ["A16s", "A16s", "A32s"])
            | ("data", "cl", "D+", "AddOpe", "a", ["A32s", "A32s"] | ["A32s", "A32s", "A32s"])
            | ("data", "cl", "D-", "SubOpe", "a", ["A32s", "A32s"] | ["A32s", "A32s", "A32s"]) => {
                let last = types.len() - 1;
                // A two-operand instruction reads the destination first (D := D op S).
                let (left, right) = if last == 1 { (1, 0) } else { (0, 1) };
                let pulse = i.condition == "p";
                let version = if (i.ld_operation == "D-" && last == 1) || i.ld_operation == "*P" {
                    EXTENSIONS
                } else {
                    INSTRUCTIONS
                };
                (
                    Op::Arithmetic {
                        left: arg(left, false)?,
                        right: arg(right, false)?,
                        dest: arg(last, true)?,
                        operation: match i.operation.as_str() {
                            "AddOpe" => IntegerOp::Add,
                            "SubOpe" => IntegerOp::Subtract,
                            "MulOpe" => IntegerOp::Multiply,
                            _ => unreachable!(),
                        },
                        pulse,
                    },
                    "arithmetic",
                    version,
                    pulse,
                )
            }
            ("data", "cl", ld, op, cond, [a, b, c])
                if matches!(
                    (op, *a, *b, *c),
                    ("MulOpe" | "DivOpe", "A32s", "A32s", "A32sa")
                        | ("MulOpe" | "DivOpe", "A32u", "A32u", "A32ua")
                        | ("DivOpe", "A16s", "A16s", "A16sa")
                        | ("DivOpe", "A16u", "A16u", "A16ua")
                ) && matches!(cond, "a" | "p")
                    && ld
                        == format!(
                            "{}{}{}{}",
                            if a.starts_with("A32") { "D" } else { "" },
                            if op == "MulOpe" { "*" } else { "/" },
                            if cond == "p" { "P" } else { "" },
                            if a.ends_with('u') { "_U" } else { "" }
                        ) =>
            {
                let raw = &i.operands[2].operand;
                let count = if types[0].starts_with("A16") { 2 } else { 4 };
                let pair = if count == 4 && i.operation != "MulOpe" {
                    Arg::dint_pair(raw, labels, types[0].ends_with('s'))?
                } else {
                    None
                };
                let words = match pair {
                    Some(pair) => pair,
                    None => {
                        let word_type = if count == 2 { types[0] } else { "A16" };
                        let base = Arg::word_block(raw, word_type, true, labels)?;
                        (0..count)
                            .map(|k| base.word_at(k))
                            .collect::<Result<Vec<_>>>()?
                    }
                };
                let (operation, n, v) = if i.operation == "MulOpe" {
                    (WideOp::Product, "multiply_wide", EXTENSIONS)
                } else {
                    (
                        WideOp::Divide {
                            width: count * 8,
                            signed: types[0].ends_with('s'),
                        },
                        "divide_remainder",
                        "ld-blocks-provisional-1",
                    )
                };
                (
                    Op::Wide {
                        operation,
                        left: arg(0, false)?,
                        right: arg(1, false)?,
                        words,
                        pulse: cond == "p",
                    },
                    n,
                    v,
                    cond == "p",
                )
            }
            ("data", "cl", "WAND", "AND", "a", ["A16", "A16"] | ["A16", "A16", "A16"])
            | ("data", "cl", "DAND", "AND", "a", ["A32", "A32", "A32"])
            | ("data", "cl", "WOR", "OR", "a", ["A16", "A16"] | ["A16", "A16", "A16"])
            | ("data", "cl", "DOR", "OR", "a", ["A32", "A32", "A32"])
            | ("data", "cl", "WXOR", "XOR", "a", ["A16", "A16"]) => {
                let last = types.len() - 1;
                let (left, right) = if last == 1 { (1, 0) } else { (0, 1) };
                let (op, name, version) = match i.ld_operation.as_str() {
                    "WAND" | "DAND" => (WordOp::And, "word_and", INSTRUCTIONS),
                    "WOR" if last == 2 => (WordOp::Or, "word_or", "ld-file-register-provisional-1"),
                    "WOR" => (WordOp::Or, "word_or", EXTENSIONS),
                    "DOR" => (WordOp::Or, "word_or", "ld-words-provisional-1"),
                    "WXOR" => (WordOp::Xor, "word_xor", EXTENSIONS),
                    _ => unreachable!(),
                };
                (
                    Op::Word(op, arg(left, false)?, arg(right, false)?, arg(last, true)?),
                    name,
                    version,
                    false,
                )
            }
            ("data", "cl", "CMLB", "CML", "a", ["Abl", "Abl"])
            | ("data", "cl", "CMLBP", "CML", "p", ["Abl", "Abl"]) => {
                let pulse = i.condition == "p";
                (
                    Op::Complement(arg(0, false)?, arg(1, true)?, pulse),
                    "complement",
                    if pulse {
                        "ld-r08p-block-provisional-1"
                    } else {
                        INSTRUCTIONS
                    },
                    pulse,
                )
            }
            ("data", "cl", "ENEG", "NEG", "a", ["Ar32"]) => {
                (Op::NegateReal(arg(0, true)?), "negate", INSTRUCTIONS, false)
            }
            ("data", "cl", "SFR", "SFR", "a", ["A16", "A16"])
            | ("data", "cl", "SFL", "SFL", "a", ["A16", "A16"])
            | ("data", "cl", "SFRP", "SFR", "p", ["A16", "A16"])
            | ("data", "cl", "SFLP", "SFL", "p", ["A16", "A16"]) => {
                let left = i.operation == "SFL";
                let pulse = i.condition == "p";
                let version = if i.ld_operation == "SFR" {
                    "ld-words-provisional-1"
                } else {
                    "ld-cpu-data-provisional-1"
                };
                (
                    Op::Shift {
                        target: arg(0, true)?,
                        count: arg(1, false)?,
                        left,
                        pulse,
                        carry: Arg::parse("SM700", "Abl", true)?,
                    },
                    if left { "shift_left" } else { "shift_right" },
                    version,
                    pulse,
                )
            }
            ("data", "cl", "TEST", "TEST", "a", ["A16", "A16", "Abl"])
            | ("data", "cl", "BSET", "BSET", "a", ["A16", "A16"])
            | ("data", "cl", "BRST", "BRST", "a", ["A16", "A16"]) => {
                let (op, dest, name, version) = match i.ld_operation.as_str() {
                    "TEST" => (WordOp::TestBit, 2, "bit_test", INSTRUCTIONS),
                    "BSET" => (WordOp::SetBit, 0, "bit_set", INSTRUCTIONS),
                    "BRST" => (WordOp::ResetBit, 0, "bit_reset", INSTRUCTIONS),
                    _ => unreachable!(),
                };
                (
                    Op::Word(op, arg(0, false)?, arg(1, false)?, arg(dest, true)?),
                    name,
                    version,
                    false,
                )
            }
            ("data", "cl", "BMOV", "BMOV", "a", ["A16", "A16", "A16"])
            | ("data", "cl", "FMOV", "FMOV", "a", ["A16", "A16", "A16"])
            | ("data", "cl", "FMOVP", "FMOV", "p", ["A16", "A16", "A16"])
            | ("data", "cl", "BMOVP", "BMOV", "p", ["A16", "A16", "A16"]) => {
                let fill = i.operation == "FMOV";
                let pulse = i.condition == "p";
                let source = if fill {
                    arg(0, false)?
                } else {
                    Arg::word_block(&i.operands[0].operand, "A16", false, labels)?
                };
                (
                    Op::WordBlock {
                        source,
                        dest: Arg::word_block(&i.operands[1].operand, "A16", true, labels)?,
                        count: arg(2, false)?,
                        fill,
                        pulse,
                    },
                    if fill { "block_fill" } else { "block_move" },
                    if pulse && !fill {
                        EXTENSIONS
                    } else {
                        "ld-blocks-provisional-1"
                    },
                    pulse,
                )
            }
            ("data", "cl", "LIMIT", "LIMIT", "a", ["A16s", "A16s", "A16s", "A16s"])
            | ("data", "cl", "DLIMIT", "LIMIT", "a", ["A32s", "A32s", "A32s", "A32s"]) => (
                Op::Limit {
                    lower: arg(0, false)?,
                    upper: arg(1, false)?,
                    input: arg(2, false)?,
                    dest: arg(3, true)?,
                },
                "limit",
                EXTENSIONS,
                false,
            ),
            ("data", "cl", "INC", "INC", "a", ["A16s"])
            | ("data", "cl", "INCP", "INC", "p", ["A16s"])
            | ("data", "cl", "DINC", "INC", "a", ["A32s"])
            | ("data", "cl", "DINCP", "INC", "p", ["A32s"])
            | ("data", "cl", "DDEC", "DEC", "a", ["A32s"]) => {
                let pulse = i.condition == "p";
                let inc = i.operation == "INC";
                (
                    Op::Count {
                        dest: arg(0, true)?,
                        delta: if inc { 1 } else { -1 },
                        pulse,
                    },
                    if inc { "increment" } else { "decrement" },
                    if types[0] == "A16s" {
                        EXTENSIONS
                    } else {
                        INSTRUCTIONS
                    },
                    pulse,
                )
            }
        }

        // Data, string, and timing operations.
        try_forms! {
            ("data", "cl", _, mil, cond, _)
                if name == "cpu_data_function"
                    && version == "ld-r08p-data-functions-provisional-1"
                    && mil != "SORTD" =>
            {
                (
                    Op::CpuDataFunction(
                        Box::new(data_functions::DataFunction::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    "cpu_data_function",
                    "ld-r08p-data-functions-provisional-1",
                    cond == "p",
                )
            }
            ("data", "cl", _, mil, cond, _)
                if name == "cpu_string_edit" || mil == "STRINS" && name == "string_insert" =>
            {
                let (kind, version) = if mil == "STRINS" {
                    (
                        "string_insert",
                        if cond == "a" {
                            "ld-strings-provisional-1"
                        } else {
                            "ld-r08p-string-edit-provisional-1"
                        },
                    )
                } else {
                    ("cpu_string_edit", "ld-r08p-string-edit-provisional-1")
                };
                (
                    Op::CpuStringEdit(
                        Box::new(string_edit::StringEdit::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    kind,
                    version,
                    cond == "p",
                )
            }
            ("data", "cl", _, mil @ ("DECO" | "ENCO"), cond, ["Aea", "Aea", "A16"]) => {
                let (kind, version) = if mil == "DECO" {
                    (
                        "decode",
                        if cond == "a" {
                            "ld-decode-scale-provisional-1"
                        } else {
                            "ld-cpu-data-provisional-1"
                        },
                    )
                } else {
                    ("encode", "ld-cpu-data-provisional-1")
                };
                (
                    Op::CpuEncoding(
                        Box::new(encoding::Encoding::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    kind,
                    version,
                    cond == "p",
                )
            }
            ("data", "cl", _, mil, cond, _)
                if matches!(
                    name.as_str(),
                    "cpu_text_conversion" | "decimal_string_value" | "hex_string_value"
                ) && matches!(
                    mil,
                    "DABIN"
                        | "HABIN"
                        | "DABCD"
                        | "BINDA"
                        | "BINHA"
                        | "BCDDA"
                        | "VAL"
                        | "STR"
                        | "ASC2INT"
                        | "INT2ASC"
                        | "EVAL"
                        | "EREXP"
                ) =>
            {
                let (kind, version) = if i.ld_operation == "DVAL" {
                    ("decimal_string_value", "ld-strings-provisional-1")
                } else if mil == "ASC2INT" {
                    (
                        "hex_string_value",
                        if cond == "a" {
                            "ld-strings-provisional-1"
                        } else {
                            "ld-r08p-text-conversion-provisional-1"
                        },
                    )
                } else {
                    (
                        "cpu_text_conversion",
                        "ld-r08p-text-conversion-provisional-1",
                    )
                };
                (
                    Op::CpuTextConversion(
                        Box::new(text_conversion::TextConversion::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    kind,
                    version,
                    cond == "p",
                )
            }
            ("data", "cl", _, _, cond, _)
                if name == "cpu_timing_extended" && version == "ld-r08en-time-provisional-1" =>
            {
                (
                    Op::CpuTimeExtended(
                        Box::new(time_extended::TimeExtended::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    "cpu_timing_extended",
                    "ld-r08en-time-provisional-1",
                    cond == "p",
                )
            }
        }

        // Comparisons, numeric operations, and remaining typed forms.
        try_forms! {
            ("data", "cl", _, "CMP" | "ZCP" | "ECMP" | "EDCMP" | "EZCP" | "EDZCP", cond, _) => (
                Op::CpuCompare(
                    Box::new(compare_output::Comparison::compile(i, &types, labels)?),
                    cond == "p",
                ),
                "cpu_compare_output",
                "ld-cpu-compare-output-provisional-1",
                cond == "p",
            ),
            ("data", "cl", _, _, cond, _)
                if name == "cpu_bcd" && version == "ld-r08p-bcd-provisional-1" =>
            {
                (
                    Op::CpuBcd(Box::new(bcd::Bcd::compile(i, &types, labels)?), cond == "p"),
                    "cpu_bcd",
                    "ld-r08p-bcd-provisional-1",
                    cond == "p",
                )
            }
            ("data", "cl", _, mil, cond, _)
                if name == "cpu_transfer_clock"
                    && version == "ld-r08p-transfer-clock-provisional-1"
                    && matches!(
                        mil,
                        "EMOD"
                            | "SEG"
                            | "NDIS"
                            | "NUNI"
                            | "DATEPlus"
                            | "DATEMinus"
                            | "TIME2SEC"
                            | "SEC2TIME"
                    ) =>
            {
                (
                    Op::CpuTransferClock(
                        Box::new(
                            transfer_clock::TransferClock::compile(i, &types, labels)?
                                .ok_or_else(bad)?,
                        ),
                        cond == "p",
                    ),
                    "cpu_transfer_clock",
                    "ld-r08p-transfer-clock-provisional-1",
                    cond == "p",
                )
            }
            ("data", "cl", _, _, cond, _)
                if name == "cpu_data_extended"
                    && version == "ld-r08en-data-extended-provisional-1" =>
            {
                (
                    Op::CpuDataExtended(
                        Box::new(data_extended::DataExtended::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    "cpu_data_extended",
                    "ld-r08en-data-extended-provisional-1",
                    cond == "p",
                )
            }
            ("data", "cl", _, mil, cond, _)
                if name == "cpu_search" && version == "ld-r08p-search-provisional-1"
                    || name == "cpu_transfer_clock"
                        && version == "ld-r08p-transfer-clock-provisional-1"
                        && matches!(mil, "MAX" | "MIN") =>
            {
                let (kind, version) = if name == "cpu_search" {
                    ("cpu_search", "ld-r08p-search-provisional-1")
                } else {
                    ("cpu_transfer_clock", "ld-r08p-transfer-clock-provisional-1")
                };
                (
                    Op::CpuSearch(
                        Box::new(search::Search::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    kind,
                    version,
                    cond == "p",
                )
            }
            ("data", "cl", _, _, cond, _)
                if name == "cpu_shift_extended" && version == "ld-r08en-shift-provisional-1" =>
            {
                (
                    Op::CpuShift(
                        Box::new(shift_extended::ExtendedShift::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    "cpu_shift_extended",
                    "ld-r08en-shift-provisional-1",
                    cond == "p",
                )
            }
            ("data", "cl", _, mil, cond, _)
                if matches!(
                    mil,
                    "BKRST"
                        | "BXCH"
                        | "DFMOV"
                        | "BSFR"
                        | "BSFL"
                        | "SFTBR"
                        | "SFTBL"
                        | "DSFR"
                        | "DSFL"
                        | "SFTWR"
                        | "SFTWL"
                        | "BMOV"
                        | "FMOV"
                        | "BLKMOV"
                ) =>
            {
                let (model, version) = if matches!(
                    i.ld_operation.trim_end_matches('P'),
                    "BMOVL" | "FMOVL" | "DFMOVL" | "BLKMOVB"
                ) {
                    ("cpu_transfer_clock", "ld-r08p-transfer-clock-provisional-1")
                } else {
                    ("cpu_block", "ld-r08p-block-provisional-1")
                };
                (
                    Op::CpuTransfer(
                        Box::new(block_transfer::Transfer::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    model,
                    version,
                    cond == "p",
                )
            }
            ("data", "cl", _, _, cond, _)
                if version == "ld-r08p-block-provisional-1" && name == "cpu_block" =>
            {
                (
                    Op::CpuBlock(
                        Box::new(block_integer::Block::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    "cpu_block",
                    "ld-r08p-block-provisional-1",
                    cond == "p",
                )
            }
            ("data", "cl", _, mil, cond, _)
                if (name == "cpu_real"
                    || (name == "cpu_conversion" && !matches!(mil, "INT2INT" | "BTOW"))) =>
            {
                let (model, version) = if matches!(
                    mil,
                    "FLT2INT" | "DBL2INT" | "INT2FLT" | "INT2DBL" | "DBL2FLT" | "FLT2DBL"
                ) {
                    ("cpu_conversion", "ld-r08p-conversion-provisional-1")
                } else {
                    ("cpu_real", "ld-cpu-real-provisional-1")
                };
                (
                    Op::CpuReal(
                        Box::new(real_cpu::RealInstruction::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    model,
                    version,
                    cond == "p",
                )
            }
            ("data", "cl", ld, "SCL" | "SCL2" | "DSCL2", cond, _) => {
                let (model, version) = match ld {
                    "SCL" => ("scale", "ld-decode-scale-provisional-1"),
                    "SCLP" => ("scale", "ld-r08p-scaling-provisional-1"),
                    _ => ("cpu_scaling", "ld-r08p-scaling-provisional-1"),
                };
                (
                    Op::CpuScale(
                        Box::new(scale::Scale::compile(i, &types, labels)?),
                        cond == "p",
                    ),
                    model,
                    version,
                    cond == "p",
                )
            }
            ("data", "cl", _, _, _, _) => match integer::compile(i, &types, labels)? {
                Some(op) => op,
                None => range::compile(i, &types, labels)?.ok_or_else(bad)?,
            },
        }

        Err(bad())
    }
}

#[derive(Default)]
struct Rail {
    power: Option<bool>,
    blocks: Vec<bool>,
    memory: Vec<bool>,
}
impl Rail {
    fn get(&self) -> Result<bool> {
        self.power.ok_or_else(|| "no_condition".into())
    }
    fn combine(&mut self, logic: Logic, value: bool) -> Result<()> {
        self.power = Some(match logic {
            Logic::Load => {
                self.blocks.extend(self.power);
                value
            }
            Logic::And => self.get()? && value,
            Logic::Or => self.get()? || value,
        });
        Ok(())
    }
    fn branch(&mut self, branch: Branch) -> Result<()> {
        match branch {
            Branch::Push => self.memory.push(self.get()?),
            Branch::Read => self.power = Some(*self.memory.last().ok_or("branch_underflow")?),
            Branch::Pop => self.power = Some(self.memory.pop().ok_or("branch_underflow")?),
            Branch::And | Branch::Or => {
                let value = self.blocks.pop().ok_or("branch_underflow")?;
                let p = self.get()?;
                self.power = Some(if matches!(branch, Branch::And) {
                    p && value
                } else {
                    p || value
                });
            }
        }
        Ok(())
    }
}

pub(crate) struct Row {
    pub key: (String, String),
    pub steps: Vec<Step>,
    pub pointers: Vec<String>,
}
#[derive(Default)]
pub(crate) struct RowState {
    master: Option<bool>,
    row_disabled: bool,
    next: usize,
    inactive_phase: Option<bool>,
    rail: Rail,
    propagate_operation_errors: bool,
    trace_function: bool,
}

impl RowState {
    pub(crate) fn function(trace_function: bool) -> Self {
        Self {
            trace_function,
            ..Self::default()
        }
    }

    /// A fresh row inherits the master rail of the same body.
    pub(crate) fn advance(&mut self) {
        *self = Self {
            master: self.master,
            row_disabled: self.master == Some(false),
            trace_function: self.trace_function,
            ..Self::default()
        };
    }

    /// A single LD-form output in FBD inherits the worksheet's ON accumulator.
    pub(crate) fn powered() -> Self {
        Self {
            propagate_operation_errors: true,
            rail: Rail {
                power: Some(true),
                ..Rail::default()
            },
            ..Self::default()
        }
    }
}

pub(crate) enum RowFlow<'a> {
    InterruptReturn,
    Next,
    Call(&'a Call, bool),
    Jump(&'a JumpTarget),
    GoEnd(Option<usize>),
    Loop(LoopAction<'a>),
    Return,
    End,
}

pub(crate) enum JumpTarget {
    Pointer(String),
    Row(usize),
}

impl JumpTarget {
    fn index(&self) -> Result<usize> {
        match self {
            Self::Row(index) => Ok(*index),
            Self::Pointer(pointer) => Err(format!("jump_target_unresolved: {pointer}")),
        }
    }
}

/// Pointer visibility is local to the actual executable body, including its
/// truncation at FEND, RET, or IRET. Missing and ambiguous targets keep their
/// spelling so only a taken branch reports the original runtime error.
pub(crate) fn resolve_targets(rows: &mut [Row]) {
    let mut pointers = std::collections::HashMap::new();
    for (index, row) in rows.iter_mut().enumerate() {
        for name in std::mem::take(&mut row.pointers) {
            pointers
                .entry(name)
                .and_modify(|known| *known = None)
                .or_insert(Some(index));
        }
    }
    let mut following_end = None;
    for (index, row) in rows.iter_mut().enumerate().rev() {
        let mut has_end = false;
        for step in &mut row.steps {
            match &mut step.op {
                Op::Jump(target) | Op::TransferControl(target, _) | Op::Break(_, target, _) => {
                    if let JumpTarget::Pointer(name) = target {
                        if let Some(&Some(index)) = pointers.get(name) {
                            *target = JumpTarget::Row(index);
                        }
                    }
                }
                Op::GoEnd(target) => *target = following_end,
                Op::End => has_end = true,
                _ => {}
            }
        }
        if has_end {
            following_end = Some(index);
        }
    }
}

impl Row {
    pub(crate) fn calls(&self) -> impl Iterator<Item = &Call> {
        self.steps.iter().filter_map(|s| match &s.op {
            Op::Call(site) | Op::ConditionalCall(site, _) => Some(site),
            _ => None,
        })
    }

    pub(crate) fn ends_interrupt(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s.op, Op::InterruptReturn))
    }
    pub(crate) fn ends_body(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s.op, Op::Return | Op::End))
    }

    pub(crate) fn nonexecuted<'a>(
        &'a self,
        mem: &mut Memory,
        edges: &mut [bool],
    ) -> Result<RowFlow<'a>> {
        let _address_row = crate::address_trace::enter_ld_row(&self.key);
        let mut flow = RowFlow::Next;
        for step in &self.steps {
            if step.clear_edge {
                edges[step.edge] = false
            }
            match &step.op {
                Op::Grid(_)
                | Op::InvokeWhenPowered(_)
                | Op::CopyPort(..)
                | Op::CopyTextPort(..)
                | Op::CopyAggregatePort(_)
                | Op::WiredOutputs(..)
                | Op::Invoke(_)
                | Op::Function(..) => {
                    return Err(format!("nonexecution_fb_unresolved: {}", self.key.1))
                }
                Op::Sort(op) => op.nonexecuted(edges, step.edge),
                Op::Return => flow = RowFlow::Return,
                Op::End => flow = RowFlow::End,
                Op::Pulse(_, arg) => mem.write(arg, Scalar::Bool(false))?,
                Op::Coil(arg) => mem.output_bit(arg, false, false)?,
                Op::TimerCoil(raw, kind, setting, high) => {
                    mem.timer_coil(raw, *kind, false, mem.read(setting)?.integer()?, *high)?;
                }
                Op::TransferControl(_, true) => {
                    mem.scj.remove(&step.edge);
                }
                _ => {}
            }
        }
        Ok(flow)
    }

    pub fn resume<'a>(
        &'a self,
        mem: &mut Memory,
        edges: &mut [bool],
        state: &mut RowState,
    ) -> Result<RowFlow<'a>> {
        if state.next == 0 && mem.service.as_ref().is_some_and(|image| image.halted) {
            return Err("cpu_stopped: PABORT".into());
        }
        let _address_row = crate::address_trace::enter_ld_row(&self.key);
        let rail = &mut state.rail;
        let trace_function = state.trace_function;
        let mut flow = RowFlow::Next;
        while let Some(step) = self.steps.get(state.next) {
            state.next += 1;
            let remember = state.master != Some(false);
            let edge = |edges: &mut [bool], value: bool, rising: bool| {
                if !remember {
                    return false;
                }
                let old = std::mem::replace(&mut edges[step.edge], value);
                if rising {
                    value && !old
                } else {
                    old && !value
                }
            };
            let mut execute = || -> Result<()> {
                if let Some(falling) = state.inactive_phase {
                    if !matches!(step.op, Op::PhaseReset) {
                        if falling {
                            match &step.op {
                                Op::Coil(arg) => mem.output_bit(arg, false, false)?,
                                Op::TimerCoil(raw, kind, setting, high) => {
                                    mem.timer_coil(
                                        raw,
                                        *kind,
                                        false,
                                        mem.read(setting)?.integer()?,
                                        *high,
                                    )?;
                                }
                                _ => {}
                            }
                        }
                        return Ok(());
                    }
                }
                if state.row_disabled
                    && matches!(
                        &step.op,
                        Op::Grid(_)
                            | Op::InvokeWhenPowered(_)
                            | Op::CopyPort(..)
                            | Op::CopyTextPort(..)
                            | Op::CopyAggregatePort(_)
                            | Op::WiredOutputs(..)
                            | Op::Invoke(_)
                            | Op::Function(..)
                    )
                {
                    return Err(format!("fb_call_rail_off: {}", self.key.1));
                }
                match &step.op {
                    Op::Sfc(op) => op.run(mem, rail, state.row_disabled, |value| {
                        edge(edges, value, true)
                    })?,
                    Op::MasterControl(target) => {
                        if state.master.is_some() {
                            return Err("mc_level_open: N0".into());
                        }
                        let on = rail.get()?;
                        mem.write(target, Scalar::Bool(on))?;
                        state.master = Some(on);
                    }
                    Op::MasterReset => {
                        if rail.power.is_some() {
                            return Err("mcr_conditioned".into());
                        }
                        state.master.take().ok_or("mcr_unmatched: N0")?;
                    }
                    Op::PhaseStart(arg) => {
                        let active = mem.read(arg)?.bit()? && !state.row_disabled;
                        let previous = std::mem::replace(&mut edges[step.edge], active);
                        let falling = previous && !active;
                        rail.combine(Logic::Load, active)?;
                        if active {
                            mem.last_phase = Some(arg.clone());
                        } else {
                            state.inactive_phase = Some(falling);
                        }
                    }
                    Op::PhaseReset => state.inactive_phase = None,
                    Op::PhaseChange(target) => {
                        if rail.get()? {
                            if let Some(old) = mem.last_phase.clone() {
                                mem.write(&old, Scalar::Bool(false))?;
                            }
                            if let Some(target) = target {
                                mem.write(target, Scalar::Bool(true))?;
                            }
                        }
                    }
                    Op::EdgeRelay(arg, rise) => {
                        let power = rail.get()?;
                        if state.row_disabled {
                            rail.power = Some(false);
                            return Ok(());
                        }
                        let previous = mem.read(arg)?.bit()?;
                        mem.write(arg, Scalar::Bool(power))?;
                        rail.power = Some(if *rise {
                            power && !previous
                        } else {
                            previous && !power
                        });
                    }
                    Op::SequenceBit {
                        target,
                        pulse,
                        direct,
                    } => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        if enabled {
                            mem.sequence_bit(target, *direct)?;
                        }
                    }
                    Op::Stop => {
                        if rail.get()? {
                            mem.stop_cpu();
                            return Err("cpu_stopped: STOP".into());
                        }
                    }
                    Op::WordBlock {
                        source,
                        dest,
                        count,
                        fill,
                        pulse,
                    } => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        if enabled {
                            let count = u16::try_from(mem.read(count)?.integer()?)
                                .map_err(|_| "invalid word count")?;
                            if mem.try_physical_word_block(source, dest, count, *fill)? {
                                return Ok(());
                            }
                            let dest = dest.resolve_word_block(mem, count)?;
                            dest.check_member_count(u32::from(count))?;
                            let targets = (0..u32::from(count))
                                .map(|n| dest.word_at(n))
                                .collect::<Result<Vec<_>>>()?;
                            if *fill {
                                // Even a zero count still evaluates the scalar source.
                                let value = mem.read(source)?;
                                for target in &targets {
                                    mem.write(target, value)?;
                                }
                            } else {
                                // Stage all source words before touching the destination. The
                                // two ranges may overlap in either direction.
                                let source = source.resolve_word_block(mem, count)?;
                                source.check_member_count(u32::from(count))?;
                                let values = (0..u32::from(count))
                                    .map(|n| mem.read(&source.word_at(n)?))
                                    .collect::<Result<Vec<_>>>()?;
                                for (target, value) in targets.iter().zip(values) {
                                    mem.write(target, value)?;
                                }
                            }
                        }
                    }
                    Op::WordReset(target) => {
                        if rail.get()? {
                            mem.write(target, Scalar::Int(0))?;
                        }
                    }
                    Op::FileRegisterBlock(source, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            let block = mem.read(source)?.integer()?;
                            mem.select_file_register_block(block)?;
                        }
                    }
                    Op::CpuSetting(setting, pulse) => {
                        let power = if setting.left_rail() {
                            rail.power.unwrap_or(true)
                        } else {
                            rail.get()?
                        } && !state.row_disabled;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            setting.run(mem)?
                        }
                    }
                    Op::InterruptReturn => {
                        if rail.power.unwrap_or(true) && !state.row_disabled {
                            if state.next != self.steps.len() {
                                return Err("jump_not_last".into());
                            }
                            flow = RowFlow::InterruptReturn;
                        }
                    }
                    Op::ConditionalCall(site, mode) => {
                        let power = rail.get()?;
                        let previous = edges[step.edge];
                        if remember && !matches!(mode, CallMode::Off) {
                            edges[step.edge] = power
                        }
                        let active = match mode {
                            CallMode::Rising => power && !previous,
                            CallMode::Off => !power,
                            CallMode::Falling => !power && previous,
                            CallMode::ExecuteOrClear => power || previous,
                        };
                        if active && remember {
                            flow = RowFlow::Call(site, !power)
                        }
                    }
                    Op::For(_) | Op::Next => {
                        if rail.power.is_some() {
                            return Err("loop_conditioned".into());
                        }
                        if state.next != self.steps.len() {
                            return Err("loop_not_last".into());
                        }
                        flow = RowFlow::Loop(if let Op::For(count) = &step.op {
                            LoopAction::Start((mem.read(count)?.integer()? as i16).max(1))
                        } else {
                            LoopAction::Next
                        })
                    }
                    Op::Break(target, pointer, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            if state.next != self.steps.len() {
                                return Err("loop_not_last".into());
                            }
                            flow = RowFlow::Loop(LoopAction::Break(target, pointer))
                        }
                    }
                    Op::GoEnd(target) => {
                        if rail.get()? {
                            if state.next != self.steps.len() {
                                return Err("jump_not_last".into());
                            }
                            flow = RowFlow::GoEnd(*target)
                        }
                    }
                    Op::TransferControl(pointer, second_scan) => {
                        let power = if *second_scan {
                            rail.get()?
                        } else {
                            rail.power.unwrap_or(true)
                        } && !state.row_disabled;
                        let active = if *second_scan {
                            let (last, previous, current) = mem
                                .scj
                                .get(&step.edge)
                                .copied()
                                .unwrap_or((usize::MAX, false, false));
                            let previous = if last == mem.scan_number {
                                previous
                            } else {
                                current
                            };
                            if remember {
                                mem.scj
                                    .insert(step.edge, (mem.scan_number, previous, power));
                            }
                            power && previous
                        } else {
                            power
                        };
                        if active {
                            if state.next != self.steps.len() {
                                return Err("jump_not_last".into());
                            }
                            flow = RowFlow::Jump(pointer)
                        }
                    }
                    Op::Call(site) => {
                        if rail.get()? {
                            flow = RowFlow::Call(site, false);
                        }
                    }
                    Op::Grid(row) => {
                        if !matches!(
                            row.resume(mem, edges, &mut RowState::default())?,
                            RowFlow::Next
                        ) {
                            return Err("control_flow_in_fb_grid".into());
                        }
                    }
                    Op::InvokeWhenPowered(row) => {
                        if rail.get()?
                            && !matches!(
                                row.resume(mem, edges, &mut RowState::default())?,
                                RowFlow::Next
                            )
                        {
                            return Err("control_flow_in_enabled_fb_call".into());
                        }
                    }
                    Op::CopyPort(source, dest) => mem.transfer(source, dest)?,
                    Op::CopyTextPort(source, dest, capacity) => mem.copy_text_with_limit(source, dest, *capacity)?,
                    Op::CopyAggregatePort(transfer) => transfer.run(mem)?,
                    Op::WiredOutputs(wired, Some(copied)) => wired.keep(mem, copied)?,
                    Op::WiredOutputs(wired, None) => wired.check(mem)?,
                    Op::Invoke(body) => body.run(mem, edges)?,
                    Op::Function(body, outputs) => mem.with_function_scope(|mem| {
                        let site = crate::fc_trace::requested()
                            .then(|| format!("LD · 回路 {}", self.key.1));
                        body.run_at(mem, edges, site.as_deref().unwrap_or_default())?;
                        if !matches!(
                            outputs.resume(mem, edges, &mut RowState::default())?,
                            RowFlow::Next
                        ) {
                            return Err("control_flow_in_fc_outputs".into());
                        }
                        Ok(())
                    })?,
                    Op::Jump(pointer) => {
                        if rail.get()? {
                            if state.next != self.steps.len() {
                                return Err("jump_not_last".into());
                            }
                            flow = RowFlow::Jump(pointer);
                        }
                    }
                    Op::Return | Op::End => {
                        let ret = matches!(step.op, Op::Return);
                        if rail.power.is_some() {
                            return Err(if ret {
                                "ret_conditioned"
                            } else {
                                "loop_conditioned"
                            }
                            .into());
                        }
                        if state.next != self.steps.len() {
                            return Err(if ret {
                                "jump_not_last"
                            } else {
                                "loop_not_last"
                            }
                            .into());
                        }
                        flow = if ret { RowFlow::Return } else { RowFlow::End };
                    }
                    Op::Interrupt(enable) => {
                        if rail.get()? {
                            mem.interrupts_enabled = *enable;
                        }
                    }
                    Op::AnnunciatorReset => {
                        if edge(edges, rail.get()?, true) {
                            mem.reset_annunciator()?;
                        }
                    }
                    Op::Branch(b) => rail.branch(*b)?,
                    Op::Invert => rail.power = Some(!rail.get()? && !state.row_disabled),
                    Op::NoOperation(unconditioned) => {
                        if *unconditioned && rail.power.is_some() {
                            return Err("no_operation_conditioned".into());
                        }
                    }
                    Op::ResultEdge(rise) => rail.power = Some(edge(edges, rail.get()?, *rise)),
                    Op::Contact(logic, sense, neg, arg) => {
                        let value = crate::fc_trace::diagram_read(mem, arg)?.bit()?;
                        let conducted = match sense {
                            Contact::Plain => value,
                            Contact::Rise => edge(edges, value, true),
                            Contact::Fall => edge(edges, value, false),
                        };
                        rail.combine(*logic, (conducted != *neg) && !state.row_disabled)?;
                    }
                    Op::Comparison(logic, cmp, a, b) => {
                        if matches!(
                            (logic, rail.power),
                            (Logic::And, Some(false)) | (Logic::Or, Some(true))
                        ) {
                            return Ok(());
                        }
                        let value = comparison_contact::numeric(mem, *cmp, a, b)?;
                        rail.combine(*logic, value && !state.row_disabled)?;
                    }
                    Op::CalendarComparison(logic, cmp) => {
                        let value = cmp.run(mem)?;
                        rail.combine(*logic, value && !state.row_disabled)?;
                    }
                    Op::TextComparison(logic, cmp) => {
                        if matches!(
                            (logic, rail.power),
                            (Logic::And, Some(false)) | (Logic::Or, Some(true))
                        ) {
                            return Ok(());
                        }
                        let value = cmp.run(mem)?;
                        rail.combine(*logic, value && !state.row_disabled)?;
                    }
                    Op::Coil(arg) => mem.output_bit(arg, rail.get()?, false)?,
                    Op::TimerCoil(raw, kind, setting, high) => {
                        mem.timer_coil(
                            raw,
                            *kind,
                            rail.get()?,
                            mem.read(setting)?.integer()?,
                            *high,
                        )?;
                    }
                    Op::Pulse(rise, arg) => {
                        if remember {
                            mem.write(arg, Scalar::Bool(edge(edges, rail.get()?, *rise)))?
                        }
                    }
                    Op::Flip(arg) => {
                        if edge(edges, rail.get()?, true) {
                            mem.write(arg, Scalar::Bool(!mem.read(arg)?.bit()?))?;
                        }
                    }
                    Op::Latch(set, arg, pulse) => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        if enabled {
                            mem.output_bit(arg, *set, !*set)?
                        }
                    }
                    Op::Transfer(src, dest, pulse) => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        if enabled {
                            mem.transfer(src, dest)?
                        }
                    }
                    Op::Address(address, dest, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            mem.store_address(dest, address.clone())?;
                        }
                    }
                    Op::ProcessAbsolute(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessSelection(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessTag(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessController(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessGenerator(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessFilter(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessInput(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessAlarm(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessLeadLag(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessLimiter(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessControl(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessPid(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessAutoTune(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::Complement(source, target, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            mem.write(target, Scalar::Bool(!mem.read(source)?.bit()?))?;
                        }
                    }
                    Op::NegateReal(target) => {
                        if rail.get()? {
                            let value = mem.read(target)?.real()?.as_f64();
                            mem.write(target, Scalar::Float(Real32::new(-value)?))?;
                        }
                    }
                    Op::ProcessConversion(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::ProcessArithmetic(operation) => {
                        if rail.get()? {
                            operation.run(mem)?;
                        }
                    }
                    Op::Shift {
                        target,
                        count,
                        left,
                        pulse,
                        carry,
                    } => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        if enabled {
                            let width = target.shift_width();
                            let word = mem.read(target)?.integer()?;
                            let count = mem.read(count)?.integer()?.rem_euclid(width);
                            if count != 0 {
                                let (result, outgoing) = if *left {
                                    (
                                        (word << count) & ((1 << width) - 1),
                                        word >> (width - count),
                                    )
                                } else {
                                    (word >> count, word >> (count - 1))
                                };
                                mem.write(target, Scalar::Int(result))?;
                                mem.write(carry, Scalar::Bool(outgoing & 1 != 0))?;
                            }
                        }
                    }
                    Op::Word(op, left, right, dest) => {
                        if rail.get()? {
                            let result = op.evaluate(
                                mem.read(left)?.integer()?,
                                mem.read(right)?.integer()?,
                            )?;
                            mem.write(dest, result)?;
                        }
                    }
                    Op::Clock { read, pulse, words } => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            mem.clock_transfer(*read, words)?;
                        }
                    }
                    Op::Unit(transfer) => {
                        if rail.get()? {
                            transfer.run(mem)?;
                        }
                    }
                    Op::Convert {
                        source,
                        dest,
                        narrow,
                    } => {
                        if rail.get()? {
                            let value = mem.read(source)?.integer()?;
                            if *narrow && i16::try_from(value).is_err() {
                                return Err(format!("conversion_out_of_range: {value} to A16s"));
                            }
                            mem.write(dest, Scalar::Int(value))?;
                        }
                    }
                    Op::Arithmetic {
                        left,
                        right,
                        dest,
                        operation,
                        pulse,
                    } => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        if enabled {
                            let left_address = mem.read_address(left)?;
                            let right_address = mem.read_address(right)?;
                            let offset = match (operation, left_address, right_address) {
                                (_, None, None) => None,
                                (IntegerOp::Add, Some(address), None) => {
                                    Some((address, mem.read(right)?.integer()?))
                                }
                                (IntegerOp::Add, None, Some(address)) => {
                                    Some((address, mem.read(left)?.integer()?))
                                }
                                (IntegerOp::Subtract, Some(address), None) => {
                                    Some((address, -mem.read(right)?.integer()?))
                                }
                                _ => return Err("address_arithmetic".into()),
                            };
                            if let Some((address, offset)) = offset {
                                mem.store_address(
                                    dest,
                                    Address {
                                        base: address.base.clone(),
                                        offset: address
                                            .offset
                                            .checked_add(offset)
                                            .ok_or("address_out_of_range")?,
                                    },
                                )?;
                            } else {
                                let a = mem.read(left)?.integer()?;
                                let b = mem.read(right)?.integer()?;
                                let result = match operation {
                                    IntegerOp::Add => a + b,
                                    IntegerOp::Subtract => a - b,
                                    IntegerOp::Multiply => a * b,
                                };
                                mem.write(dest, Scalar::Int(result))?;
                            }
                        }
                    }
                    Op::RealArithmetic {
                        left,
                        right,
                        dest,
                        operation,
                        pulse,
                    } => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        if enabled {
                            let result = mem
                                .read(left)?
                                .real()?
                                .binary(operation, mem.read(right)?.real()?)?;
                            mem.write(dest, Scalar::Float(result))?;
                        }
                    }
                    Op::ToReal(source, dest) => {
                        if rail.get()? {
                            let value = Real32::new(real_cpu::integer_to_single(
                                mem.read(source)?.integer()?,
                            ))?;
                            mem.write(dest, Scalar::Float(value))?;
                        }
                    }
                    Op::ToInt(source, dest, code) => {
                        if rail.get()? {
                            let value = mem.read(source)?.real()?.to_signed(code)?;
                            mem.write(dest, Scalar::Int(value))?;
                        }
                    }
                    Op::Wide {
                        operation,
                        left,
                        right,
                        words,
                        pulse,
                    } => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            let bits = operation
                                .bits(mem.read(left)?.integer()?, mem.read(right)?.integer()?)?;
                            let (width, mask) =
                                if matches!(words[0].code, Code::Signed32 | Code::Unsigned32) {
                                    (32, 0xffff_ffff)
                                } else {
                                    (16, 0xffff)
                                };
                            for (k, word) in words.iter().enumerate() {
                                mem.write(
                                    word,
                                    Scalar::Int(((bits >> (width * k)) & mask) as i64),
                                )?;
                            }
                        }
                    }
                    Op::Limit {
                        lower,
                        upper,
                        input,
                        dest,
                    } => {
                        if rail.get()? {
                            let lo = mem.read(lower)?.integer()?;
                            let hi = mem.read(upper)?.integer()?;
                            let value = mem.read(input)?.integer()?;
                            if lo > hi {
                                return Err(format!("limit_bounds_inverted: {lo} > {hi}"));
                            }
                            mem.write(dest, Scalar::Int(value.clamp(lo, hi)))?;
                        }
                    }
                    Op::CpuBlock(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuBcd(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuShift(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuSearch(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuDataExtended(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::Misc(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::Database(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::Sort(op) => op.run(mem, step.edge, edges, rail.get()?)?,
                    Op::CpuDataFunction(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuEncoding(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuTextConversion(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuStringEdit(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuTransferClock(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuReal(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuRange(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?
                        }
                    }
                    Op::StandalonePid(op) => {
                        if rail.get()? {
                            op.run(mem)?
                        }
                    }
                    Op::CalendarClock(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::Redundancy(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuRegister(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuPid(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuScale(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?
                        }
                    }
                    Op::CpuTransfer(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?
                        }
                    }
                    Op::CpuCompare(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuTimeExtended(op, pulse) => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        op.run(mem, step.edge, enabled)?;
                    }
                    Op::CpuPulseIo(op) => {
                        op.run(mem, step.edge, rail.get()?)?;
                    }
                    Op::CpuSequenceClock(op, pulse) => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        op.run(mem, step.edge, enabled)?;
                    }
                    Op::ModuleIo(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuService(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::CpuInteger(op, pulse) => {
                        let power = rail.get()?;
                        if if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        } {
                            op.run(mem)?;
                        }
                    }
                    Op::Count { dest, delta, pulse } => {
                        let power = rail.get()?;
                        let enabled = if *pulse {
                            edge(edges, power, true)
                        } else {
                            power
                        };
                        if enabled {
                            mem.write(dest, Scalar::Int(mem.read(dest)?.integer()? + delta))?;
                        }
                    }
                }
                Ok(())
            };
            let result = if trace_function {
                let _scope = crate::fc_trace::enter_circuit(Some(crate::fc_trace::Circuit::Ld {
                    body: self.key.0.clone(),
                    row: self.key.1.clone(),
                    cell: step.cell.clone(),
                    operation: step.trace_operation(),
                }));
                let result = execute();
                crate::fc_trace::circuit_step(
                    rail.power,
                    if result.is_ok() { "evaluated" } else { "error" },
                );
                result
            } else {
                execute()
            };
            if let Err(error) = result {
                if state.propagate_operation_errors
                    || !mem.skip_operation_error(&error, || {
                        format!("{:?} {}: {error}", self.key, step.cell)
                    })
                {
                    return Err(format!("{:?} {}: {error}", self.key, step.cell));
                }
            }
            if matches!(flow, RowFlow::Call(..)) {
                return Ok(flow);
            }
        }
        if !rail.blocks.is_empty() || !rail.memory.is_empty() {
            return Err(format!("{:?}: stack_unbalanced", self.key));
        }
        Ok(flow)
    }
}

#[cfg(test)]
mod wired_outputs {
    use super::*;
    use crate::real::Real32;

    /// What an instruction after the body leaves in a REAL, and in an LREAL, that the body wrote.
    #[test]
    fn a_zero_with_the_other_sign_is_a_change() {
        let real = |value: f64| Scalar::Float(Real32::new(value).unwrap());
        for (code, zero, minus, one) in [
            ("Ar32", real(0.0), real(-0.0), real(1.0)),
            ("Ar64", Scalar::LongReal(0.0), Scalar::LongReal(-0.0), Scalar::LongReal(1.0)),
        ] {
            let own = Arg::parse("D10", code, true).unwrap();
            let mut memory = Memory::default();
            let mut after = |body, later| {
                memory.write(&own, body).unwrap();
                let wired = WiredOutputs::new(vec![own.clone()]);
                wired.keep(&memory, &[]).unwrap();
                memory.write(&own, later).unwrap();
                wired.check(&memory)
            };
            for same in [zero, minus, one] {
                assert_eq!(after(same, same), Ok(()), "{code}");
            }
            for (body, later) in [(zero, minus), (minus, zero), (zero, one)] {
                let error = after(body, later).unwrap_err();
                assert!(error.contains("fb_wired_output_overlap"), "{code}: {error}");
            }
        }
    }
}
