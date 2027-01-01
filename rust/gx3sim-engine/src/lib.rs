//! Execution of supported LD, FBD and ST trials with scalar device memory.
//! Each instruction is prepared once from the saved signature and model version.
mod address_cells;
mod address_trace;
pub use address_trace::{Access as AddressAccess, AddressTrace, Resolution as AddressResolution};
pub mod audit;
mod checkpoint;
mod clock;
mod ethernet_socket;
mod fb;
mod fbd;
mod fbd_aggregate;
mod fc_memory;
pub mod fc_trace;
mod initial;
mod triggers;
mod ld;
pub use ld::redundancy::RedundantPair;
mod library_fb;
mod memory;
mod plcopen;
pub mod multi;
mod plc_string;
mod process;
mod process_alarm;
mod process_arithmetic;
mod process_auto_tune;
mod process_control;
mod process_pid;
mod process_selection;
mod process_tag;
mod real;
pub mod scan_boundary;
mod st;
mod st_expression;
mod subroutine;
pub mod support;
pub use subroutine::call_argument_fits;
mod units;

use gx3sim_ir::{Input, InputValue, TrialIr};
use ld::{Row, Step};
use memory::{Arg, Memory, Scalar};
use scan_boundary::Released;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct OperationWarnings {
    pub count: usize,
    pub first: Option<String>,
}

enum Source {
    Literal(Scalar),
    Follow(Arg, bool),
}
struct Write {
    target: Arg,
    source: Source,
    slot: usize,
    start_ms: Option<f64>,
}

type BlockKey = (i64, i64);

enum Action {
    Ld(usize),
    Fbd {
        row: fbd::FbdRow,
        trace_key: String,
        return_to_next_block: bool,
    },
    St(st::StProgram),
    PlcOpen(plcopen::Program, &'static str),
}

struct Scheduled {
    program_name: Option<String>,
    /// Of an initial execution type program.
    initial: bool,
    /// Of a fixed scan or an event execution type program: its place in `ProgramImage::triggers`.
    trigger: Option<usize>,
    block: BlockKey,
    source_sheet: Option<gx3sim_ir::Key>,
    action: Action,
}

impl Scheduled {
    fn profile_key(&self) -> (i64, &'static str) {
        let language = match self.action {
            Action::Ld(_) => "LD",
            Action::Fbd { .. } => "FBD",
            Action::St(_) => "ST",
            Action::PlcOpen(_, language) => language,
        };
        (self.block.0, language)
    }
}

/// Elapsed wall time within one scan. Nested calls are charged to the
/// program position and language of their top-level scheduled action.
pub struct ScanProfile {
    pub clock_and_inputs: Duration,
    pub programs: BTreeMap<(i64, &'static str), Duration>,
}

/// Prepared execution data. Scans and interrupts borrow it without mutation.
struct ProgramImage {
    /// Whether the first scan belongs to the initial execution type programs.
    initial_scan: bool,
    triggers: Vec<(String, triggers::Kind)>,
    cpu_model: Option<std::sync::Arc<str>>,
    sfc: Option<ld::sfc::Program>,
    blocks: Vec<Vec<Row>>,
    schedule: Vec<Scheduled>,
    subroutines: subroutine::Subroutines,
    inputs: Vec<Write>,
    scan_ms: f64,
    elapsed_ms: Arg,
    elapsed_us: Arg,
}

#[derive(Clone)]
struct CpuState {
    memory: Memory,
    edges: Vec<bool>,
    number: usize,
    triggers: Vec<triggers::State>,
    active_inputs: Vec<Option<usize>>,
    input_writes: Vec<(usize, Scalar)>,
}

pub struct Engine {
    program: ProgramImage,
    state: CpuState,
    socket: Option<ethernet_socket::Socket>,
}

impl Engine {
    pub fn new(doc: &TrialIr) -> Result<Self> {
        let mut memory = Memory::default();
        let triggers = triggers::compile(doc)?;
        memory.interrupts_enabled = !ProgramImage::starts_disabled(&triggers);
        memory.control.configure(&doc.plan);
        memory.qdr = doc
            .register_file
            .as_ref()
            .map(|file| (file.name.clone(), file.words));
        memory.database = doc
            .database
            .as_ref()
            .map(|config| Box::new(ld::database::Runtime::new(config.clone())));
        memory.module_io = doc.module_io.clone();
        memory.service = doc
            .services
            .as_ref()
            .map(|config| Box::new(ld::service::ServiceImage::new(config)));
        memory.clock = Some(clock::CpuClock::new(doc.trial.clock)?);
        memory.units = units::UnitBuffers::new(doc.units.as_deref());
        memory.r08en_address_layout = doc.source.cpu_model.as_deref() == Some("R08ENCPU");
        memory.skip_operation_errors =
            matches!(doc.trial.operation_error.as_str(), "skip" | "skip-zero");
        memory.skip_zero_only = doc.trial.operation_error == "skip-zero";
        memory.load_member_layout(&doc.labels);
        memory.label_device_aliases = doc.label_device_aliases.clone();
        memory.assigned_string_sizes = doc.assigned_string_sizes.clone();
        memory.string_sizes_unknown = doc.short_strings.is_none();
        memory.short_strings = doc.short_strings.clone().unwrap_or_default();
        memory.label_bit_aliases =
            doc.label_bit_aliases.iter().map(|(key, (area, word, bit))| (key.clone(), ((area.clone(), *word), *bit))).collect();
        if let Some(limits) = &doc.timer_limits {
            memory.long_timer_unit_ms = Some(
                limits
                    .long_ms
                    .parse()
                    .map_err(|_| "invalid long timer unit")?,
            );
            memory.timer_units_ms = Some((
                limits
                    .low_speed_ms
                    .parse()
                    .map_err(|_| "invalid low-speed timer unit")?,
                limits
                    .high_speed_ms
                    .parse()
                    .map_err(|_| "invalid high-speed timer unit")?,
            ));
        }
        match (doc.version, doc.trial.initial.as_str(), &doc.initial_state) {
            (1, "zero", None) => {
                if doc.trial.control_system {
                    memory.write(&Arg::parse("SM1634", "Abl", true)?, Scalar::Bool(true))?;
                }
            }
            (2, "zero" | "latch" | "dm" | "latch+labels" | "dm+labels", Some(state)) => {
                memory.load_cells(state)?;
                if let Some(labels) = &state.labels {
                    memory.initial_labels = initial::PreparedLabels::new(labels);
                }
                memory.load_timer_presets(state)?;
            }
            _ => {
                return Err(format!(
                    "unsupported initial state: v{} {}",
                    doc.version, doc.trial.initial
                ));
            }
        }
        memory.initial_labels =
            std::mem::take(&mut memory.initial_labels).with_constants(&doc.label_constants);
        let by_key: BTreeMap<_, _> = doc.rows.iter().map(|r| (&r.key, r)).collect();
        let mut main_blocks = Vec::new();
        let mut sites = HashMap::new();
        // Python runs all LD rows of a block when it first encounters that block.
        let mut blocks = Vec::<Vec<&gx3sim_ir::Row>>::new();
        let mut block_index = HashMap::new();
        for sheet in &doc.plan.sheets {
            if doc.plcopen.is_some() || sheet.language != "LD" {
                continue;
            }
            let row = *by_key
                .get(&sheet.key)
                .ok_or_else(|| format!("missing row {:?}", sheet.key))?;
            let index = *block_index
                .entry((sheet.program_position, sheet.block_position))
                .or_insert_with(|| {
                    blocks.push(Vec::new());
                    blocks.len() - 1
                });
            blocks[index].push(row);
        }
        let mut next_edge = 0usize;
        let mut fb =
            fb::Compiler::new(doc, &by_key).with_initial_labels(memory.initial_labels.clone());
        let mut compile_row = |row: &gx3sim_ir::Row| -> Result<Row> {
            if let Some(reason) = &row.stop {
                return Err(format!("{:?}: {reason}", row.key));
            }
            let compile_steps =
                |scope: &str, instructions: &[gx3sim_ir::Instruction], next: &mut usize| {
                    let mut steps = Vec::with_capacity(instructions.len());
                    // Edge sites follow ld_scan_steps(row=row_id) even across callers.
                    for inst in instructions {
                        let site = *sites
                            .entry((scope.to_owned(), inst.cell.clone()))
                            .or_insert(*next);
                        if site == *next {
                            *next = next.checked_add(1).ok_or("edge index overflow")?;
                        }
                        steps.push(
                            Step::compile(inst, site, &doc.labels)
                                .map_err(|e| format!("{:?} {}: {e}", row.key, inst.cell))?,
                        );
                    }
                    Ok(steps)
                };
            let steps = if let Some(call) = &row.call {
                fb.compile_ld_call(row, call, &mut next_edge, compile_steps)
                    .map_err(|error| format!("{:?}: {error}", row.key))?
            } else {
                let mut compile_steps = compile_steps;
                compile_steps(&row.key.1, &row.instructions, &mut next_edge)?
            };
            Ok(Row {
                key: row.key.clone(),
                steps,
                pointers: row
                    .pointers
                    .iter()
                    .map(|(pointer, _)| pointer.clone())
                    .collect(),
            })
        };
        for block in blocks {
            if block.len() > 100_000 {
                return Err("jump_loop_limit: 100000".into());
            }
            for pair in block.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if a.key.0 != b.key.0 || (a.position, &a.key.1) > (b.position, &b.key.1) {
                    return Err(format!("ld_row_order_differs: {:?}", b.key));
                }
            }
            let mut main = Vec::with_capacity(block.len());
            for row in block {
                let prepared = compile_row(row)?;
                let end = prepared.ends_body();
                main.push(prepared);
                if end {
                    break;
                }
            }
            ld::resolve_targets(&mut main);
            main_blocks.push(main);
        }
        let sfc = doc
            .sfc
            .as_ref()
            .map(|graph| {
                ld::sfc::Program::compile(graph, &mut memory, |key| {
                    let row = by_key
                        .get(key)
                        .ok_or_else(|| format!("missing SFC Zoom row {key:?}"))?;
                    if row.call.is_some() || !row.pointers.is_empty() {
                        return Err("unsupported SFC Zoom row".into());
                    }
                    compile_row(row)
                })
            })
            .transpose()?;
        let subroutines = subroutine::Subroutines::compile(doc, &main_blocks, compile_row)?;
        let mut schedule = Vec::new();
        let mut ld_added = vec![false; main_blocks.len()];
        let fbd_rows: BTreeMap<_, _> = doc
            .fbd
            .iter()
            .flat_map(|section| &section.sheets)
            .map(|sheet| (&sheet.key, sheet))
            .collect();
        let returns: BTreeMap<_, _> = doc
            .fbd
            .iter()
            .flat_map(|section| &section.returns)
            .map(|(block, reason)| (*block, reason.as_str()))
            .collect();
        let st_sheets: BTreeMap<_, _> = doc
            .st
            .iter()
            .flatten()
            .map(|sheet| (&sheet.key, sheet))
            .collect();
        for (index, sheet) in doc.plan.sheets.iter().enumerate() {
            let block = (sheet.program_position, sheet.block_position);
            let action = match (&doc.plcopen, sheet.language.as_str()) {
                (Some(source), language) => {
                    let language = match language {
                        "LD" => "LD",
                        "FBD" => "FBD",
                        "ST" => "ST",
                        other => return Err(format!("unsupported PLCopen XML sheet: {other}")),
                    };
                    let source = source
                        .get(index)
                        .filter(|source| source.key == sheet.key)
                        .ok_or("missing PLCopen XML sheet")?;
                    Action::PlcOpen(plcopen::Program::compile(&source.steps)?, language)
                }
                (None, "LD") => {
                    let index = block_index[&block];
                    if std::mem::replace(&mut ld_added[index], true) {
                        continue;
                    }
                    Action::Ld(index)
                }
                (None, "FBD") => {
                    let prepared = fbd_rows
                        .get(&sheet.key)
                        .ok_or_else(|| format!("missing FBD sheet {:?}", sheet.key))?;
                    let row = fbd::FbdRow::compile(
                        prepared,
                        &doc.labels,
                        doc.fbd.as_ref(),
                        &mut next_edge,
                        Some(&mut fb),
                    )
                    .map_err(|error| format!("{:?}: {error}", sheet.key))?;
                    Action::Fbd {
                        row,
                        trace_key: gx3sim_ir::fbd::worksheet_trace_key(&sheet.key),
                        return_to_next_block: returns.get(&block) == Some(&"after_last_sheet"),
                    }
                }
                (None, "ST") => {
                    let prepared = st_sheets
                        .get(&sheet.key)
                        .ok_or_else(|| format!("missing ST sheet {:?}", sheet.key))?;
                    // Only the sheets of an FBD block are known to be skipped after a RETURN.
                    let shared = doc.plan.sheets.iter().filter(|s| (s.program_position, s.block_position) == block).count() > 1;
                    if shared && prepared.body.iter().flat_map(|body| &body.statements).any(st::returns) {
                        return Err(format!("{:?}: return_destination_unresolved", sheet.key));
                    }
                    let program = st::StProgram::compile(
                        prepared,
                        &doc.labels,
                        &mut next_edge,
                        doc.fbd.as_ref(),
                        st::ProjectCalls::Scheduled(&mut fb),
                    )
                    .map_err(|error| format!("{:?}: {error}", sheet.key))?;
                    Action::St(program)
                }
                (None, language) => return Err(format!("unsupported sheet: {language}")),
            };
            schedule.push(Scheduled {
                block,
                source_sheet: matches!(action, Action::St(_) | Action::Fbd { .. })
                    .then(|| sheet.key.clone()),
                action,
                program_name: sheet.program_name.clone(),
                initial: sheet.program_name.as_ref().is_some_and(|name| doc.plan.initial.contains(name)),
                trigger: triggers.iter().position(|(name, _)| sheet.program_name.as_ref() == Some(name)),
            });
        }
        let mut inputs = Vec::new();
        let mut slots = HashMap::new();
        let mut add_input = |item: &Input, start_ms: Option<f64>| -> Result<()> {
            let target = Arg::parse(&item.operand, &item.type_code, true)?;
            let source = match &item.value {
                InputValue::Bool(v) => Source::Literal(Scalar::Bool(*v)),
                InputValue::Integer(v) => Source::Literal(Scalar::Int(*v)),
                InputValue::Real(v) if item.type_code == "Ar64" && v.is_finite() => {
                    Source::Literal(Scalar::LongReal(*v))
                }
                InputValue::Real(v) if item.type_code == "Ar32" => {
                    Source::Literal(Scalar::Float(real::Real32::new(*v)?))
                }
                InputValue::Follow { follow, negate } if item.type_code == "Abl" => {
                    Source::Follow(Arg::parse(follow, "Abl", false)?, *negate)
                }
                _ => return Err(format!("unsupported input: {}", item.operand)),
            };
            let next = slots.len();
            let slot = *slots
                .entry(memory.input_slot(&target, &item.operand)?)
                .or_insert(next);
            inputs.push(Write {
                target,
                source,
                start_ms,
                slot,
            });
            Ok(())
        };
        for i in &doc.trial.inputs {
            add_input(i, None)?;
        }
        let mut timed: Vec<_> = doc.trial.timed_inputs.iter().collect();
        timed.sort_by(|a, b| a.start_ms.total_cmp(&b.start_ms));
        for i in timed {
            add_input(&i.input, Some(i.start_ms))?;
        }
        memory.install_label_slots(fb.label_slots);
        let trigger_states = vec![triggers::State::default(); triggers.len()];
        let program = ProgramImage {
            triggers,
            initial_scan: !doc.plan.initial.is_empty(),
            cpu_model: doc.source.cpu_model.as_deref().map(Into::into),
            blocks: main_blocks,
            sfc,
            schedule,
            subroutines,
            inputs,
            scan_ms: doc.trial.scan_ms,
            elapsed_ms: Arg::parse("SD520", "A16", true)?,
            elapsed_us: Arg::parse("SD521", "A16", true)?,
        };
        let state = CpuState {
            memory,
            edges: vec![false; next_edge],
            number: 0,
            triggers: trigger_states,
            active_inputs: vec![None; slots.len()],
            input_writes: Vec::with_capacity(slots.len()),
        };
        Ok(Self { program, state, socket: None })
    }

    pub fn configure_loopback_socket(
        &mut self,
        unit: u32,
        connection: u16,
        endpoint: std::net::SocketAddr,
    ) -> Result<()> {
        self.state.memory.units.check(unit)?;
        self.socket = Some(ethernet_socket::Socket::new(unit, connection, endpoint)?);
        Ok(())
    }

    fn advance_socket(&mut self) -> Result<()> {
        if let Some(socket) = &mut self.socket {
            socket.advance(&mut self.state.memory)?;
        }
        Ok(())
    }

    fn submit_socket(&mut self) -> Result<()> {
        if let Some(socket) = &mut self.socket {
            socket.submit(&mut self.state.memory)?;
        } else if !self.state.memory.socket_calls.is_empty() {
            return Err("Ethernet socket has no configured loopback endpoint".into());
        }
        Ok(())
    }

    /// Deliver a simulated interrupt to a named LD program between scans.
    /// Returns false when DI or that interrupt's individual mask disables it.
    pub fn run_interrupt(&mut self, program: &str, number: u16) -> Result<bool> {
        self.program.subroutines.interrupt(
            program,
            number,
            &mut self.state.memory,
            &mut self.state.edges,
        )
    }

    /// Update physical inputs or inspect refreshed physical outputs between scans.
    pub fn module_io_image(&mut self) -> Option<&mut gx3sim_ir::module_io::Image> {
        self.state.memory.module_io.as_mut()
    }

    /// Bind the configured QDR file to the CPU's ZR word area.
    pub fn configure_register_file(&mut self, name: String, words: u32) {
        self.state.memory.qdr = Some((name, words));
    }

    /// Run one scan; the END digest is requested separately so timing can exclude hashing.
    pub fn scan(&mut self) -> Result<()> {
        self.advance_socket()?;
        self.program.run_scan(&mut self.state, None, |_| {})?;
        self.submit_socket()?;
        self.finish_scan();
        Ok(())
    }

    /// Observe device address resolution using the normal scan execution.
    pub fn scan_with_address_trace(&mut self) -> (Result<()>, AddressTrace) {
        address_trace::collect(|| self.scan())
    }

    pub fn operation_warnings(&self) -> &OperationWarnings {
        &self.state.memory.operation_warnings
    }

    /// Run the same schedule with timers around contiguous program/language groups.
    pub fn scan_profiled(&mut self) -> Result<ScanProfile> {
        let started = Instant::now();
        self.advance_socket()?;
        self.program.apply_clock_and_inputs(&mut self.state, None)?;
        // The fixed scan programs that were due ran in there, and are charged below.
        let due = self.state.triggers.iter().map(|own| own.spent).sum();
        let mut profile = ScanProfile {
            clock_and_inputs: started.elapsed().saturating_sub(due),
            programs: BTreeMap::new(),
        };
        let mut skipped = None;
        let mut start = 0;
        while start < self.program.schedule.len() {
            let key = self.program.schedule[start].profile_key();
            let count = self.program.schedule[start..]
                .iter()
                .take_while(|step| step.profile_key() == key)
                .count();
            let end = start + count;
            let started = Instant::now();
            self.program
                .run_schedule(&mut self.state, start..end, &mut skipped)?;
            let elapsed = started.elapsed();
            *profile.programs.entry(key).or_default() += elapsed;
            start = end;
        }
        self.program.end_programs(&mut self.state)?;
        for (index, own) in self.state.triggers.iter().enumerate() {
            if let Some(step) = self.program.schedule.iter().find(|step| step.trigger == Some(index)) {
                *profile.programs.entry(step.profile_key()).or_default() += own.spent;
            }
        }
        self.submit_socket()?;
        self.finish_scan();
        Ok(profile)
    }

    fn finish_scan(&mut self) {
        self.state.memory.control.finish();
        self.state.number += 1;
    }

    pub fn end_digest(&self) -> String {
        self.state.memory.digest()
    }

    /// Number of rising-edge send attempts with no remote station in the trial.
    pub fn send_attempts(&self) -> usize {
        self.state.memory.send_attempts
    }
}

impl ProgramImage {
    /// SM402 is ON in the scan of the initial programs and in the first one of the others.
    fn first_run_scan(&self, scan: usize) -> bool {
        scan <= usize::from(self.initial_scan)
    }

    fn run_scan(
        &self,
        state: &mut CpuState,
        released: Option<&Released>,
        refresh: impl FnOnce(&mut Memory),
    ) -> Result<()> {
        self.apply_clock_and_inputs(state, released)?;
        refresh(&mut state.memory);
        self.run_schedule(state, 0..self.schedule.len(), &mut None)?;
        self.end_programs(state)
    }

    fn end_programs(&self, state: &mut CpuState) -> Result<()> {
        self.run_pending(state)?;
        if let Some(sfc) = &self.sfc {
            sfc.scan(&mut state.memory, &mut state.edges)?;
        }
        state.memory.apply_end_devices()
    }

    fn apply_clock_and_inputs(
        &self,
        state: &mut CpuState,
        released: Option<&Released>,
    ) -> Result<()> {
        if state
            .memory
            .service
            .as_ref()
            .is_some_and(|image| image.halted)
        {
            return Err("cpu_stopped: PABORT".into());
        }
        if state.memory.stop_requested {
            return Err("cpu_stopped: STOP".into());
        }
        state.memory.scan_number = state.number;
        state.memory.first_run_scan = self.first_run_scan(state.number);
        state.memory.operation_warnings = OperationWarnings::default();
        let now = state.number as f64 * self.scan_ms;
        state.memory.now_ms = now;
        state.memory.previous_scan_ms = state.number.saturating_sub(1) as f64 * self.scan_ms;
        self.run_due(state)?;
        let elapsed = if state.number == 0 { 0.0 } else { self.scan_ms };
        if state.number != 0 {
            state.memory.tick_clock(elapsed)?;
        }
        state.memory.write(
            &self.elapsed_ms,
            Scalar::Int((elapsed.trunc() % 65536.0) as i64),
        )?;
        state.memory.write(
            &self.elapsed_us,
            Scalar::Int((elapsed.fract() * 1000.0).round_ties_even() as i64),
        )?;
        state.active_inputs.fill(None);
        for (index, i) in self.inputs.iter().enumerate() {
            if i.start_ms.is_some_and(|t| t > now + 1e-6) {
                break;
            }
            state.active_inputs[i.slot] = Some(index);
        }
        state.input_writes.clear();
        for &index in state.active_inputs.iter().flatten() {
            let input = &self.inputs[index];
            if let Some(released) = released.filter(|released| !released.is_empty()) {
                if input.target.label_name().is_some_and(|name| released.labels.contains(name)) {
                    continue;
                }
                if let Some((area, first, last)) = state.memory.held_devices(&input.target) {
                    if released
                        .devices
                        .get(&area)
                        .is_some_and(|numbers| (first..=last).any(|n| numbers.contains(&n)))
                    {
                        continue;
                    }
                    // R and ZR are the same memory.
                    if !released.file_register.is_empty() && matches!(area.as_str(), "R" | "ZR") {
                        let cell = state.memory.device_cell(&area, first, last - first + 1);
                        if cell.is_ok_and(|(_, n)| (n..=n + (last - first)).any(|n| released.file_register.contains(&n))) {
                            continue;
                        }
                    }
                }
            }
            let value = match &input.source {
                Source::Literal(v) => *v,
                Source::Follow(source, invert) => {
                    Scalar::Bool(state.memory.read(source)?.bit()? != *invert)
                }
            };
            state.input_writes.push((index, value));
        }
        for &(index, value) in &state.input_writes {
            state.memory.write(&self.inputs[index].target, value)?;
        }
        Ok(())
    }

    fn run_schedule(
        &self,
        state: &mut CpuState,
        range: Range<usize>,
        skipped: &mut Option<BlockKey>,
    ) -> Result<()> {
        for step in &self.schedule[range] {
            if step.initial != (self.initial_scan && state.number == 0) {
                continue;
            }
            if let Some(index) = step.trigger {
                if !self.turn(state, index)? {
                    continue;
                }
            }
            self.run_step(state, step, skipped)?;
        }
        Ok(())
    }

    /// `skipped`: the block that a RETURN left, whose other sheets do not run.
    fn run_step(&self, state: &mut CpuState, step: &Scheduled, skipped: &mut Option<BlockKey>) -> Result<()> {
        if *skipped == Some(step.block) {
            return Ok(());
        }
        *skipped = None;
        if address_trace::active() {
            address_trace::enter_block(step.block, step.source_sheet.as_ref());
        }
        match &step.action {
            Action::Ld(index) => {
                let mode = state.memory.control.mode(step.program_name.as_ref());
                if mode != ld::control::Mode::Standby {
                    self.subroutines.run(
                        &self.blocks[*index],
                        &mut state.memory,
                        &mut state.edges,
                        mode == ld::control::Mode::OutputOff,
                    )?;
                }
            }
            Action::Fbd {
                row,
                trace_key,
                return_to_next_block,
            } => {
                if row.run_scheduled(&mut state.memory, &mut state.edges, trace_key)? {
                    if !return_to_next_block {
                        return Err("return_destination_unresolved".into());
                    }
                    *skipped = Some(step.block);
                }
            }
            Action::St(program) => program.run(&mut state.memory, &mut state.edges)?,
            Action::PlcOpen(program, _) => program.run(&mut state.memory)?,
        }
        Ok(())
    }
}

pub fn run(doc: &TrialIr, scans: usize) -> Result<Vec<String>> {
    let mut engine = Engine::new(doc)?;
    let mut digests = Vec::new();
    for _ in 0..scans {
        engine.scan()?;
        digests.push(engine.end_digest());
    }
    Ok(digests)
}
